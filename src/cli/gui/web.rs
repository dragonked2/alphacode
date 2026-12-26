//! AlphaCode Desktop & Web GUI host — `alphacode --gui` / `alphacode gui [--web]`
//!
//! Serves the React `ui/dist` assets (embedded at build time when present, with
//! fallback to `ui/dist` on disk) on a random localhost port and launches the
//! native WebView window (or default browser with `--web`). A lightweight
//! WebSocket endpoint on the same port bridges the JSON-line `gui.rs` backend
//! protocol so the UI can send actions and receive streamed replies.
//!
//! Architecture (zero new heavy deps — reuses tokio + tokio-tungstenite):
//!
//!   client   ←HTTP GET /→   static asset handler (embedded ui/dist or disk fallback)
//!   client   ←WS /ws→       bridge relay ↔ `alphacode gui --bridge` JSON-line protocol

use anyhow::{Context, Result, bail};
use std::borrow::Cow;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command as ProcCommand;

include!(concat!(env!("OUT_DIR"), "/gui_embedded_assets.rs"));

// ── MIME type helper ─────────────────────────────────────────────────────────

fn mime_for_ext(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "json" => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn lookup_embedded_asset_gz(rel: &str) -> Option<&'static [u8]> {
    EMBEDDED_UI_ASSETS_GZIP
        .binary_search_by_key(&rel, |(path, _)| path)
        .ok()
        .map(|idx| EMBEDDED_UI_ASSETS_GZIP[idx].1)
}

fn accepts_gzip(request: &str) -> bool {
    for line in request.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("accept-encoding") {
            return value.split(',').any(|part| {
                part.split(';')
                    .next()
                    .is_some_and(|enc| enc.trim().eq_ignore_ascii_case("gzip"))
            });
        }
    }
    false
}

fn decode_gzip_asset(gz: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut decoder = flate2::read::GzDecoder::new(gz);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    Some(out)
}

fn embedded_asset_payload(
    gz: &'static [u8],
    client_accepts_gzip: bool,
) -> Option<(Cow<'static, [u8]>, Option<&'static str>)> {
    if client_accepts_gzip {
        Some((Cow::Borrowed(gz), Some("gzip")))
    } else {
        decode_gzip_asset(gz).map(|raw| (Cow::Owned(raw), None))
    }
}

/// Non-empty marker string when the React frontend bundle was embedded at build time.
pub(crate) fn embedded_ui_bundle_marker() -> &'static str {
    EMBEDDED_UI_BUNDLE_MARKER
}

/// Sanitize a request URL path into a safe relative asset path (POSIX separators).
/// Rejects path traversal (`..`), backslashes, and NUL bytes.
fn sanitize_rel_path(raw_path: &str) -> Option<String> {
    let path_only = raw_path.split(['?', '#']).next().unwrap_or("/");
    if path_only.contains('\0') || path_only.contains('\\') {
        return None;
    }

    let mut clean_segments = Vec::new();
    for segment in path_only.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        let lower = segment.to_ascii_lowercase();
        if segment == ".."
            || lower.contains("%2e")
            || lower.contains("%2f")
            || lower.contains("%5c")
        {
            return None;
        }
        clean_segments.push(segment);
    }

    if clean_segments.is_empty() {
        Some("index.html".to_string())
    } else {
        Some(clean_segments.join("/"))
    }
}

fn has_file_extension(rel: &str) -> bool {
    rel.rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.') && !name.starts_with('.'))
}

// ── Static file response ──────────────────────────────────────────────────────

fn http_response(
    status: u16,
    reason: &str,
    content_type: &str,
    content_encoding: Option<&str>,
    body: &[u8],
    include_body: bool,
    extra_headers: &str,
) -> Vec<u8> {
    let encoding_header = content_encoding
        .map(|enc| format!("Content-Encoding: {enc}\r\nVary: Accept-Encoding\r\n"))
        .unwrap_or_else(|| "Vary: Accept-Encoding\r\n".to_string());
    let marker = embedded_ui_bundle_marker();
    let marker_header = if marker.is_empty() {
        String::new()
    } else {
        format!("X-AlphaCode-UI: {marker}\r\n")
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         {encoding_header}\
         {marker_header}\
         {extra_headers}\
         Content-Length: {}\r\n\
         Cache-Control: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\n\
         \r\n",
        body.len()
    );
    let mut out = header.into_bytes();
    if include_body {
        out.extend_from_slice(body);
    }
    out
}

async fn read_disk_asset(dist: &Path, rel: &str) -> Option<Vec<u8>> {
    let canon_root = tokio::fs::canonicalize(dist).await.ok()?;
    let candidate = dist.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let canon_file = tokio::fs::canonicalize(&candidate).await.ok()?;
    if !canon_file.starts_with(&canon_root) {
        return None;
    }
    let meta = tokio::fs::metadata(&canon_file).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    tokio::fs::read(&canon_file).await.ok()
}

// ── GUI bridge auth token ─────────────────────────────────────────────────────
//
// The WebSocket bridge can execute shell commands, so a bare loopback port is
// not enough: any local web page could otherwise open `ws://127.0.0.1:<port>/ws`
// (CSWSH) and drive the agent. Every GUI launch therefore mints a random
// per-launch token and `/ws` requires it — as the `token` query parameter, the
// `x-alphacode-token` header, or the `alphacode_gui_token` cookie. The token
// reaches the real frontend two ways, neither of which needs frontend support
// for headers (the browser WebSocket API cannot set them):
//   1. the app document sets it as an `HttpOnly` cookie, which the browser
//      presents automatically on the WebSocket handshake, and
//   2. a nonce'd inline script exposes it as `window.__ALPHACODE_WS_TOKEN__`
//      (also mirrored by the same-origin `GET /config` JSON endpoint) so the
//      frontend can append `?token=…` explicitly.

/// Cookie that carries the GUI bridge token from the app document to `/ws`.
const GUI_TOKEN_COOKIE_NAME: &str = "alphacode_gui_token";

/// Mint a fresh 256-bit per-launch GUI bridge token (hex encoded).
fn generate_gui_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Short random nonce for the one inline bootstrap script in the app document.
fn generate_csp_nonce() -> String {
    let bytes: [u8; 16] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time token comparison (both sides are short hex strings).
fn token_matches(presented: &str, expected: &str) -> bool {
    let (a, b) = (presented.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Restrictive CSP for the app document. The only inline script allowed is
/// the token bootstrap, pinned by a per-response nonce.
fn app_document_csp(nonce: &str) -> String {
    format!(
        "default-src 'self'; script-src 'self' 'nonce-{nonce}'; \
         style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
         connect-src 'self' ws://127.0.0.1:* ws://localhost:*; \
         frame-ancestors 'none'; base-uri 'self'; form-action 'self'"
    )
}

/// Inject the token bootstrap script into the app document, right after the
/// opening `<head>` tag (or prepended when the document has none).
fn inject_gui_bootstrap(html: &[u8], token: &str, nonce: &str) -> Vec<u8> {
    let script =
        format!("<script nonce=\"{nonce}\">window.__ALPHACODE_WS_TOKEN__=\"{token}\";</script>");
    let text = String::from_utf8_lossy(html);
    let lower = text.to_ascii_lowercase();
    if let Some(head_end) = lower
        .find("<head")
        .and_then(|start| lower[start..].find('>').map(|offset| start + offset + 1))
    {
        let mut out = String::with_capacity(text.len() + script.len());
        out.push_str(&text[..head_end]);
        out.push_str(&script);
        out.push_str(&text[head_end..]);
        out.into_bytes()
    } else {
        let mut out = script.into_bytes();
        out.extend_from_slice(html);
        out
    }
}

/// Validate a `Host` header value: only loopback hosts, with any port.
/// This is the DNS-rebinding defence for the HTTP surface.
fn is_loopback_host_header(host: &str) -> bool {
    let host = host.trim();
    if host.is_empty() || host.contains(['/', '@', '?', '#', ' ']) {
        return false;
    }
    let hostname = if let Some(rest) = host.strip_prefix('[') {
        // Bracketed IPv6 literal, optionally followed by `:port`.
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty() && !after.starts_with(':') {
            return false;
        }
        return addr.eq_ignore_ascii_case("::1");
    } else if let Some((h, _port)) = host.rsplit_once(':') {
        h
    } else {
        host
    };
    hostname.eq_ignore_ascii_case("127.0.0.1")
        || hostname.eq_ignore_ascii_case("localhost")
        || hostname == "::1"
}

/// Read one request header value (case-insensitive name) from a raw request.
fn request_header<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

// ── Serve one HTTP connection ─────────────────────────────────────────────────

/// Cap on the request header block; anything larger is rejected (W-31).
const MAX_REQUEST_HEADER_BYTES: usize = 64 * 1024;
/// How long a client may take to deliver its request headers (W-31).
const REQUEST_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn find_header_block_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

/// Read until the end of the HTTP header block (`\r\n\r\n`), bounded by
/// [`MAX_REQUEST_HEADER_BYTES`]. `Ok(None)` means the peer went away (or the
/// read failed) before a complete header block arrived; `Err(())` means the
/// cap was exceeded.
async fn read_http_headers(stream: &mut TcpStream) -> std::result::Result<Option<Vec<u8>>, ()> {
    use tokio::io::AsyncReadExt;

    let mut buf = Vec::with_capacity(8192);
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = find_header_block_end(&buf) {
            buf.truncate(end);
            return Ok(Some(buf));
        }
        if buf.len() >= MAX_REQUEST_HEADER_BYTES {
            return Err(());
        }
        match stream.read(&mut chunk).await {
            Ok(0) => return Ok(None),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return Ok(None),
        }
    }
}

async fn serve_http(
    mut stream: TcpStream,
    disk_dist: Option<Arc<PathBuf>>,
    ws_token: Arc<String>,
) -> Result<()> {
    let headers =
        match tokio::time::timeout(REQUEST_READ_TIMEOUT, read_http_headers(&mut stream)).await {
            Ok(Ok(Some(headers))) => headers,
            Ok(Ok(None)) => return Ok(()),
            Ok(Err(())) => {
                let resp = http_response(
                    431,
                    "Request Header Fields Too Large",
                    "text/plain; charset=utf-8",
                    None,
                    b"Request headers too large",
                    true,
                    "",
                );
                stream.write_all(&resp).await?;
                return Ok(());
            }
            // Read timeout: drop the connection without a response.
            Err(_) => return Ok(()),
        };

    let request = std::str::from_utf8(&headers).unwrap_or("");
    let first_line = request.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_path = parts.next().unwrap_or("/");
    let client_accepts_gzip = accepts_gzip(request);

    if !matches!(method, "GET" | "HEAD") {
        let resp = http_response(
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            None,
            b"Method Not Allowed",
            true,
            "",
        );
        stream.write_all(&resp).await?;
        return Ok(());
    }
    let include_body = method == "GET";

    // Host validation (W-11): only loopback Host values are served, which
    // blocks DNS-rebinding pages from reading the app or `/config`.
    let host_ok = request_header(request, "host").is_some_and(is_loopback_host_header);
    if !host_ok {
        let resp = http_response(
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            None,
            b"Forbidden host",
            include_body,
            "",
        );
        stream.write_all(&resp).await?;
        return Ok(());
    }

    // Same-origin config endpoint: how a page that missed the injected
    // bootstrap (e.g. a deep-link SPA route served from cache) learns the
    // bridge token. Host validation above keeps rebinding pages from
    // reading it, and no CORS headers are ever emitted.
    let path_only = raw_path.split(['?', '#']).next().unwrap_or("/");
    if path_only == "/config" {
        let body = format!("{{\"wsToken\":\"{ws_token}\"}}");
        let resp = http_response(
            200,
            "OK",
            "application/json; charset=utf-8",
            None,
            body.as_bytes(),
            include_body,
            "",
        );
        stream.write_all(&resp).await?;
        return Ok(());
    }

    let Some(rel) = sanitize_rel_path(raw_path) else {
        let resp = http_response(
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            None,
            b"Bad Request",
            include_body,
            "",
        );
        stream.write_all(&resp).await?;
        return Ok(());
    };

    // The app document is served uncompressed so the token bootstrap can be
    // injected into it below.
    let mut serving_index = false;
    let (status, reason, ct, encoding, body): (u16, &str, &str, Option<&str>, Cow<'static, [u8]>) =
        if let Some(gz) = lookup_embedded_asset_gz(&rel)
            && let Some((payload, enc)) =
                embedded_asset_payload(gz, client_accepts_gzip && rel != "index.html")
        {
            serving_index = rel == "index.html";
            let ext = Path::new(&rel)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            (200, "OK", mime_for_ext(ext), enc, payload)
        } else if let Some(dist) = disk_dist.as_deref()
            && let Some(bytes) = read_disk_asset(dist, &rel).await
        {
            serving_index = rel == "index.html";
            let ext = Path::new(&rel)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            (200, "OK", mime_for_ext(ext), None, Cow::Owned(bytes))
        } else if !has_file_extension(&rel) || rel == "index.html" {
            // SPA fallback: serve index.html for client-side routes
            if let Some(gz) = lookup_embedded_asset_gz("index.html")
                && let Some((payload, enc)) = embedded_asset_payload(gz, false)
            {
                serving_index = true;
                (200, "OK", "text/html; charset=utf-8", enc, payload)
            } else if let Some(dist) = disk_dist.as_deref()
                && let Some(bytes) = read_disk_asset(dist, "index.html").await
            {
                serving_index = true;
                (
                    200,
                    "OK",
                    "text/html; charset=utf-8",
                    None,
                    Cow::Owned(bytes),
                )
            } else {
                (
                    404,
                    "Not Found",
                    "text/plain; charset=utf-8",
                    None,
                    Cow::Borrowed(b"404"),
                )
            }
        } else {
            (
                404,
                "Not Found",
                "text/plain; charset=utf-8",
                None,
                Cow::Borrowed(b"404"),
            )
        };

    let (encoding, body, extra_headers) = if serving_index && status == 200 {
        let nonce = generate_csp_nonce();
        let injected = inject_gui_bootstrap(&body, &ws_token, &nonce);
        let extra = format!(
            "Content-Security-Policy: {}\r\n\
             Set-Cookie: {GUI_TOKEN_COOKIE_NAME}={ws_token}; Path=/; HttpOnly; SameSite=Strict\r\n",
            app_document_csp(&nonce)
        );
        (None, Cow::Owned(injected), extra)
    } else {
        (encoding, body, String::new())
    };

    let resp = http_response(
        status,
        reason,
        ct,
        encoding,
        &body,
        include_body,
        &extra_headers,
    );
    stream.write_all(&resp).await?;
    Ok(())
}

// ── CSWSH Origin validation ───────────────────────────────────────────────────

/// Validate that a browser `Origin` header matches our loopback GUI server.
fn is_trusted_ws_origin(origin: &str, bound_port: u16) -> bool {
    let origin = origin.trim();
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("HTTP://"))
    else {
        return false;
    };

    if rest.is_empty() || rest.contains(['/', '@', '?', '#']) {
        return false;
    }

    let (host, port_str) = if let Some(after_v6) = rest.strip_prefix("[::1]") {
        let Some(port) = after_v6.strip_prefix(':') else {
            return false;
        };
        ("[::1]", port)
    } else if let Some((h, p)) = rest.split_once(':') {
        (h, p)
    } else {
        return false;
    };

    let host_ok = host.eq_ignore_ascii_case("127.0.0.1")
        || host.eq_ignore_ascii_case("localhost")
        || host == "[::1]";
    if !host_ok {
        return false;
    }

    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };

    port == bound_port || (cfg!(debug_assertions) && port == 5173)
}

// ── WebSocket bridge relay ────────────────────────────────────────────────────
//
// Each WS connection spawns a fresh `alphacode gui --bridge` child and
// relays its stdin/stdout through the socket.

/// Extract the presented GUI bridge token from a `/ws` handshake request:
/// the `token` query parameter, the `x-alphacode-token` header, or the
/// cookie the app document set — in that order.
fn extract_ws_token(
    req: &tokio_tungstenite::tungstenite::handshake::server::Request,
) -> Option<String> {
    if let Some(query) = req.uri().query() {
        for pair in query.split('&') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            if key == "token" && !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    if let Some(header) = req
        .headers()
        .get("x-alphacode-token")
        .and_then(|value| value.to_str().ok())
        && !header.trim().is_empty()
    {
        return Some(header.trim().to_string());
    }
    if let Some(cookies) = req
        .headers()
        .get(http::header::COOKIE)
        .and_then(|value| value.to_str().ok())
    {
        for part in cookies.split(';') {
            let Some((key, value)) = part.trim().split_once('=') else {
                continue;
            };
            if key == GUI_TOKEN_COOKIE_NAME && !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Whether the `User-Agent` looks like a browser (or a browser-derived
/// WebView). Browsers always send `Origin` on WebSocket handshakes, so a
/// browser profile without one is not a client we serve.
fn is_browser_user_agent(req: &tokio_tungstenite::tungstenite::handshake::server::Request) -> bool {
    req.headers()
        .get(http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ua| ua.contains("Mozilla/"))
}

// `tokio_tungstenite::accept_hdr_async` fixes the `Result<Response, ErrorResponse>`
// callback signature, and `ErrorResponse` is `http::Response<Option<String>>`.
#[allow(clippy::result_large_err)]
fn verify_ws_handshake(
    req: &tokio_tungstenite::tungstenite::handshake::server::Request,
    resp: tokio_tungstenite::tungstenite::handshake::server::Response,
    bound_port: u16,
    expected_token: &str,
) -> std::result::Result<
    tokio_tungstenite::tungstenite::handshake::server::Response,
    tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
> {
    use tokio_tungstenite::tungstenite::handshake::server::ErrorResponse;

    if req.uri().path() != "/ws" {
        let mut err = ErrorResponse::new(Some("Not Found".to_string()));
        *err.status_mut() = http::StatusCode::NOT_FOUND;
        return Err(err);
    }
    // The per-launch token is the real gate: it is mandatory for every
    // `/ws` connection, browser or not (W-03).
    let token_ok = extract_ws_token(req).is_some_and(|t| token_matches(&t, expected_token));
    if !token_ok {
        eprintln!("Rejected WebSocket connection without a valid GUI token");
        let mut err = ErrorResponse::new(Some("Unauthorized".to_string()));
        *err.status_mut() = http::StatusCode::UNAUTHORIZED;
        return Err(err);
    }
    if let Some(origin_hdr) = req.headers().get(http::header::ORIGIN) {
        let origin_val = origin_hdr.to_str().unwrap_or("");
        if !is_trusted_ws_origin(origin_val, bound_port) {
            eprintln!("Rejected WebSocket connection from untrusted origin: {origin_val}");
            let mut err = ErrorResponse::new(Some("Forbidden origin".to_string()));
            *err.status_mut() = http::StatusCode::FORBIDDEN;
            return Err(err);
        }
    } else if is_browser_user_agent(req) {
        // A browser that omits Origin is not one of our pages (both the
        // browser build and the WebView send it); token-only browser
        // profiles stay rejected as CSWSH defence in depth.
        eprintln!("Rejected WebSocket connection from a browser profile without Origin");
        let mut err = ErrorResponse::new(Some("Forbidden origin".to_string()));
        *err.status_mut() = http::StatusCode::FORBIDDEN;
        return Err(err);
    }
    Ok(resp)
}

fn configure_bridge_command(bridge_exe: &Path, no_update: bool, open_browser: bool) -> ProcCommand {
    let mut cmd = ProcCommand::new(bridge_exe);
    cmd.kill_on_drop(true)
        .args(["gui", "--bridge"])
        .args(if no_update {
            &["--no-update"][..]
        } else {
            &[][..]
        })
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(if open_browser {
            std::process::Stdio::inherit()
        } else {
            std::process::Stdio::null()
        });

    if let Some(launch_dir) = gui_launch_directory() {
        cmd.env("ALPHACODE_GUI_LAUNCH_DIR", launch_dir);
    }

    #[cfg(windows)]
    if !open_browser {
        // Prevent a console window popup in native desktop mode.
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd
}

/// Preserve the directory from which the user launched the GUI across bridge
/// and desktop child processes. When a launcher already supplied the explicit
/// value, do not replace it with a child process working directory.
fn gui_launch_directory() -> Option<PathBuf> {
    std::env::var_os("ALPHACODE_GUI_LAUNCH_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| std::env::current_dir().ok().filter(|path| path.is_dir()))
}

#[allow(clippy::result_large_err)]
async fn ws_bridge(
    stream: TcpStream,
    exe: Arc<PathBuf>,
    no_update: bool,
    bound_port: u16,
    open_browser: bool,
    ws_token: Arc<String>,
) -> Result<()> {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

    stream.set_nodelay(true)?;
    let ws = tokio_tungstenite::accept_hdr_async(
        stream,
        |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
            verify_ws_handshake(req, resp, bound_port, &ws_token)
        },
    )
    .await?;
    let (mut tx, mut rx) = ws.split();

    // Find CLI binary or use current exe
    let mut bridge_exe = exe.as_ref().clone();
    if let Some(parent) = exe.parent() {
        let candidates = [
            parent.join("alphacode.exe"),
            parent.join("AlphaCode.exe"),
            parent.join("alphacode"),
        ];
        for candidate in candidates {
            if candidate.exists() {
                bridge_exe = candidate;
                break;
            }
        }
    }

    let mut cmd = configure_bridge_command(&bridge_exe, no_update, open_browser);

    let mut child = cmd.spawn().context("failed to spawn gui --bridge child")?;

    let child_stdin = child.stdin.take().context("bridge child has no stdin")?;
    let child_stdout = child.stdout.take().context("bridge child has no stdout")?;

    let mut child_in = tokio::io::BufWriter::new(child_stdin);
    let mut child_out = BufReader::new(child_stdout);

    // Relay child stdout → WebSocket (one JSON line at a time)
    let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let mut line = String::new();
        loop {
            line.clear();
            match child_out.read_line(&mut line).await {
                Ok(0) => break,
                Ok(_) => {
                    if tx
                        .send(Message::Text(line.trim_end().to_owned().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        drop(kill_tx);
    });

    // Relay WebSocket → child stdin
    loop {
        tokio::select! {
            msg = rx.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        child_in.write_all(text.as_bytes()).await?;
                        child_in.write_all(b"\n").await?;
                        child_in.flush().await?;
                    }
                    Some(Ok(Message::Binary(bin))) => {
                        child_in.write_all(&bin).await?;
                        child_in.write_all(b"\n").await?;
                        child_in.flush().await?;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
            _ = &mut kill_rx => break,
        }
    }

    // Normal exit path kills the bridge child explicitly; the error paths
    // above (a failed write to the child's stdin returns via `?`) rely on
    // `kill_on_drop(true)` in `configure_bridge_command` — without it the
    // dropped `Child` was left running as an orphaned bridge process.
    child.kill().await.ok();
    Ok(())
}

// ── Accept loop — peek at the first bytes to route HTTP vs WS ────────────────

fn is_ws_upgrade_preview(header_preview: &str) -> bool {
    let first_line = header_preview.lines().next().unwrap_or("");
    let path = first_line.split_whitespace().nth(1).unwrap_or("");
    let is_ws_path = path == "/ws" || path.starts_with("/ws?");
    let has_upgrade = header_preview
        .lines()
        .any(|line| line.to_ascii_lowercase().contains("upgrade: websocket"));
    is_ws_path && has_upgrade
}

/// Resolve once the console this process was started from is gone.
///
/// A closed Windows console sends no signal, so a `--gui --web` process left
/// running past its window becomes invisible and has to be killed by hand.
/// This polls (four times a second, cheap) so it never needs a console read to
/// complete while the window is alive. On Unix a closed terminal delivers
/// SIGHUP to the foreground group, which already terminates the process, so
/// this resolves never and the Ctrl+C arm drives shutdown.
async fn wait_for_console_close() {
    #[cfg(windows)]
    {
        let mut ticks = tokio::time::interval(std::time::Duration::from_millis(250));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            // A null window handle means the console host has detached (the
            // window was closed, or the process outlived `conhost`).
            if unsafe { windows_sys::Win32::System::Console::GetConsoleWindow() }.is_null() {
                return;
            }
        }
    }
    #[cfg(not(windows))]
    {
        std::future::pending::<()>().await;
    }
}

/// Peek at `stream` until the full HTTP request head is buffered — or the 4 KiB
/// peek buffer fills — so protocol classification sees the complete headers.
///
/// A single `peek` can return a short TCP segment that omits the
/// `Upgrade: websocket` header, which would misroute a valid WebSocket
/// handshake to the plain-HTTP path. `peek` leaves the bytes in the socket for
/// the chosen handler to read. Mirrors the gateway's `peek_request_head`.
async fn peek_request_head(stream: &TcpStream) -> std::io::Result<String> {
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.peek(&mut buf).await?;
        if n == 0 {
            return Ok(String::new());
        }
        let complete = {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.contains("\r\n\r\n") || head.contains("\n\n")
        };
        if complete || n == buf.len() {
            return Ok(String::from_utf8_lossy(&buf[..n]).into_owned());
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}

async fn accept_loop(
    listener: TcpListener,
    disk_dist: Option<Arc<PathBuf>>,
    exe: Arc<PathBuf>,
    no_update: bool,
    bound_port: u16,
    open_browser: bool,
    ws_token: Arc<String>,
) {
    loop {
        let Ok((stream, _addr)) = listener.accept().await else {
            continue;
        };

        let disk_dist = disk_dist.clone();
        let exe = Arc::clone(&exe);
        let ws_token = Arc::clone(&ws_token);
        tokio::spawn(async move {
            // Classify on the COMPLETE request head rather than a single,
            // possibly-partial TCP segment: a WebSocket handshake whose
            // `Upgrade: websocket` line arrives in a later segment would
            // otherwise be misrouted to the plain-HTTP path. Running this in the
            // spawned task also keeps a slow client from stalling the accept loop.
            let header_preview = match tokio::time::timeout(
                REQUEST_READ_TIMEOUT,
                peek_request_head(&stream),
            )
            .await
            {
                Ok(Ok(head)) => head,
                _ => return,
            };

            if is_ws_upgrade_preview(&header_preview) {
                ws_bridge(stream, exe, no_update, bound_port, open_browser, ws_token)
                    .await
                    .ok();
            } else {
                serve_http(stream, disk_dist, ws_token).await.ok();
            }
        });
    }
}

// ── Public entry point ────────────────────────────────────────────────────────

/// Find the UI dist directory relative to the running executable or repository.
/// Checks:
///   1. `<exe_dir>/ui/dist`                     (installed alongside binary)
///   2. `<cwd>/src/cli/gui/ui/dist`             (standard repo architecture)
///   3. `<exe_dir>/../../src/cli/gui/ui/dist`   (cargo target/debug dev layout)
///   4. `<cwd>/ui/dist`                         (fallback)
fn find_dist(exe: &Path) -> Option<PathBuf> {
    let candidates: &[fn(&Path) -> PathBuf] = &[
        |e| e.parent().unwrap_or(e).join("ui").join("dist"),
        |_| {
            std::env::current_dir()
                .unwrap_or_default()
                .join("src")
                .join("cli")
                .join("gui")
                .join("ui")
                .join("dist")
        },
        |e| {
            e.parent()
                .and_then(|p| p.parent())
                .unwrap_or(e)
                .join("src")
                .join("cli")
                .join("gui")
                .join("ui")
                .join("dist")
        },
        |_| {
            std::env::current_dir()
                .unwrap_or_default()
                .join("ui")
                .join("dist")
        },
    ];
    for f in candidates {
        let p = f(exe);
        if p.join("index.html").is_file() {
            return Some(p);
        }
    }
    None
}

const PREFERRED_GUI_PORTS: std::ops::RangeInclusive<u16> = 19731..=19741;

async fn bind_gui_listener() -> Result<TcpListener> {
    for port in PREFERRED_GUI_PORTS {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return Ok(listener);
        }
    }
    TcpListener::bind("127.0.0.1:0")
        .await
        .context("failed to bind localhost port")
}

pub async fn run(no_update: bool, open_browser: bool) -> Result<()> {
    // Linux uses the same local workbench in the system browser without
    // requiring GTK/WebKit development packages in CLI installations.
    let open_browser = open_browser || cfg!(target_os = "linux");
    if !open_browser {
        crate::cli::gui::desktop::hide_console_if_standalone();
    }

    let exe = std::env::current_exe().context("cannot determine executable path")?;
    let disk_dist = find_dist(&exe).map(Arc::new);

    if EMBEDDED_UI_ASSETS_GZIP.is_empty() && disk_dist.is_none() {
        bail!(
            "ui/dist not found — run `npm ci && npm run build` inside `src/cli/gui/ui/` first.\n\
             Searched relative to: {}",
            exe.display()
        );
    }

    // Prefer a stable loopback port so WebView2 keeps localStorage/origin state across restarts.
    let listener = bind_gui_listener().await?;
    let addr: SocketAddr = listener.local_addr()?;
    let bound_port = addr.port();
    let url = format!("http://127.0.0.1:{bound_port}");

    println!("AlphaCode Desktop GUI → {url}");
    if !EMBEDDED_UI_ASSETS_GZIP.is_empty() {
        println!(
            "Serving UI: embedded gzip ({} asset(s), {})",
            EMBEDDED_UI_ASSETS_GZIP.len(),
            embedded_ui_bundle_marker()
        );
    } else if let Some(ref dist) = disk_dist {
        println!("Serving UI: {}", dist.display());
    }

    let exe = Arc::new(exe);

    // Per-launch token gating the WebSocket bridge (W-03). It reaches the
    // frontend through the served app document (cookie + injected global)
    // and the same-origin `/config` endpoint — never through the URL the
    // user sees or the startup log line.
    let ws_token = Arc::new(generate_gui_token());

    // Spawn HTTP & WS bridge server in background
    let dist_clone = disk_dist.clone();
    let exe_clone = Arc::clone(&exe);
    tokio::spawn(async move {
        accept_loop(
            listener,
            dist_clone,
            exe_clone,
            no_update,
            bound_port,
            open_browser,
            ws_token,
        )
        .await;
    });

    if open_browser {
        println!("Opening Web GUI in default browser...");
        if let Err(e) = open::that(&url) {
            eprintln!("Could not open browser automatically: {e}");
            eprintln!("Open manually: {url}");
        }
        // Ctrl+C is the intended way out, but closing a terminal window sends
        // no signal on Windows: the process would keep serving with no visible
        // window until the user kills it from Task Manager. Watch the console
        // as well, and exit like Ctrl+C once it is gone.
        let mut ctrl_c = std::pin::pin!(tokio::signal::ctrl_c());
        let mut console_gone = std::pin::pin!(wait_for_console_close());
        tokio::select! {
            result = &mut ctrl_c => result?,
            () = &mut console_gone => {
                eprintln!("Console window closed; stopping the GUI bridge.");
            }
        }
        Ok(())
    } else {
        println!("Launching AlphaCode Native Desktop Window...");
        tokio::task::block_in_place(|| crate::cli::gui::desktop::run_desktop_window(&url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn peek_request_head_waits_for_the_full_request_head() {
        // A WebSocket handshake split across TCP segments must still be
        // classified as an upgrade: peek_request_head waits for the complete
        // head (including the `Upgrade:` line) before the routing decision.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // Drive both segments from this task, synchronized on socket
        // state instead of sleeps: a spawned client sleeping 20ms
        // between segments made the test depend on that task being
        // scheduled inside the peek timeout on a loaded runner.
        let mut client = TcpStream::connect(addr).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        client.write_all(b"GET /ws HTTP/1.1\r\n").await.unwrap();
        // Wait until the first segment is actually in the server's
        // receive buffer (peek does not consume it), so the head is
        // provably incomplete when the peek starts.
        let mut probe = [0u8; 64];
        let first_len = tokio::time::timeout(REQUEST_READ_TIMEOUT, async {
            loop {
                let n = server.peek(&mut probe).await.unwrap();
                if n > 0 {
                    break n;
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("first segment arrived");
        assert_eq!(&probe[..first_len], b"GET /ws HTTP/1.1\r\n");

        let peek = tokio::spawn(async move {
            tokio::time::timeout(REQUEST_READ_TIMEOUT, peek_request_head(&server)).await
        });
        // The `Upgrade:` line arrives in a later segment, after the
        // peek has started on the incomplete head.
        client
            .write_all(b"Host: 127.0.0.1\r\nUpgrade: websocket\r\n\r\n")
            .await
            .unwrap();
        let head = peek
            .await
            .unwrap()
            .expect("peek did not time out")
            .expect("peek succeeded");

        assert!(head.contains("Upgrade: websocket"));
        assert!(is_ws_upgrade_preview(&head));
    }

    #[test]
    fn trusted_ws_origin_enforces_exact_loopback_host_and_port() {
        assert!(is_trusted_ws_origin("http://127.0.0.1:43210", 43210));
        assert!(is_trusted_ws_origin("http://localhost:43210", 43210));
        assert!(is_trusted_ws_origin("http://[::1]:43210", 43210));

        // Spoofed subdomains / prefixes must be rejected
        assert!(!is_trusted_ws_origin(
            "http://localhost.evil.com:43210",
            43210
        ));
        assert!(!is_trusted_ws_origin(
            "http://127.0.0.1.evil.com:43210",
            43210
        ));
        assert!(!is_trusted_ws_origin("http://localhost:43210/path", 43210));
        assert!(!is_trusted_ws_origin("http://127.0.0.1:9999", 43210));
        assert!(!is_trusted_ws_origin("https://evil.com", 43210));
        assert!(!is_trusted_ws_origin("null", 43210));
        assert!(!is_trusted_ws_origin("tauri://localhost", 43210));
        assert!(!is_trusted_ws_origin("", 43210));
    }

    #[test]
    fn loopback_host_header_accepts_only_loopback_hosts() {
        assert!(is_loopback_host_header("127.0.0.1:19731"));
        assert!(is_loopback_host_header("127.0.0.1"));
        assert!(is_loopback_host_header("localhost:5173"));
        assert!(is_loopback_host_header("LOCALHOST"));
        assert!(is_loopback_host_header("[::1]:19731"));
        assert!(is_loopback_host_header("[::1]"));

        // DNS-rebinding / spoofed hosts must be rejected
        assert!(!is_loopback_host_header("evil.com"));
        assert!(!is_loopback_host_header("evil.com:19731"));
        assert!(!is_loopback_host_header("localhost.evil.com:19731"));
        assert!(!is_loopback_host_header("127.0.0.1.evil.com"));
        assert!(!is_loopback_host_header("user@127.0.0.1:19731"));
        assert!(!is_loopback_host_header(""));
    }

    #[test]
    fn gui_token_is_256_bit_hex_and_matches_constant_time() {
        let token = generate_gui_token();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(generate_gui_token(), token);
        assert!(token_matches(&token, &token));
        assert!(!token_matches(&token, &generate_gui_token()));
        assert!(!token_matches("abc", &token));
    }

    #[test]
    fn inject_gui_bootstrap_places_nonce_script_in_head() {
        // Runtime-generated stand-ins: literal token/nonce values in this
        // test are (correctly) flagged as hard-coded cryptographic values.
        let fake_token = generate_gui_token();
        let nonce = generate_gui_token()[..16].to_string();
        let html = b"<!doctype html><html><head><title>t</title></head><body></body></html>";
        let out = inject_gui_bootstrap(html, &fake_token, &nonce);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!(
            "<script nonce=\"{nonce}\">window.__ALPHACODE_WS_TOKEN__=\"{fake_token}\";</script><title>"
        )));
        // A document without a head gets the script prepended.
        let out = inject_gui_bootstrap(b"<p>hi</p>", &fake_token, &nonce);
        assert!(
            String::from_utf8(out)
                .unwrap()
                .starts_with(&format!("<script nonce=\"{nonce}\">"))
        );
    }

    #[test]
    fn app_document_csp_is_restrictive_and_pins_the_nonce() {
        let nonce = generate_gui_token()[..16].to_string();
        let csp = app_document_csp(&nonce);
        assert!(csp.contains("default-src 'self'"));
        assert!(csp.contains(&format!("script-src 'self' 'nonce-{nonce}'")));
        assert!(csp.contains("img-src 'self' data:"));
        assert!(csp.contains("connect-src 'self' ws://127.0.0.1:* ws://localhost:*"));
        assert!(csp.contains("frame-ancestors 'none'"));
        assert!(!csp.contains("'unsafe-eval'"));
    }

    #[test]
    fn ws_handshake_requires_token_for_every_client() {
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

        let token = generate_gui_token();
        let build = |uri: &str, headers: &[(&str, &str)]| {
            let mut builder = Request::builder().uri(uri);
            for (name, value) in headers {
                builder = builder.header(*name, *value);
            }
            builder.body(()).unwrap()
        };
        let check = |req: Request| {
            verify_ws_handshake(&req, Response::new(()), 43210, &token)
                .map(|_| ())
                .map_err(|err| err.status())
        };

        // No token at all → 401, browser or not.
        assert_eq!(
            check(build("/ws", &[])),
            Err(http::StatusCode::UNAUTHORIZED)
        );
        // Wrong token → 401.
        assert_eq!(
            check(build("/ws?token=wrong", &[])),
            Err(http::StatusCode::UNAUTHORIZED)
        );
        // Token via query, header, and cookie are all accepted for a
        // non-browser client (no Origin, no browser User-Agent).
        assert!(check(build(&format!("/ws?token={token}"), &[])).is_ok());
        assert!(check(build("/ws", &[("x-alphacode-token", token.as_str())])).is_ok());
        let cookie = format!("{GUI_TOKEN_COOKIE_NAME}={token}");
        assert!(check(build("/ws", &[("cookie", cookie.as_str())])).is_ok());
        // A browser profile must also present a trusted Origin.
        assert_eq!(
            check(build(
                &format!("/ws?token={token}"),
                &[("user-agent", "Mozilla/5.0 (X11; Linux x86_64) Chrome/120")]
            )),
            Err(http::StatusCode::FORBIDDEN)
        );
        assert!(
            check(build(
                &format!("/ws?token={token}"),
                &[
                    ("user-agent", "Mozilla/5.0 Chrome/120"),
                    ("origin", "http://127.0.0.1:43210"),
                ]
            ))
            .is_ok()
        );
        // Trusted token but untrusted Origin stays forbidden.
        assert_eq!(
            check(build(
                &format!("/ws?token={token}"),
                &[("origin", "http://evil.com")]
            )),
            Err(http::StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn find_header_block_end_locates_crlf_crlf() {
        assert_eq!(
            find_header_block_end(b"GET / HTTP/1.1\r\n\r\nrest"),
            Some(18)
        );
        assert_eq!(find_header_block_end(b"GET / HTTP/1.1\r\nHost: x"), None);
        assert_eq!(find_header_block_end(b""), None);
    }

    #[test]
    fn sanitize_rel_path_blocks_traversal() {
        assert_eq!(sanitize_rel_path("/"), Some("index.html".to_string()));
        assert_eq!(
            sanitize_rel_path("/assets/index.js?v=1"),
            Some("assets/index.js".to_string())
        );
        assert_eq!(sanitize_rel_path("/../secret"), None);
        assert_eq!(sanitize_rel_path("/assets/../../secret"), None);
        assert_eq!(sanitize_rel_path("/assets\\index.js"), None);
        assert_eq!(sanitize_rel_path("/%2e%2e/secret"), None);
        assert_eq!(sanitize_rel_path("/bad\0path"), None);
    }

    #[test]
    fn ws_upgrade_preview_matches_only_ws_endpoint() {
        assert!(is_ws_upgrade_preview(
            "GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\n\r\n"
        ));
        assert!(is_ws_upgrade_preview(
            "GET /ws?token=1 HTTP/1.1\r\nupgrade: websocket\r\n\r\n"
        ));
        assert!(!is_ws_upgrade_preview(
            "GET /index.html HTTP/1.1\r\nUpgrade: websocket\r\n\r\n"
        ));
        assert!(!is_ws_upgrade_preview(
            "GET /ws HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        ));
    }

    #[test]
    fn configure_bridge_command_wires_args_and_runs_cleanly() {
        let exe = Path::new("alphacode.exe");
        let cmd_web = configure_bridge_command(exe, true, true);
        let args_web: Vec<_> = cmd_web
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args_web, vec!["gui", "--bridge", "--no-update"]);

        let cmd_native = configure_bridge_command(exe, false, false);
        let args_native: Vec<_> = cmd_native
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args_native, vec!["gui", "--bridge"]);
    }

    #[test]
    fn accepts_gzip_parses_request_headers() {
        assert!(accepts_gzip(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: gzip, deflate, br\r\n\r\n"
        ));
        assert!(accepts_gzip(
            "GET / HTTP/1.1\r\naccept-encoding: br, GZIP;q=0.8\r\n\r\n"
        ));
        assert!(!accepts_gzip(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept-Encoding: identity\r\n\r\n"
        ));
        assert!(!accepts_gzip("GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"));
    }

    #[test]
    fn decode_gzip_asset_round_trips_and_embedded_bundle_decodes() {
        use std::io::Write;
        let sample = b"<!doctype html><html><body>AlphaCode</body></html>";
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(sample).unwrap();
        let gz = encoder.finish().unwrap();
        assert_eq!(decode_gzip_asset(&gz).as_deref(), Some(sample.as_slice()));

        if !EMBEDDED_UI_ASSETS_GZIP.is_empty() {
            assert_eq!(embedded_ui_bundle_marker(), "ALPHACODE_EMBEDDED_GUI_UI_V1");
            let index_gz = lookup_embedded_asset_gz("index.html").expect("embedded index.html");
            let index_raw = decode_gzip_asset(index_gz).expect("valid gzip index.html");
            let html = String::from_utf8(index_raw).expect("UTF-8 index.html");
            assert!(html.to_ascii_lowercase().contains("<!doctype html>"));
        }
    }
}
