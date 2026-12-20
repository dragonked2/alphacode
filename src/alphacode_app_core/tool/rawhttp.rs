//! The `http` tool: one raw HTTP/1.x request with full wire control.
//!
//! `httpflow` is the stateful, actor-comparing client; this tool is the
//! opposite end of the spectrum — a single request written to the
//! socket exactly as specified: arbitrary method and request-target,
//! ordered duplicate headers, an explicit Host independent of the
//! connection target, chunked vs Content-Length framing control, and
//! response timing. No redirects are followed and no headers are
//! normalised or added beyond the framing header the chosen body
//! framing requires. This is the primitive request-smuggling,
//! Host-routing, cache, and desync probes need and a managed HTTP
//! client cannot express.

pub mod wire;

use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

use wire::{BodyFraming, RawRequest};

pub struct HttpTool;

const MAX_RAW_REQUEST_BODY_BYTES: usize = 10 * 1024 * 1024;
const MAX_RAW_HEADER_BYTES: usize = 64 * 1024;
const MAX_RAW_HEADER_COUNT: usize = 256;
const MAX_RAW_TARGET_BYTES: usize = 16 * 1024;
const MAX_RAW_METHOD_BYTES: usize = 256;
const DEFAULT_RAW_TIMEOUT_MS: u64 = 15_000;
const MAX_RAW_TIMEOUT_MS: u64 = 120_000;

#[derive(Deserialize)]
struct HttpInput {
    url: String,
    #[serde(default)]
    method: Option<String>,
    /// Request-target override (defaults to the URL's path + query).
    #[serde(default)]
    path: Option<String>,
    /// "1.1" (default) or "1.0".
    #[serde(default)]
    version: Option<String>,
    /// Ordered pairs preserve duplicates; objects are accepted for convenience.
    #[serde(default, deserialize_with = "deserialize_headers")]
    headers: Vec<(String, String)>,
    /// Explicit Host header value, used when `headers` carries no Host.
    #[serde(default)]
    host: Option<String>,
    /// TCP target override as "host:port" — the connection goes here
    /// while the Host header and TLS name stay as specified.
    #[serde(default)]
    connect_to: Option<String>,
    /// TLS server name override (SNI + certificate verification).
    #[serde(default)]
    server_name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    body_base64: Option<String>,
    /// Multipart form parts (fields + file parts), encoded with the
    /// same builder httpflow uses. Mutually exclusive with
    /// `body`/`body_base64`; adds a Content-Type header unless the
    /// caller supplied one in `headers`.
    #[serde(default)]
    multipart: Option<Vec<super::httpflow::MultipartPart>>,
    /// "content-length" (default when a body is present), "chunked",
    /// or "none".
    #[serde(default)]
    framing: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

fn deserialize_headers<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<(String, String)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Headers {
        Pairs(Vec<(String, String)>),
        Object(std::collections::BTreeMap<String, String>),
    }
    Ok(match Headers::deserialize(deserializer)? {
        Headers::Pairs(pairs) => pairs,
        Headers::Object(object) => object.into_iter().collect(),
    })
}

struct ParsedUrl {
    tls: bool,
    host: String,
    port: u16,
    authority: String,
    path: String,
}

/// Minimal URL split for the tool's purposes: scheme, authority
/// (host[:port], bracketed IPv6 supported), path + query. Anything
/// fancier belongs in `httpflow`; the raw tool's contract is that the
/// caller controls the request line anyway.
fn parse_url(url: &str) -> Result<ParsedUrl> {
    let (tls, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        anyhow::bail!("url must start with http:// or https://");
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let suffix = &rest[authority_end..];
    // URL queries may begin without an explicit slash. HTTP origin-form still
    // requires a leading slash, while fragments are never part of the wire
    // request target.
    let suffix = suffix.split_once('#').map_or(suffix, |(before, _)| before);
    let path = if suffix.is_empty() {
        "/".to_string()
    } else if suffix.starts_with('?') {
        format!("/{suffix}")
    } else {
        suffix.to_string()
    };
    if authority.is_empty() {
        anyhow::bail!("url has no host");
    }
    anyhow::ensure!(
        !authority
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control()),
        "url authority must not contain whitespace or control characters"
    );
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // Bracketed IPv6: [::1]:8443
        let close = stripped
            .find(']')
            .ok_or_else(|| anyhow::anyhow!("unterminated IPv6 host in url"))?;
        let host = stripped[..close].to_string();
        anyhow::ensure!(!host.is_empty(), "url has an empty IPv6 host");
        let suffix = &stripped[close + 1..];
        let port = if suffix.is_empty() {
            if tls { 443 } else { 80 }
        } else {
            let port = suffix
                .strip_prefix(':')
                .ok_or_else(|| anyhow::anyhow!("invalid text after IPv6 host in url"))?;
            parse_explicit_port(port, "url")?
        };
        (host, port)
    } else {
        anyhow::ensure!(
            !authority.contains('@') && authority.matches(':').count() <= 1,
            "url host must not contain credentials; IPv6 hosts must be bracketed"
        );
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, parse_explicit_port(port, "url")?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        anyhow::ensure!(!host.is_empty(), "url has no host");
        (host.to_string(), port)
    };
    Ok(ParsedUrl {
        tls,
        host,
        port,
        authority: authority.to_string(),
        path,
    })
}

fn parse_connect_to(value: &str, default_port: u16) -> Result<(String, u16)> {
    anyhow::ensure!(
        !value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control()),
        "connect_to must not contain whitespace or control characters"
    );
    if let Some(stripped) = value.strip_prefix('[') {
        let close = stripped
            .find(']')
            .ok_or_else(|| anyhow::anyhow!("unterminated IPv6 host in connect_to"))?;
        let host = stripped[..close].to_string();
        anyhow::ensure!(!host.is_empty(), "connect_to has an empty IPv6 host");
        let suffix = &stripped[close + 1..];
        let port = if suffix.is_empty() {
            default_port
        } else {
            let port = suffix
                .strip_prefix(':')
                .ok_or_else(|| anyhow::anyhow!("invalid text after IPv6 host in connect_to"))?;
            parse_explicit_port(port, "connect_to")?
        };
        return Ok((host, port));
    }
    match value.rsplit_once(':') {
        Some((host, port)) => {
            anyhow::ensure!(!host.is_empty(), "connect_to has no host");
            anyhow::ensure!(
                host.matches(':').count() == 0,
                "connect_to IPv6 hosts must be bracketed"
            );
            Ok((host.to_string(), parse_explicit_port(port, "connect_to")?))
        }
        _ => {
            anyhow::ensure!(!value.is_empty(), "connect_to has no host");
            anyhow::ensure!(
                !value.contains(':') && !value.contains('@'),
                "connect_to host must not contain credentials; IPv6 hosts must be bracketed"
            );
            Ok((value.to_string(), default_port))
        }
    }
}

fn parse_explicit_port(value: &str, field: &str) -> Result<u16> {
    anyhow::ensure!(
        !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()),
        "{field} port must be a decimal number"
    );
    let port = value
        .parse::<u16>()
        .map_err(|_| anyhow::anyhow!("{field} port must be between 0 and 65535"))?;
    Ok(port)
}

impl HttpTool {
    fn build_request(params: &HttpInput) -> Result<RawRequest> {
        let parsed = parse_url(&params.url)?;
        let method = params.method.as_deref().unwrap_or("GET");
        anyhow::ensure!(
            !method.is_empty()
                && method.len() <= MAX_RAW_METHOD_BYTES
                && method.bytes().all(is_http_token_byte),
            "HTTP method must be a 1–{MAX_RAW_METHOD_BYTES}-byte ASCII token"
        );
        let mut headers = params.headers.clone();
        // Host: the caller's pairs win verbatim (including duplicates);
        // the explicit `host` field fills in only when no Host pair
        // exists, and the URL authority is the last resort. Inserted
        // first, as a request's Host conventionally is.
        if !headers.iter().any(|(n, _)| n.eq_ignore_ascii_case("host")) {
            let host_value = params.host.clone().unwrap_or(parsed.authority.clone());
            headers.insert(0, ("Host".to_string(), host_value));
        }
        let (connect_host, connect_port) = match &params.connect_to {
            Some(value) => parse_connect_to(value, parsed.port)?,
            None => (parsed.host.clone(), parsed.port),
        };
        let body = if let Some(parts) = &params.multipart {
            anyhow::ensure!(
                params.body.is_none() && params.body_base64.is_none(),
                "send either `multipart` or `body`/`body_base64`, not both"
            );
            let (boundary, encoded) = super::httpflow::multipart_boundary(parts)?;
            if !headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            {
                headers.push((
                    "Content-Type".to_string(),
                    format!("multipart/form-data; boundary={boundary}"),
                ));
            }
            encoded
        } else if let Some(encoded) = &params.body_base64 {
            anyhow::ensure!(
                encoded.len() <= MAX_RAW_REQUEST_BODY_BYTES.div_ceil(3) * 4,
                "raw HTTP request body exceeds the {MAX_RAW_REQUEST_BODY_BYTES}-byte limit"
            );
            base64::engine::general_purpose::STANDARD.decode(encoded)?
        } else {
            let body = params.body.as_deref().unwrap_or_default();
            anyhow::ensure!(
                body.len() <= MAX_RAW_REQUEST_BODY_BYTES,
                "raw HTTP request body exceeds the {MAX_RAW_REQUEST_BODY_BYTES}-byte limit"
            );
            body.as_bytes().to_vec()
        };
        anyhow::ensure!(
            body.len() <= MAX_RAW_REQUEST_BODY_BYTES,
            "raw HTTP request body exceeds the {MAX_RAW_REQUEST_BODY_BYTES}-byte limit"
        );
        let framing = match params.framing.as_deref().map(str::to_ascii_lowercase) {
            None => BodyFraming::ContentLength,
            Some(ref f) if f == "content-length" => BodyFraming::ContentLength,
            Some(ref f) if f == "chunked" => BodyFraming::Chunked,
            Some(ref f) if f == "none" => BodyFraming::None,
            Some(other) => {
                anyhow::bail!(
                    "framing must be \"content-length\", \"chunked\", or \"none\", got {other:?}"
                )
            }
        };
        let version = match params.version.as_deref() {
            None | Some("1.1") => "1.1".to_string(),
            Some("1.0") => "1.0".to_string(),
            Some(other) => anyhow::bail!("version must be \"1.1\" or \"1.0\", got {other:?}"),
        };
        let target = params.path.as_deref().unwrap_or(&parsed.path);
        anyhow::ensure!(
            target.len() <= MAX_RAW_TARGET_BYTES,
            "request target exceeds the {MAX_RAW_TARGET_BYTES}-byte limit"
        );
        anyhow::ensure!(
            headers.len() <= MAX_RAW_HEADER_COUNT,
            "raw HTTP request allows at most {MAX_RAW_HEADER_COUNT} headers"
        );
        let header_bytes = headers.iter().fold(0usize, |total, (name, value)| {
            total
                .saturating_add(name.len())
                .saturating_add(value.len())
                .saturating_add(4)
        });
        anyhow::ensure!(
            header_bytes <= MAX_RAW_HEADER_BYTES,
            "raw HTTP headers exceed the {MAX_RAW_HEADER_BYTES}-byte limit"
        );
        Ok(RawRequest {
            method: method.to_string(),
            target: target.to_string(),
            version,
            headers,
            body,
            framing,
            connect_host,
            connect_port,
            tls: parsed.tls,
            server_name: params.server_name.clone().unwrap_or(parsed.host),
            timeout: Duration::from_millis(
                params
                    .timeout_ms
                    .filter(|timeout| *timeout > 0)
                    .unwrap_or(DEFAULT_RAW_TIMEOUT_MS)
                    .min(MAX_RAW_TIMEOUT_MS),
            ),
        })
    }
}

fn is_http_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

#[async_trait]
impl Tool for HttpTool {
    fn name(&self) -> &str {
        "http"
    }

    fn description(&self) -> &str {
        "Send ONE raw HTTP/1.x request with full wire control: arbitrary method and \
         request-target, ordered duplicate headers, an explicit Host header independent \
         of the connection target (connect_to), chunked vs Content-Length framing, and \
         response timing (time to first byte and total). Redirects are never followed \
         and headers are never normalised. Use for request smuggling, Host routing, \
         cache and desync probes — anything httpflow's managed client cannot express. \
         The output includes the exact request bytes sent."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["url"],
            "properties": {
                "intent": super::intent_schema_property(),
                "url": {
                    "type": "string",
                    "description": "Target URL. Supplies the default connection target, TLS name, Host, and request path."
                },
                "method": { "type": "string", "maxLength": MAX_RAW_METHOD_BYTES, "description": "HTTP method token (default GET). Uncommon valid tokens are sent verbatim." },
                "path": { "type": "string", "description": "Request-target override, sent verbatim on the request line (maximum 16384 bytes)." },
                "version": { "type": "string", "enum": ["1.1", "1.0"], "description": "HTTP version for the request line (default 1.1)." },
                "headers": {
                    "type": ["array", "object"],
                    "description": "Up to 256 headers and 65536 combined name/value bytes, as {name: value} or ordered [[name, value], ...] pairs. Use pairs to preserve order and duplicates. Names and values are sent verbatim.",
                    "items": { "type": "array", "items": { "type": "string" }, "minItems": 2, "maxItems": 2 },
                    "additionalProperties": { "type": "string" }
                },
                "host": { "type": "string", "description": "Explicit Host header value, used when headers carry no Host pair." },
                "connect_to": { "type": "string", "description": "TCP target override as host:port. The connection goes here; Host and TLS name are unaffected." },
                "server_name": { "type": "string", "description": "TLS server name (SNI + certificate verification) override." },
                "body": { "type": "string", "description": "Request body as text (maximum 10 MiB)." },
                "body_base64": { "type": "string", "description": "Request body as base64 (for binary payloads, maximum decoded size 10 MiB); wins over body." },
                "multipart": {
                    "type": "array",
                    "description": "Multipart form parts for uploads, maximum 10 MiB total: fields {name, value} and file parts {name, filename, content_type, value|content_base64}. Same builder as httpflow; adds Content-Type unless headers already carry one.",
                    "items": {
                        "type": "object",
                        "required": ["name"],
                        "properties": {
                            "name": {"type": "string"},
                            "value": {"type": "string"},
                            "filename": {"type": "string"},
                            "content_type": {"type": "string"},
                            "content_base64": {"type": "string"}
                        }
                    }
                },
                "framing": {
                    "type": "string",
                    "enum": ["content-length", "chunked", "none"],
                    "description": "Body framing: content-length (default), chunked, or none (no framing header is added and the body is written raw)."
                },
                "timeout_ms": { "type": "integer", "minimum": 1, "maximum": 120000, "description": "Whole-exchange timeout in milliseconds (default 15000, maximum 120000). Zero uses the default." }
            }
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let params: HttpInput = serde_json::from_value(input)?;
        let request = Self::build_request(&params)?;
        match wire::execute(&request).await {
            Ok(response) => {
                let headers: Vec<Value> = response
                    .headers
                    .iter()
                    .map(|(n, v)| json!([n, v]))
                    .collect();
                let payload = json!({
                    "status_line": response.status_line,
                    "status": response.status,
                    "headers": headers,
                    "body": String::from_utf8_lossy(&response.body),
                    "body_truncated": response.body_truncated,
                    "timing": {
                        "ttfb_ms": (response.ttfb_ms * 10.0).round() / 10.0,
                        "total_ms": (response.total_ms * 10.0).round() / 10.0
                    },
                    "request_sent": String::from_utf8_lossy(&response.request_bytes),
                    "response_bytes": response.response_bytes,
                    "note": "redirects are never followed; a 3xx above is the final response"
                });
                Ok(ToolOutput::new(serde_json::to_string_pretty(&payload)?))
            }
            Err(err) => Ok(ToolOutput::new(format!("raw http request failed: {err}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: Value) -> HttpInput {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn header_objects_pass_preflight_and_build_verbatim() {
        let value = json!({
            "url": "http://example.test/",
            "headers": {"Host": "custom.test", "Authorization": "Bearer token"}
        });
        super::super::schema_preflight::validate_call(
            "http",
            &HttpTool.parameters_schema(),
            &value,
        )
        .unwrap();
        let req = HttpTool::build_request(&input(value)).unwrap();
        assert_eq!(
            req.headers,
            vec![
                ("Authorization".into(), "Bearer token".into()),
                ("Host".into(), "custom.test".into()),
            ]
        );
    }

    #[test]
    fn malformed_headers_are_rejected_without_coercion() {
        for headers in [
            json!({"X-Test": 123}),
            json!({"X-Test": ["a", "b"]}),
            json!([["X-Test"]]),
            json!([["X-Test", "a", "b"]]),
            json!("X-Test: a"),
        ] {
            assert!(
                serde_json::from_value::<HttpInput>(json!({
                    "url": "http://example.test/", "headers": headers
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn host_field_fills_in_only_when_no_host_pair() {
        let params = input(json!({"url": "http://example.test:8080/a?b=1", "host": "other.test"}));
        let req = HttpTool::build_request(&params).unwrap();
        assert_eq!(
            req.headers[0],
            ("Host".to_string(), "other.test".to_string())
        );
        assert_eq!(req.connect_host, "example.test");
        assert_eq!(req.connect_port, 8080);
        assert_eq!(req.target, "/a?b=1");

        let params = input(json!({
            "url": "http://example.test/",
            "headers": [["Host", "pair.test"], ["Host", "second.test"]]
        }));
        let req = HttpTool::build_request(&params).unwrap();
        let hosts: Vec<_> = req
            .headers
            .iter()
            .filter(|(n, _)| n == "Host")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(hosts, vec!["pair.test", "second.test"]);
    }

    #[test]
    fn connect_to_moves_the_connection_not_the_host() {
        let params = input(json!({
            "url": "https://public.test/admin",
            "connect_to": "10.0.0.5:8443"
        }));
        let req = HttpTool::build_request(&params).unwrap();
        assert_eq!(req.connect_host, "10.0.0.5");
        assert_eq!(req.connect_port, 8443);
        assert!(req.tls);
        assert_eq!(req.server_name, "public.test");
        assert_eq!(req.headers[0].1, "public.test");
    }

    #[test]
    fn multipart_builds_body_and_content_type() {
        let params = input(json!({
            "url": "http://a.test/upload",
            "method": "POST",
            "multipart": [
                {"name": "note", "value": "hi"},
                {"name": "file", "filename": "x.txt", "content_type": "text/plain", "value": "data"}
            ]
        }));
        let req = HttpTool::build_request(&params).unwrap();
        let body = String::from_utf8_lossy(&req.body);
        assert!(body.contains("name=\"note\""));
        assert!(body.contains("filename=\"x.txt\""));
        let content_type = req
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone())
            .expect("multipart content type added");
        assert!(content_type.starts_with("multipart/form-data; boundary="));
        // Boundary in the header is the boundary in the body.
        let boundary = content_type.rsplit('=').next().unwrap();
        assert!(body.contains(&format!("--{boundary}--")));

        let params = input(json!({
            "url": "http://a.test/upload",
            "body": "x",
            "multipart": [{"name": "f", "value": "y"}]
        }));
        assert!(HttpTool::build_request(&params).is_err());
    }

    #[test]
    fn framing_and_version_are_validated() {
        let params = input(json!({"url": "http://a.test/", "framing": "bogus"}));
        assert!(HttpTool::build_request(&params).is_err());
        let params = input(json!({"url": "http://a.test/", "version": "2"}));
        assert!(HttpTool::build_request(&params).is_err());
        let params = input(json!({"url": "http://a.test/", "framing": "chunked"}));
        let req = HttpTool::build_request(&params).unwrap();
        assert_eq!(req.framing, BodyFraming::Chunked);
    }
}
