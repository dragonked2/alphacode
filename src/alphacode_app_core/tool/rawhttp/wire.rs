//! Raw HTTP/1.x wire engine for the `http` tool.
//!
//! Deliberately separate from the tool glue and from `httpflow`: this
//! module speaks bytes. It writes exactly the request it is given —
//! header order and duplicates preserved, no header normalisation, no
//! automatic redirects, no implicit headers beyond the framing header
//! the selected body framing requires — and reports the response with
//! its timing. Request-smuggling, Host-routing, and cache probes are
//! impossible through a normalising client; they are the reason this
//! engine exists.
//!
//! Dependencies are kept minimal (tokio + rustls) so the engine can be
//! compiled and exercised by a standalone test harness when the full
//! crate test binary cannot link.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// How the request body is framed on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyFraming {
    /// `Content-Length: <len>` (appended when the caller did not
    /// supply one), body written verbatim.
    ContentLength,
    /// `Transfer-Encoding: chunked` (appended when not supplied),
    /// body written in chunk frames.
    Chunked,
    /// No framing header is added and the body is written verbatim.
    /// The caller owns the consequences — that is the point of the
    /// mode (length-mismatch and smuggling probes).
    None,
}

/// One raw request. Headers are ordered pairs; duplicates are
/// meaningful and preserved.
#[derive(Clone, Debug)]
pub struct RawRequest {
    pub method: String,
    /// The request-target exactly as it should appear on the request
    /// line (path + query, an absolute URI, or `*`).
    pub target: String,
    /// "1.1" or "1.0".
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub framing: BodyFraming,
    /// Where the TCP connection actually goes.
    pub connect_host: String,
    pub connect_port: u16,
    pub tls: bool,
    /// TLS server name (SNI + certificate verification). Independent
    /// of both the Host header and the connect host.
    pub server_name: String,
    pub timeout: Duration,
}

/// One raw response, with the exact request bytes that produced it.
#[derive(Clone, Debug)]
pub struct RawResponse {
    pub status_line: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub body_truncated: bool,
    pub ttfb_ms: f64,
    pub total_ms: f64,
    pub request_bytes: Vec<u8>,
    pub response_bytes: usize,
}

/// Response body cap. A raw probe rarely needs more; truncation is
/// reported, never silent.
pub const MAX_BODY_BYTES: usize = 1 << 20;
/// Response header block cap.
const MAX_HEADER_BYTES: usize = 64 << 10;
/// Chunk size used when writing a chunked request body.
const REQUEST_CHUNK: usize = 8 << 10;

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

fn push_decimal(out: &mut Vec<u8>, mut value: usize) {
    let mut digits = [0u8; 32];
    let mut index = digits.len();
    loop {
        index -= 1;
        digits[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[index..]);
}

fn push_hex(out: &mut Vec<u8>, mut value: usize) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut digits = [0u8; 32];
    let mut index = digits.len();
    loop {
        index -= 1;
        digits[index] = HEX[value & 0xf];
        value >>= 4;
        if value == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[index..]);
}

/// Build the exact request bytes. Pure, so tests can assert on the
/// wire format without a socket.
pub fn build_request_bytes(req: &RawRequest) -> Vec<u8> {
    let mut out = Vec::with_capacity(req.body.len() + 512);
    out.extend_from_slice(req.method.as_bytes());
    out.push(b' ');
    out.extend_from_slice(req.target.as_bytes());
    out.extend_from_slice(b" HTTP/");
    out.extend_from_slice(req.version.as_bytes());
    out.extend_from_slice(b"\r\n");
    for (name, value) in &req.headers {
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    match req.framing {
        BodyFraming::ContentLength => {
            if !req.body.is_empty() && !has_header(&req.headers, "content-length") {
                out.extend_from_slice(b"Content-Length: ");
                push_decimal(&mut out, req.body.len());
                out.extend_from_slice(b"\r\n");
            }
        }
        BodyFraming::Chunked => {
            if !has_header(&req.headers, "transfer-encoding") {
                out.extend_from_slice(b"Transfer-Encoding: chunked\r\n");
            }
        }
        BodyFraming::None => {}
    }
    out.extend_from_slice(b"\r\n");
    match req.framing {
        BodyFraming::Chunked => {
            for chunk in req.body.chunks(REQUEST_CHUNK) {
                push_hex(&mut out, chunk.len());
                out.extend_from_slice(b"\r\n");
                out.extend_from_slice(chunk);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(b"0\r\n\r\n");
        }
        _ => out.extend_from_slice(&req.body),
    }
    out
}

fn parse_status_line(line: &str) -> Result<u16, String> {
    // HTTP/1.1 200 OK
    let mut parts = line.splitn(3, ' ');
    let _version = parts.next().ok_or("empty status line")?;
    let code = parts.next().ok_or("status line has no code")?;
    code.parse::<u16>()
        .map_err(|_| format!("unparseable status code in {line:?}"))
}

fn parse_headers<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in lines {
        if (line.starts_with(' ') || line.starts_with('\t'))
            && let Some(last) = out.last_mut()
        {
            // Obsolete line folding: preserve the content, joined.
            last.1.push(' ');
            last.1.push_str(line.trim());
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            out.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    out
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn is_chunked(headers: &[(String, String)]) -> bool {
    let mut final_coding = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            for coding in value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                final_coding = Some(coding);
            }
        }
    }
    final_coding.is_some_and(|coding| coding.eq_ignore_ascii_case("chunked"))
}

/// Read and de-frame a chunked body from `buf` (bytes already read past
/// the header block) plus the stream. Returns (body, truncated, total
/// bytes consumed from the stream beyond `buf`).
async fn read_chunked_body<S: AsyncRead + Unpin>(
    stream: &mut S,
    mut buf: Vec<u8>,
    already_counted: &mut usize,
) -> Result<(Vec<u8>, bool), String> {
    let mut body = Vec::new();
    let mut truncated = false;
    // Cursor into `buf` for the start of the next unconsumed chunk frame.
    // Advancing this cursor avoids draining the whole buffer per chunk line
    // and per payload; compaction happens once when the prefix is large.
    let mut start = 0usize;
    loop {
        // Ensure a full size line is buffered from `start`.
        let line_end = loop {
            if let Some(relative) = find_subslice(&buf[start..], b"\r\n") {
                break start + relative;
            }
            if buf.len() - start > MAX_BODY_BYTES * 2 {
                return Err("chunked body exceeded safety cap".into());
            }
            let mut chunk = [0u8; 8192];
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read failed: {e}"))?;
            if n == 0 {
                return Err("connection closed inside chunked body".into());
            }
            *already_counted = already_counted.saturating_add(n);
            buf.extend_from_slice(&chunk[..n]);
        };
        let (size, next_start) = {
            let size_line = String::from_utf8_lossy(&buf[start..line_end]);
            let size_str = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_str, 16)
                .map_err(|_| format!("bad chunk size line {size_line:?}"))?;
            (size, line_end + 2)
        };
        start = next_start;
        if size == 0 {
            // Terminal chunk; trailers (if any) are not surfaced.
            return Ok((body, truncated));
        }
        // Reject oversized declarations before buffering chunk data. Waiting
        // for `size + 2` bytes first lets an untrusted server bypass the
        // response body cap and grow `buf` without bound.
        if size > MAX_BODY_BYTES {
            return Err(format!(
                "declared chunk size {size} exceeds the {MAX_BODY_BYTES}-byte response body limit"
            ));
        }
        // Ensure size + CRLF buffered.
        while buf.len() - start < size + 2 {
            let mut chunk = [0u8; 8192];
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read failed: {e}"))?;
            if n == 0 {
                return Err("connection closed inside chunk data".into());
            }
            *already_counted = already_counted.saturating_add(n);
            buf.extend_from_slice(&chunk[..n]);
        }
        if &buf[start + size..start + size + 2] != b"\r\n" {
            return Err("invalid chunk terminator; expected CRLF".into());
        }
        let take = size;
        if body.len() + take > MAX_BODY_BYTES {
            let room = MAX_BODY_BYTES.saturating_sub(body.len());
            body.extend_from_slice(&buf[start..start + room]);
            truncated = true;
        } else {
            body.extend_from_slice(&buf[start..start + take]);
        }
        start += size + 2;
        if truncated {
            return Ok((body, true));
        }
        if start == buf.len() {
            buf.clear();
            start = 0;
        } else if start >= 64 * 1024 && start >= buf.len() / 2 {
            buf.drain(..start);
            start = 0;
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Find the end (exclusive) of an HTTP header block at or after `start`,
/// recognizing both CRLFCRLF and LFLF terminators.
fn find_header_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start.min(bytes.len());
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            if index > 0 && bytes[index - 1] == b'\n' {
                return Some(index + 1);
            }
            if index >= 3
                && bytes[index - 3] == b'\r'
                && bytes[index - 2] == b'\n'
                && bytes[index - 1] == b'\r'
            {
                return Some(index + 1);
            }
        }
        index += 1;
    }
    None
}

async fn read_response<S: AsyncRead + Unpin>(
    stream: &mut S,
    started: Instant,
    request_method: &str,
) -> Result<RawResponse, String> {
    // Buffer the transport and consume header bytes in chunks (rather than
    // one byte per async read) while preserving the exact boundary between
    // headers and any body bytes fetched alongside the terminator.
    let mut stream = tokio::io::BufReader::with_capacity(8 * 1024, stream);
    let mut ttfb_ms: Option<f64> = None;
    let mut counted = 0usize;
    let (status_line, status, headers) = loop {
        // Read until this header block terminates. Interim 1xx responses are
        // followed by another header block on the same connection.
        let mut raw: Vec<u8> = Vec::new();
        let header_end = loop {
            if raw.len() >= MAX_HEADER_BYTES {
                return Err("response headers exceeded safety cap".into());
            }
            let available = stream
                .fill_buf()
                .await
                .map_err(|e| format!("read failed: {e}"))?;
            let available_len = available.len();
            if available_len == 0 {
                return Err("connection closed before response headers".into());
            }
            if ttfb_ms.is_none() {
                ttfb_ms = Some(started.elapsed().as_secs_f64() * 1_000.0);
            }
            let old_len = raw.len();
            let take = available_len.min(MAX_HEADER_BYTES.saturating_sub(old_len));
            raw.extend_from_slice(&available[..take]);
            if let Some(end) = find_header_end(&raw, old_len.saturating_sub(3)) {
                let newly_consumed = end.saturating_sub(old_len);
                if newly_consumed > 0 {
                    stream.consume(newly_consumed);
                    counted = counted.saturating_add(newly_consumed);
                }
                break end;
            }
            if take == 0 || take < available_len {
                return Err("response headers exceeded safety cap".into());
            }
            stream.consume(take);
            counted = counted.saturating_add(take);
        };
        let header_text = String::from_utf8_lossy(&raw[..header_end]);
        let mut lines = header_text.lines();
        let status_line = lines.next().unwrap_or_default().to_string();
        let status = parse_status_line(&status_line)?;
        let headers = parse_headers(lines);
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        break (status_line, status, headers);
    };

    if request_method.eq_ignore_ascii_case("HEAD") || matches!(status, 204 | 205 | 304 | 101) {
        return Ok(RawResponse {
            status_line,
            status,
            headers,
            body: Vec::new(),
            body_truncated: false,
            ttfb_ms: ttfb_ms.unwrap_or(0.0),
            total_ms: started.elapsed().as_secs_f64() * 1_000.0,
            request_bytes: Vec::new(),
            response_bytes: counted,
        });
    }

    let (body, truncated) = if is_chunked(&headers) {
        read_chunked_body(&mut stream, Vec::new(), &mut counted).await?
    } else if let Some(len_str) = header_value(&headers, "content-length")
        && let Ok(len) = len_str.trim().parse::<usize>()
    {
        let mut body = Vec::with_capacity(len.min(MAX_BODY_BYTES));
        let mut remaining = len;
        while remaining > 0 && body.len() < MAX_BODY_BYTES {
            let room = MAX_BODY_BYTES - body.len();
            let mut chunk = vec![0u8; remaining.min(room).min(64 << 10)];
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read failed: {e}"))?;
            if n == 0 {
                break;
            }
            counted = counted.saturating_add(n);
            remaining -= n;
            body.extend_from_slice(&chunk[..n]);
        }
        (body, remaining > 0)
    } else {
        // Delimited by connection close.
        let mut body = Vec::new();
        let mut truncated = false;
        loop {
            let mut chunk = [0u8; 16384];
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read failed: {e}"))?;
            if n == 0 {
                break;
            }
            counted = counted.saturating_add(n);
            if body.len() + n > MAX_BODY_BYTES {
                let room = MAX_BODY_BYTES.saturating_sub(body.len());
                body.extend_from_slice(&chunk[..room]);
                truncated = true;
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        (body, truncated)
    };

    Ok(RawResponse {
        status_line,
        status,
        headers,
        body,
        body_truncated: truncated,
        ttfb_ms: ttfb_ms.unwrap_or(0.0),
        total_ms: started.elapsed().as_secs_f64() * 1_000.0,
        request_bytes: Vec::new(),
        response_bytes: counted,
    })
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static TLS_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    TLS_CONFIG
        .get_or_init(|| {
            #[expect(
                deprecated,
                reason = "Keep the portable ring backend until native path remapping is available for AWS-LC"
            )]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            #[expect(
                deprecated,
                reason = "rawhttp remains pinned to the portable ring backend pending AWS-LC path remapping"
            )]
            let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .map_err(|error| format!("invalid TLS protocol configuration: {error}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Ok(Arc::new(config))
        })
        .clone()
}

/// Execute one raw request. Redirects are never followed: a 3xx is the
/// response. The whole exchange is bounded by `req.timeout`.
pub async fn execute(req: &RawRequest) -> Result<RawResponse, String> {
    let request_bytes = build_request_bytes(req);
    let started = Instant::now();
    let fut = async {
        let tcp = TcpStream::connect((req.connect_host.as_str(), req.connect_port))
            .await
            .map_err(|e| {
                format!(
                    "connect to {}:{} failed: {e}",
                    req.connect_host, req.connect_port
                )
            })?;
        if req.tls {
            let connector = tokio_rustls::TlsConnector::from(tls_config()?);
            let server_name = rustls::pki_types::ServerName::try_from(req.server_name.clone())
                .map_err(|_| format!("invalid TLS server name {:?}", req.server_name))?;
            let mut stream = connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| format!("TLS handshake failed: {e}"))?;
            stream
                .write_all(&request_bytes)
                .await
                .map_err(|e| format!("write failed: {e}"))?;
            stream
                .flush()
                .await
                .map_err(|e| format!("flush failed: {e}"))?;
            let mut response = read_response(&mut stream, started, &req.method).await?;
            response.request_bytes = request_bytes;
            Ok::<RawResponse, String>(response)
        } else {
            let mut stream = tcp;
            stream
                .write_all(&request_bytes)
                .await
                .map_err(|e| format!("write failed: {e}"))?;
            stream
                .flush()
                .await
                .map_err(|e| format!("flush failed: {e}"))?;
            let mut response = read_response(&mut stream, started, &req.method).await?;
            response.request_bytes = request_bytes;
            Ok::<RawResponse, String>(response)
        }
    };
    match tokio::time::timeout(req.timeout, fut).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "request timed out after {}ms",
            req.timeout.as_millis()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    fn base_request(port: u16) -> RawRequest {
        RawRequest {
            method: "GET".to_string(),
            target: "/".to_string(),
            version: "1.1".to_string(),
            headers: vec![("Host".to_string(), "127.0.0.1".to_string())],
            body: Vec::new(),
            framing: BodyFraming::ContentLength,
            connect_host: "127.0.0.1".to_string(),
            connect_port: port,
            tls: false,
            server_name: "127.0.0.1".to_string(),
            timeout: Duration::from_secs(5),
        }
    }

    /// Start a one-shot fixture server: it records the exact request
    /// bytes it receives, replies with `response`, and returns the
    /// recording on a channel.
    async fn fixture_server(
        response: &'static [u8],
    ) -> (u16, tokio::sync::oneshot::Receiver<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Read the request until the peer goes idle: the fixture's
            // requests are single small writes, so a short idle window
            // reliably marks the end.
            let mut captured = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match tokio::time::timeout(Duration::from_millis(250), socket.read(&mut buf)).await
                {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => captured.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let _ = socket.write_all(response).await;
            let _ = socket.flush().await;
            let _ = tx.send(captured);
        });
        (port, rx)
    }

    #[test]
    fn request_bytes_preserve_duplicate_headers_in_order() {
        let mut req = base_request(80);
        req.headers = vec![
            ("Host".to_string(), "example.test".to_string()),
            ("X-Dup".to_string(), "first".to_string()),
            ("X-Dup".to_string(), "second".to_string()),
        ];
        let bytes = build_request_bytes(&req);
        let text = String::from_utf8_lossy(&bytes);
        let first = text.find("X-Dup: first").expect("first dup header");
        let second = text.find("X-Dup: second").expect("second dup header");
        assert!(first < second, "duplicate headers must keep their order");
        assert!(text.starts_with("GET / HTTP/1.1\r\n"));
    }

    #[test]
    fn chunked_framing_writes_chunk_frames() {
        let mut req = base_request(80);
        req.method = "POST".to_string();
        req.body = b"hello".to_vec();
        req.framing = BodyFraming::Chunked;
        let bytes = build_request_bytes(&req);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("Transfer-Encoding: chunked\r\n"));
        assert!(text.ends_with("\r\n5\r\nhello\r\n0\r\n\r\n"));
    }

    #[tokio::test]
    async fn duplicate_headers_and_host_override_reach_the_server() {
        let (port, rx) =
            fixture_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        let mut req = base_request(port);
        req.headers = vec![
            ("Host".to_string(), "internal.example".to_string()),
            ("X-Dup".to_string(), "first".to_string()),
            ("X-Dup".to_string(), "second".to_string()),
        ];
        let response = execute(&req).await.expect("request must succeed");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        assert!(response.total_ms >= response.ttfb_ms);
        assert!(response.ttfb_ms > 0.0);
        let captured = String::from_utf8_lossy(&rx.await.unwrap()).to_string();
        assert!(
            captured.contains("Host: internal.example\r\n"),
            "the overridden Host must be what the server sees: {captured}"
        );
        let first = captured.find("X-Dup: first").unwrap();
        let second = captured.find("X-Dup: second").unwrap();
        assert!(first < second);
    }

    #[tokio::test]
    async fn redirects_are_returned_not_followed() {
        let (port, rx) = fixture_server(
            b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let req = base_request(port);
        let response = execute(&req).await.expect("request must succeed");
        assert_eq!(response.status, 302);
        assert_eq!(
            header_value(&response.headers, "location"),
            Some("/elsewhere")
        );
        // Exactly one request reached the server: no follow-up fetch.
        let captured = rx.await.unwrap();
        let count = String::from_utf8_lossy(&captured)
            .matches("GET / HTTP/1.1")
            .count();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn chunked_request_body_is_framed_on_the_wire() {
        let (port, rx) =
            fixture_server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        let mut req = base_request(port);
        req.method = "POST".to_string();
        req.target = "/submit".to_string();
        req.body = b"payload".to_vec();
        req.framing = BodyFraming::Chunked;
        let response = execute(&req).await.expect("request must succeed");
        assert_eq!(response.status, 200);
        let captured = String::from_utf8_lossy(&rx.await.unwrap()).to_string();
        assert!(captured.contains("Transfer-Encoding: chunked"));
        assert!(
            captured.contains("7\r\npayload\r\n0\r\n\r\n"),
            "chunk frames must be on the wire: {captured}"
        );
    }

    #[tokio::test]
    async fn chunked_response_body_is_deframed() {
        let (port, _rx) = fixture_server(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
        )
        .await;
        let req = base_request(port);
        let response = execute(&req).await.expect("request must succeed");
        assert_eq!(response.body, b"hello world");
    }

    #[tokio::test]
    async fn response_split_into_one_byte_reads_keeps_exact_boundaries() {
        // A tiny duplex buffer makes BufReader refill across every header
        // terminator byte, chunk-size line and chunk payload boundary.
        let response_bytes = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (mut client, mut server) = tokio::io::duplex(1);
        tokio::spawn(async move {
            server.write_all(response_bytes).await.unwrap();
        });
        let response = read_response(&mut client, Instant::now(), "GET")
            .await
            .expect("split response must parse");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello world");
        assert!(!response.body_truncated);
        assert!(
            response.response_bytes >= response_bytes.len() - 2,
            "response_bytes should count the consumed wire bytes, got {}",
            response.response_bytes
        );
    }

    #[test]
    fn header_terminator_detection_handles_lf_and_crlf() {
        // The returned index is exclusive: the terminator's final byte sits at
        // `end - 1`, so "GET / HTTP/1.1" (14 bytes) + CRLFCRLF ends at 18.
        assert_eq!(find_header_end(b"GET / HTTP/1.1\r\n\r\nbody", 0), Some(18));
        assert_eq!(find_header_end(b"GET / HTTP/1.1\n\nbody", 0), Some(16));
        assert_eq!(find_header_end(b"A: b\r\n", 0), None);
        // Searching from the overlap window still finds a split terminator.
        let raw = b"X: y\r\n\r\n";
        assert_eq!(find_header_end(raw, raw.len() - 3), Some(raw.len()));
    }
}
