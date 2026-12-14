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
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        anyhow::bail!("url has no host");
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        // Bracketed IPv6: [::1]:8443
        let close = stripped
            .find(']')
            .ok_or_else(|| anyhow::anyhow!("unterminated IPv6 host in url"))?;
        let host = stripped[..close].to_string();
        let port = stripped[close + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(if tls { 443 } else { 80 });
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
                (host.to_string(), port.parse::<u16>()?)
            }
            _ => (authority.to_string(), if tls { 443 } else { 80 }),
        }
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
    if let Some(stripped) = value.strip_prefix('[') {
        let close = stripped
            .find(']')
            .ok_or_else(|| anyhow::anyhow!("unterminated IPv6 host in connect_to"))?;
        let host = stripped[..close].to_string();
        let port = stripped[close + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return Ok((host, port));
    }
    match value.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            Ok((host.to_string(), port.parse::<u16>()?))
        }
        _ => Ok((value.to_string(), default_port)),
    }
}

impl HttpTool {
    fn build_request(params: &HttpInput) -> Result<RawRequest> {
        let parsed = parse_url(&params.url)?;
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
            base64::engine::general_purpose::STANDARD.decode(encoded)?
        } else {
            params.body.clone().unwrap_or_default().into_bytes()
        };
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
        Ok(RawRequest {
            method: params.method.clone().unwrap_or_else(|| "GET".to_string()),
            target: params.path.clone().unwrap_or(parsed.path),
            version,
            headers,
            body,
            framing,
            connect_host,
            connect_port,
            tls: parsed.tls,
            server_name: params.server_name.clone().unwrap_or(parsed.host),
            timeout: Duration::from_millis(params.timeout_ms.unwrap_or(15_000)),
        })
    }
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
                "method": { "type": "string", "description": "HTTP method (default GET). Any token is sent verbatim." },
                "path": { "type": "string", "description": "Request-target override, sent verbatim on the request line." },
                "version": { "type": "string", "enum": ["1.1", "1.0"], "description": "HTTP version for the request line (default 1.1)." },
                "headers": {
                    "type": ["array", "object"],
                    "description": "Headers as {name: value} with string values, or ordered [[name, value], ...] pairs. Use pairs to preserve order and duplicate headers; objects are sorted by name. Names and values are sent verbatim.",
                    "items": { "type": "array", "items": { "type": "string" }, "minItems": 2, "maxItems": 2 },
                    "additionalProperties": { "type": "string" }
                },
                "host": { "type": "string", "description": "Explicit Host header value, used when headers carry no Host pair." },
                "connect_to": { "type": "string", "description": "TCP target override as host:port. The connection goes here; Host and TLS name are unaffected." },
                "server_name": { "type": "string", "description": "TLS server name (SNI + certificate verification) override." },
                "body": { "type": "string", "description": "Request body as text." },
                "body_base64": { "type": "string", "description": "Request body as base64 (for binary payloads); wins over body." },
                "multipart": {
                    "type": "array",
                    "description": "Multipart form parts for uploads: fields {name, value} and file parts {name, filename, content_type, value|content_base64}. Same builder as httpflow; adds Content-Type unless headers already carry one.",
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
                "timeout_ms": { "type": "integer", "description": "Whole-exchange timeout in milliseconds (default 15000)." }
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
