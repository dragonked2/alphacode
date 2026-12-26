//! WebSocket gateway for remote clients (iOS app, web).
//!
//! Accepts WebSocket connections over TCP and bridges them to the
//! existing newline-delimited JSON protocol used by Unix socket clients.
//! This lets iOS/web clients interact with alphacode sessions identically
//! to TUI clients.
//!
//! Architecture:
//!   TCP :7643  →  WebSocket upgrade  →  UnixStream::pair()  →  handle_client()
//!
//! Each WebSocket client gets a virtual UnixStream pair. One end is handed
//! to the server's existing handle_client(); the other is bridged to WebSocket
//! frames by a relay task.

use anyhow::{Context, Result};
use futures::SinkExt;
use futures::stream::StreamExt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use crate::logging;
mod auth;
pub mod control;
mod registry;
pub use crate::alphacode_gateway_types::{PairedDevice, PairingCode};
use auth::{
    AuthorizedDevice, WsAuth, WsAuthSource, authorize_ws_device, extract_ws_auth,
    refuse_query_token_source, ws_error_response,
};
pub use control::{
    PairingInvite, RemoteCommand, RemoteStatus, ToggleOutcome, create_pairing_invite,
    parse_remote_command, revoke_device, set_gateway_enabled,
};
pub use registry::DeviceRegistry;
use registry::PairingAttemptLimiter;

/// Default gateway port ("jc" on phone keypad = 52, but we use 7643)
pub const DEFAULT_PORT: u16 = 7643;
const WEBSOCKET_KEEPALIVE_INTERVAL_SECS: u64 = 20;

/// Gateway configuration
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    /// TCP port to listen on
    pub port: u16,
    /// Bind address (default: 127.0.0.1; override to 0.0.0.0 for Tailscale access)
    pub bind_addr: String,
    /// Whether gateway is enabled
    pub enabled: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            bind_addr: "127.0.0.1".to_string(),
            enabled: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Bind safety (review-28 #6)
// ---------------------------------------------------------------------------

/// True when `bind_addr` names only this machine: a loopback IP (the whole
/// 127.0.0.0/8 range or ::1) or the `localhost` name. Anything else —
/// wildcards, LAN addresses, other hostnames, and unparseable values — is
/// treated as non-loopback (fail closed).
pub fn is_loopback_bind(bind_addr: &str) -> bool {
    // Accept both a bare host ("127.0.0.1") and a socket address with a port
    // ("127.0.0.1:8765", "[::1]:8765"). The port is irrelevant to the
    // loopback question, but parsing the whole string as an `IpAddr` fails on
    // the `:port` form, which would otherwise classify every ported loopback
    // bind as non-loopback and refuse a perfectly safe local gateway.
    if let Ok(addr) = bind_addr.trim().parse::<std::net::SocketAddr>() {
        return addr.ip().is_loopback();
    }
    let addr = bind_addr.trim().trim_matches(|c| c == '[' || c == ']');
    if addr.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = addr.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    // `localhost:8765` — a ported name form `SocketAddr` cannot parse.
    if let Some((host, port)) = addr.rsplit_once(':')
        && !host.is_empty()
        && port.parse::<u16>().is_ok()
    {
        return host
            .trim_matches(|c| c == '[' || c == ']')
            .eq_ignore_ascii_case("localhost");
    }
    false
}

/// Validate a gateway bind before any socket is opened.
///
/// The gateway listener in this file is plain TCP/WebSocket: there is no
/// TLS termination in the gateway today, so there is no `tls_enabled`
/// configuration that could make a non-loopback bind safe. Until a TLS
/// listener exists, `tls_enabled` must be passed as `false` (as
/// `run_gateway` does) and every non-loopback bind is rejected at startup
/// rather than silently exposing device tokens and session traffic in
/// cleartext to the LAN. The parameter is kept explicit so that when TLS
/// support lands, the call site flips one argument instead of rediscovering
/// this check.
pub fn validate_gateway_bind(bind_addr: &str, tls_enabled: bool) -> Result<()> {
    if is_loopback_bind(bind_addr) || tls_enabled {
        return Ok(());
    }
    anyhow::bail!(
        "Refusing to start gateway on non-loopback bind '{bind_addr}' without TLS: \
         the gateway has no TLS listener, so remote binds would expose pairing and \
         session traffic in cleartext. Bind 127.0.0.1 (e.g. behind a Tailscale/SSH \
         tunnel or a TLS-terminating proxy) instead."
    )
}

// ---------------------------------------------------------------------------
// Gateway listener
// ---------------------------------------------------------------------------

/// Run the WebSocket gateway. Called from Server::run() as a spawned task.
///
/// For each incoming WebSocket connection:
/// 1. Extract auth token from the WebSocket upgrade request
/// 2. Validate against device registry
/// 3. Create a UnixStream::pair() - one end for the bridge, one for handle_client
/// 4. Spawn a relay task that converts WebSocket frames <-> newline-delimited JSON
/// 5. Return the server-side UnixStream for handle_client to consume
const MAX_GATEWAY_RETRY_DELAY: Duration = Duration::from_secs(5);
const GATEWAY_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_GATEWAY_REQUEST_HEAD_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum GatewayRuntimeState {
    Disabled,
    Binding,
    Ready {
        local_addr: String,
        generation: u64,
    },
    Backoff {
        attempt: u32,
        retry_in_ms: u64,
        error: String,
    },
}

static GATEWAY_STATE: OnceLock<std::sync::RwLock<GatewayRuntimeState>> = OnceLock::new();
static GATEWAY_GENERATION: AtomicU64 = AtomicU64::new(0);

fn gateway_state_store() -> &'static std::sync::RwLock<GatewayRuntimeState> {
    GATEWAY_STATE.get_or_init(|| std::sync::RwLock::new(GatewayRuntimeState::Disabled))
}

fn set_gateway_state(state: GatewayRuntimeState) {
    *gateway_state_store()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = state;
}

pub fn gateway_runtime_state() -> GatewayRuntimeState {
    gateway_state_store()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

pub fn gateway_runtime_summary() -> String {
    match gateway_runtime_state() {
        GatewayRuntimeState::Disabled => "disabled".to_string(),
        GatewayRuntimeState::Binding => "binding".to_string(),
        GatewayRuntimeState::Ready {
            local_addr,
            generation,
        } => format!("ready on {local_addr} (generation {generation})"),
        GatewayRuntimeState::Backoff {
            attempt,
            retry_in_ms,
            error,
        } => format!("retrying in {retry_in_ms}ms (attempt {attempt}): {error}"),
    }
}

fn gateway_retry_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(6);
    Duration::from_millis(100u64.saturating_mul(1u64 << exponent)).min(MAX_GATEWAY_RETRY_DELAY)
}

pub async fn run_gateway(
    config: GatewayConfig,
    client_tx: tokio::sync::mpsc::UnboundedSender<GatewayClient>,
) -> Result<()> {
    if !config.enabled {
        set_gateway_state(GatewayRuntimeState::Disabled);
        return Ok(());
    }

    // Fail closed before binding: no TLS listener exists for the gateway
    // today, so only loopback binds are permitted (see validate_gateway_bind).
    if let Err(error) = validate_gateway_bind(&config.bind_addr, false) {
        set_gateway_state(GatewayRuntimeState::Disabled);
        return Err(error);
    }

    let registry = Arc::new(tokio::sync::RwLock::new(DeviceRegistry::load()));
    let mut retry_attempt = 0u32;

    loop {
        set_gateway_state(GatewayRuntimeState::Binding);
        match TcpListener::bind((config.bind_addr.as_str(), config.port)).await {
            Ok(listener) => {
                let local_addr = listener
                    .local_addr()
                    .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], config.port)));
                let generation = GATEWAY_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
                set_gateway_state(GatewayRuntimeState::Ready {
                    local_addr: local_addr.to_string(),
                    generation,
                });
                logging::info(&format!(
                    "WebSocket gateway listening on {local_addr} (generation {generation})"
                ));
                retry_attempt = 0;

                loop {
                    match listener.accept().await {
                        Ok((tcp_stream, peer_addr)) => {
                            retry_attempt = 0;
                            let registry = Arc::clone(&registry);
                            let client_tx = client_tx.clone();
                            tokio::spawn(async move {
                                if let Err(error) =
                                    handle_connection(tcp_stream, peer_addr, registry, client_tx)
                                        .await
                                {
                                    logging::error(&format!(
                                        "Gateway connection error from {peer_addr}: {error}"
                                    ));
                                }
                            });
                        }
                        Err(error) => {
                            retry_attempt = retry_attempt.saturating_add(1);
                            let delay = gateway_retry_delay(retry_attempt);
                            set_gateway_state(GatewayRuntimeState::Backoff {
                                attempt: retry_attempt,
                                retry_in_ms: delay.as_millis() as u64,
                                error: error.to_string(),
                            });
                            logging::error(&format!(
                                "Gateway accept loop failed on {local_addr}; rebinding in {}ms: {error}",
                                delay.as_millis()
                            ));
                            tokio::time::sleep(delay).await;
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                retry_attempt = retry_attempt.saturating_add(1);
                let delay = gateway_retry_delay(retry_attempt);
                set_gateway_state(GatewayRuntimeState::Backoff {
                    attempt: retry_attempt,
                    retry_in_ms: delay.as_millis() as u64,
                    error: error.to_string(),
                });
                logging::error(&format!(
                    "Gateway bind to {}:{} failed; retrying in {}ms (attempt {}): {error}",
                    config.bind_addr,
                    config.port,
                    delay.as_millis(),
                    retry_attempt
                ));
                tokio::time::sleep(delay).await;
            }
        }
    }
}

async fn peek_request_head(tcp_stream: &tokio::net::TcpStream) -> Result<String> {
    let mut buf = vec![0u8; MAX_GATEWAY_REQUEST_HEAD_BYTES];
    let deadline = tokio::time::Instant::now() + GATEWAY_HANDSHAKE_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!("timed out waiting for complete gateway request headers");
        }
        let n = tokio::time::timeout(remaining, tcp_stream.peek(&mut buf))
            .await
            .context("timed out waiting for gateway request headers")??;
        if n == 0 {
            return Ok(String::new());
        }
        let head = String::from_utf8_lossy(&buf[..n]);
        if head.contains("\r\n\r\n") || head.contains("\n\n") || n == buf.len() {
            return Ok(head.into_owned());
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Route an incoming TCP connection: either plain HTTP (pair/health) or WebSocket.
///
/// We peek until the complete request head is available to classify the
/// protocol. A single short TCP segment must not make a valid WebSocket
/// handshake look like plain HTTP (and `peek` leaves the bytes untouched for
/// the protocol-specific handler).
async fn handle_connection(
    tcp_stream: tokio::net::TcpStream,
    peer_addr: SocketAddr,
    registry: Arc<tokio::sync::RwLock<DeviceRegistry>>,
    client_tx: tokio::sync::mpsc::UnboundedSender<GatewayClient>,
) -> Result<()> {
    let request_head = peek_request_head(&tcp_stream).await?;
    let is_websocket = request_head.lines().any(|line| {
        let lower = line.to_lowercase();
        lower.starts_with("upgrade:") && lower.contains("websocket")
    });

    if is_websocket {
        handle_ws_connection(tcp_stream, peer_addr, registry, client_tx).await
    } else {
        handle_http(tcp_stream, peer_addr, registry).await
    }
}

/// A gateway client ready to be plugged into handle_client
pub struct GatewayClient {
    /// The server-side end of the virtual Unix socket pair
    pub stream: crate::transport::Stream,
    /// Device info for this client
    pub device_name: String,
    /// Device ID
    pub device_id: String,
}

/// Handle a single incoming TCP connection: upgrade to WebSocket, auth, bridge.
async fn handle_ws_connection(
    tcp_stream: tokio::net::TcpStream,
    peer_addr: SocketAddr,
    registry: Arc<tokio::sync::RwLock<DeviceRegistry>>,
    client_tx: tokio::sync::mpsc::UnboundedSender<GatewayClient>,
) -> Result<()> {
    // Perform WebSocket handshake with a callback to inspect headers.
    // Only the Authorization header is accepted. Query-string tokens
    // (?token=…) are rejected outright (review-28 #6): URLs are written to
    // proxy/server logs, browser history, and referrer headers, so a device
    // token in a query string is effectively a published token. Browser
    // clients must send `Authorization: Bearer <token>` during the upgrade.
    // Token validation happens HERE, before the handshake completes, so
    // revoked/unknown tokens receive a proper 401 instead of a silent
    // accept-then-drop (which clients cannot distinguish from network flakes).
    let auth = Arc::new(std::sync::Mutex::new(None::<(WsAuth, AuthorizedDevice)>));
    let auth_cb = Arc::clone(&auth);

    let ws_stream = tokio::time::timeout(
        GATEWAY_HANDSHAKE_TIMEOUT,
        tokio_tungstenite::accept_hdr_async(
            tcp_stream,
            |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
             response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                if request.uri().path() != "/ws" {
                    return Err(ws_error_response(
                        404,
                        "Not Found",
                        "WebSocket endpoint not found",
                    ));
                }

                // DNS-rebinding / cross-site guard: a browser page on
                // any other origin must not be able to open (or even
                // probe) the loopback gateway. Native clients send no
                // Origin; browser clients must be loopback-origin.
                // A present Host must likewise name this machine.
                let header = |name: &str| {
                    request
                        .headers()
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                };
                if let Some(origin) = header("origin")
                    && allowed_cors_origin(origin).is_none()
                {
                    return Err(ws_error_response(403, "Forbidden", "Origin not allowed"));
                }
                if let Some(host) = header("host")
                    && !is_loopback_bind(host)
                {
                    return Err(ws_error_response(403, "Forbidden", "Host not allowed"));
                }

                let ws_auth = extract_ws_auth(request)?;
                refuse_query_token_source(&ws_auth)?;
                // Reload from disk to pick up newly paired or revoked devices.
                let device = authorize_ws_device(&DeviceRegistry::load(), &ws_auth.token)?;
                let mut guard = auth_cb
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *guard = Some((ws_auth, device));
                Ok(response)
            },
        ),
    )
    .await
    .context("WebSocket handshake timed out")??;

    let (auth, device) = auth
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .ok_or_else(|| anyhow::anyhow!("No auth token provided"))?;
    let token = auth.token;
    let (device_name, device_id) = (device.name, device.id);

    // Defense in depth: the handshake callback already rejects query-string
    // tokens, but never let one reach a session even if that check regresses.
    if auth.source == WsAuthSource::Query {
        anyhow::bail!(
            "Gateway: refusing query-string token auth from {peer_addr}; \
             use the Authorization: Bearer header"
        );
    }

    {
        let mut reg = registry.write().await;
        // Reload from disk so the shared registry matches what we validated.
        *reg = DeviceRegistry::load();
        reg.touch_device(&token);
    }

    logging::info(&format!(
        "Gateway: {} connected (device: {}, addr: {})",
        device_name, device_id, peer_addr
    ));

    // Create a virtual Unix socket pair
    let (server_stream, bridge_stream) = crate::transport::stream_pair()
        .map_err(|e| anyhow::anyhow!("Failed to create socket pair: {}", e))?;

    // Send the server-side stream to the main server loop for handle_client
    client_tx.send(GatewayClient {
        stream: server_stream,
        device_name: device_name.clone(),
        device_id,
    })?;

    // Bridge WebSocket frames <-> newline-delimited JSON on the bridge stream
    let (ws_sink, ws_source) = ws_stream.split();
    let ws_sink = Arc::new(tokio::sync::Mutex::new(ws_sink));

    let (bridge_reader, bridge_writer) = bridge_stream.into_split();
    let mut bridge_reader = BufReader::new(bridge_reader);
    let bridge_writer = Arc::new(tokio::sync::Mutex::new(bridge_writer));

    // Task 1: WebSocket → Unix socket (client requests)
    let writer_for_ws = Arc::clone(&bridge_writer);
    let sink_for_ping = Arc::clone(&ws_sink);
    let sink_for_unix = Arc::clone(&ws_sink);
    let sink_for_keepalive = Arc::clone(&ws_sink);
    let ws_to_unix = tokio::spawn(async move {
        let mut ws_source = ws_source;
        while let Some(msg) = ws_source.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    let mut writer = writer_for_ws.lock().await;
                    if text.ends_with('\n') {
                        if writer.write_all(text.as_bytes()).await.is_err() {
                            break;
                        }
                    } else {
                        if writer.write_all(text.as_bytes()).await.is_err() {
                            break;
                        }
                        if writer.write_all(b"\n").await.is_err() {
                            break;
                        }
                    }
                    if writer.flush().await.is_err() {
                        break;
                    }
                }
                Ok(Message::Close(_)) => break,
                Ok(Message::Ping(data)) => {
                    let mut sink = sink_for_ping.lock().await;
                    let _ = sink.send(Message::Pong(data)).await;
                }
                Err(_) => break,
                _ => {}
            }
        }
    });

    let keepalive_device_name = device_name.clone();
    let keepalive = tokio::spawn(async move {
        let mut interval =
            tokio::time::interval(Duration::from_secs(WEBSOCKET_KEEPALIVE_INTERVAL_SECS));
        loop {
            interval.tick().await;
            let mut sink = sink_for_keepalive.lock().await;
            if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                logging::info(&format!(
                    "Gateway: stopping keepalive for {} after ping send failure",
                    keepalive_device_name
                ));
                break;
            }
        }
    });

    // Task 2: Unix socket → WebSocket (server events)
    let unix_to_ws = tokio::spawn(async move {
        let mut line = String::new();
        loop {
            line.clear();
            match bridge_reader.read_line(&mut line).await {
                Ok(0) => break, // EOF
                Ok(_) => {
                    let trimmed = line.trim_end().to_string();
                    if !trimmed.is_empty() {
                        let mut sink = sink_for_unix.lock().await;
                        if sink.send(Message::Text(trimmed.into())).await.is_err() {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });

    // Wait for either direction to finish
    tokio::pin!(ws_to_unix);
    tokio::pin!(unix_to_ws);
    tokio::pin!(keepalive);

    tokio::select! {
        _ = &mut ws_to_unix => {}
        _ = &mut unix_to_ws => {}
        _ = &mut keepalive => {}
    }

    ws_to_unix.abort();
    unix_to_ws.abort();
    keepalive.abort();

    logging::info(&format!("Gateway: {} disconnected", device_name));
    Ok(())
}

/// Finds the end of HTTP headers (`\r\n\r\n`), returning the offset of the
/// terminator start.
fn find_header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|w| w == b"\r\n\r\n")
}

/// The only origins a browser may use against the loopback gateway:
/// http(s) origins whose host is this machine. Returns the exact
/// origin to echo in `Access-Control-Allow-Origin` — never `*`
/// (a wildcard let any website read `/health` and drive `/pair`
/// from the operator's browser), and credentials are never allowed
/// (`Access-Control-Allow-Credentials` is never emitted; auth is a
/// bearer header the page must already possess). Anything else —
/// other hosts, userinfo, paths, opaque `null` origins — is refused.
fn allowed_cors_origin(origin: &str) -> Option<String> {
    let origin = origin.trim();
    let (scheme, authority) = origin.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    if authority.is_empty() || authority.contains(['@', '/', '?', '#', ' ', '\t', '\r', '\n']) {
        return None;
    }
    if !is_loopback_bind(authority) {
        return None;
    }
    Some(origin.to_string())
}

fn cors_headers(allowed_origin: Option<&str>) -> String {
    match allowed_origin {
        Some(origin) => format!("Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\n"),
        None => String::new(),
    }
}

fn http_response(
    status: u16,
    status_text: &str,
    body: &str,
    allowed_origin: Option<&str>,
) -> Vec<u8> {
    format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
        status,
        status_text,
        body.len(),
        cors_headers(allowed_origin),
        body
    )
    .into_bytes()
}

/// Handle a plain HTTP request (not WebSocket).
/// Supports:
///   GET  /health  - server status
///   POST /pair    - exchange pairing code for auth token
///   OPTIONS *     - CORS preflight
async fn handle_http(
    mut tcp_stream: tokio::net::TcpStream,
    peer_addr: SocketAddr,
    registry: Arc<tokio::sync::RwLock<DeviceRegistry>>,
) -> Result<()> {
    let mut buf = vec![0u8; 8192];
    let mut filled = 0usize;
    // Read until end of headers. Clients like URLSession may deliver headers
    // and body in separate TCP segments, so a single read is not enough.
    let header_end = loop {
        if filled == buf.len() {
            buf.resize(buf.len() * 2, 0);
        }
        let n = tcp_stream.read(&mut buf[filled..]).await?;
        if n == 0 {
            break None;
        }
        filled += n;
        if let Some(pos) = find_header_end(&buf[..filled]) {
            break Some(pos);
        }
        if filled > 64 * 1024 {
            anyhow::bail!("HTTP request headers too large from {}", peer_addr);
        }
    };
    let Some(header_end) = header_end else {
        anyhow::bail!("HTTP connection closed before headers from {}", peer_addr);
    };

    // Read the remaining body bytes per Content-Length, if any.
    let headers_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_length = headers_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let body_start = header_end + 4;
    let expected_total = body_start.saturating_add(content_length.min(1024 * 1024));
    while filled < expected_total {
        if filled == buf.len() {
            buf.resize(expected_total.max(buf.len() * 2), 0);
        }
        let n = tcp_stream.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    let request = String::from_utf8_lossy(&buf[..filled]);

    // Cross-site / DNS-rebinding guard (see allowed_cors_origin):
    // a present Host must name this machine, and a present Origin
    // must be a loopback origin. Native clients send neither or a
    // loopback Host and are unaffected.
    let header_value = |name: &str| {
        headers_text.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    };
    let origin = header_value("origin");
    let allowed_origin = origin.as_deref().and_then(allowed_cors_origin);
    if origin.is_some() && allowed_origin.is_none() {
        let body = serde_json::json!({"error": "Origin not allowed"});
        let response = http_response(403, "Forbidden", &body.to_string(), None);
        tcp_stream.write_all(&response).await?;
        tcp_stream.shutdown().await?;
        return Ok(());
    }
    if let Some(host) = header_value("host")
        && !is_loopback_bind(&host)
    {
        let body = serde_json::json!({"error": "Host not allowed"});
        let response = http_response(403, "Forbidden", &body.to_string(), None);
        tcp_stream.write_all(&response).await?;
        tcp_stream.shutdown().await?;
        return Ok(());
    }
    let allowed_origin = allowed_origin.as_deref();

    let first_line = request.lines().next().unwrap_or("");
    let (method, path) = {
        let parts: Vec<&str> = first_line.split_whitespace().collect();
        if parts.len() >= 2 {
            (parts[0], parts[1])
        } else {
            ("", "")
        }
    };

    // Strip query params from path for matching
    let path_base = path.split('?').next().unwrap_or(path);

    logging::info(&format!(
        "Gateway HTTP: {} {} from {}",
        method, path_base, peer_addr
    ));

    let response = match (method, path_base) {
        ("GET", "/health") => {
            let body = serde_json::json!({
                "status": "ok",
                "version": crate::alphacode_build_meta::version(),
                "gateway": true,
                "gateway_runtime": gateway_runtime_state(),
            });
            http_response(200, "OK", &body.to_string(), allowed_origin)
        }

        ("POST", "/pair") => {
            // Extract JSON body (after \r\n\r\n)
            let body_str = request.split("\r\n\r\n").nth(1).unwrap_or("");
            handle_pair_request(body_str, &registry, peer_addr, allowed_origin).await
        }

        ("OPTIONS", _) => {
            // CORS preflight: echo only an allowlisted loopback
            // origin (a disallowed Origin was refused above); no
            // Origin means a non-browser client, which needs no
            // CORS grant at all. Never wildcard, never credentials.
            match allowed_origin {
                Some(origin) => format!(
                    "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: {origin}\r\nVary: Origin\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nAccess-Control-Max-Age: 600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .into_bytes(),
                None => "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
                    .into_bytes(),
            }
        }

        _ => {
            let body = serde_json::json!({"error": "Not found"});
            http_response(404, "Not Found", &body.to_string(), allowed_origin)
        }
    };

    tcp_stream.write_all(&response).await?;
    tcp_stream.shutdown().await?;
    Ok(())
}

// Per-peer pairing attempt limiters, keyed by source IP (review-28 #6).
/// Ports are not part of the key: an attacker rotating ephemeral ports must
/// not reset their budget. Entries are tiny and bounded by distinct source
/// IPs seen by this process; lockout state is intentionally not persisted.
static PAIRING_LIMITERS: OnceLock<
    std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, PairingAttemptLimiter>>,
> = OnceLock::new();

fn pairing_limiters()
-> &'static std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, PairingAttemptLimiter>> {
    PAIRING_LIMITERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn pairing_is_locked_out(peer: std::net::IpAddr) -> bool {
    let mut limiters = pairing_limiters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    limiters
        .entry(peer)
        .or_default()
        .is_locked_out(std::time::Instant::now())
}

fn pairing_record_failure(peer: std::net::IpAddr) -> bool {
    let mut limiters = pairing_limiters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    limiters
        .entry(peer)
        .or_default()
        .record_failure(std::time::Instant::now())
}

fn pairing_record_success(peer: std::net::IpAddr) {
    let mut limiters = pairing_limiters()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    limiters.entry(peer).or_default().record_success();
}

/// Handle POST /pair request.
///
/// Expected JSON body:
/// ```json
/// {
///   "code": "123456",
///   "device_id": "uuid-here",
///   "device_name": "Jeremy's iPhone",
///   "apns_token": "optional-apns-token"
/// }
/// ```
///
/// Returns:
/// ```json
/// {
///   "token": "hex-auth-token",
///   "server_name": "alphacode",
///   "server_version": "v0.4.0"
/// }
/// ```
async fn handle_pair_request(
    body: &str,
    registry: &Arc<tokio::sync::RwLock<DeviceRegistry>>,
    peer_addr: SocketAddr,
    allowed_origin: Option<&str>,
) -> Vec<u8> {
    #[derive(serde::Deserialize)]
    struct PairRequest {
        code: String,
        device_id: String,
        device_name: String,
        apns_token: Option<String>,
    }

    // Brute-force guard first: a locked-out peer gets 429 without its code
    // being checked at all (checking it would consume a valid code and leak
    // validity through timing/behaviour differences).
    if pairing_is_locked_out(peer_addr.ip()) {
        let body = serde_json::json!({
            "error": "Too many failed pairing attempts; try again later"
        });
        return http_response(429, "Too Many Requests", &body.to_string(), allowed_origin);
    }

    let req: PairRequest = match serde_json::from_str(body) {
        Ok(r) => r,
        Err(e) => {
            let body = serde_json::json!({"error": format!("Invalid JSON: {}", e)});
            return http_response(400, "Bad Request", &body.to_string(), allowed_origin);
        }
    };

    let mut reg = registry.write().await;

    // Reload from disk - pairing codes are generated by `alphacode pair` CLI
    *reg = DeviceRegistry::load();

    if !reg.validate_code(&req.code) {
        let locked = pairing_record_failure(peer_addr.ip());
        if locked {
            logging::error(&format!(
                "Gateway: pairing lockout engaged for {} after repeated invalid codes",
                peer_addr.ip()
            ));
        }
        let body = serde_json::json!({"error": "Invalid or expired pairing code"});
        return http_response(401, "Unauthorized", &body.to_string(), allowed_origin);
    }
    pairing_record_success(peer_addr.ip());

    let token = reg.pair_device(
        req.device_id.clone(),
        req.device_name.clone(),
        req.apns_token,
    );

    logging::info(&format!(
        "Gateway: paired device '{}' ({})",
        req.device_name, req.device_id
    ));

    let body = serde_json::json!({
        "token": token,
        "server_name": "alphacode",
        "server_version": crate::alphacode_build_meta::version(),
    });
    http_response(200, "OK", &body.to_string(), allowed_origin)
}

// ---------------------------------------------------------------------------
// Reachable-host resolution
// ---------------------------------------------------------------------------

/// Placeholder returned when no reachable host name can be determined.
pub const UNKNOWN_CONNECT_HOST: &str = "<this-machine>";

/// Parse the machine's own MagicDNS name out of `tailscale status --json`.
pub fn parse_tailscale_dns_name(status_json: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(status_json).ok()?;
    let dns_name = value
        .get("Self")?
        .get("DNSName")?
        .as_str()?
        .trim()
        .trim_end_matches('.')
        .to_string();

    if dns_name.is_empty() {
        None
    } else {
        Some(dns_name)
    }
}

/// Best-effort MagicDNS name for this machine, if Tailscale is installed.
pub fn detect_tailscale_dns_name() -> Option<String> {
    let output = crate::alphacode_base::platform::helper_command("tailscale")
        .args(["status", "--json"])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    parse_tailscale_dns_name(&output.stdout)
}

/// Resolve the address a remote client should actually dial.
///
/// A wildcard `bind_addr` says nothing about how to reach this machine, so fall
/// back through the explicit override, Tailscale MagicDNS, and finally the
/// system hostname.
pub fn resolve_connect_host(bind_addr: &str) -> String {
    if bind_addr != "0.0.0.0" && bind_addr != "::" {
        return bind_addr.to_string();
    }

    if let Some(host) = std::env::var("ALPHACODE_GATEWAY_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return host;
    }

    if let Some(host) = detect_tailscale_dns_name() {
        return host;
    }

    system_hostname().unwrap_or_else(|| UNKNOWN_CONNECT_HOST.to_string())
}

/// The system hostname, via `$HOSTNAME` and then the `hostname` command.
///
/// `$HOSTNAME` is a shell variable that is frequently not exported, so it
/// cannot be the only source.
fn system_hostname() -> Option<String> {
    if let Some(host) = std::env::var("HOSTNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(host);
    }

    match crate::alphacode_base::platform::helper_command("hostname").output() {
        Ok(output) if output.status.success() => {
            let host = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if host.is_empty() { None } else { Some(host) }
        }
        Ok(output) => {
            logging::info(&format!(
                "gateway: `hostname` exited with {}; cannot infer a reachable address",
                output.status
            ));
            None
        }
        Err(error) => {
            logging::info(&format!(
                "gateway: could not run `hostname` ({error}); cannot infer a reachable address"
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_bind_validation_allows_loopback_without_tls() {
        for addr in ["127.0.0.1", "127.0.0.53", "::1", "[::1]", "localhost"] {
            assert!(
                validate_gateway_bind(addr, false).is_ok(),
                "loopback bind {addr} must be allowed"
            );
            assert!(is_loopback_bind(addr), "{addr}");
        }
    }

    #[test]
    fn gateway_bind_validation_accepts_loopback_with_port() {
        // A socket-address form ("host:port") is what `bind_hint` and most
        // operators write; the port must not turn a loopback bind into a
        // refused one. Both bare-IP and bracketed-IPv6 forms are covered.
        for addr in [
            "127.0.0.1:8765",
            "127.0.0.53:7643",
            "[::1]:8765",
            "localhost:8765",
        ] {
            assert!(
                validate_gateway_bind(addr, false).is_ok(),
                "loopback bind with port {addr} must be allowed"
            );
            assert!(is_loopback_bind(addr), "{addr}");
        }
        for addr in ["0.0.0.0:8765", "[::]:8765", "192.168.1.10:8765"] {
            assert!(
                validate_gateway_bind(addr, false).is_err(),
                "non-loopback bind with port {addr} must fail closed"
            );
            assert!(!is_loopback_bind(addr), "{addr}");
        }
    }

    #[test]
    fn gateway_bind_validation_rejects_non_loopback_without_tls() {
        for addr in [
            "0.0.0.0",
            "::",
            "192.168.1.10",
            "100.64.1.5",
            "example.com",
            "",
        ] {
            assert!(
                validate_gateway_bind(addr, false).is_err(),
                "non-loopback bind {addr:?} without TLS must fail closed"
            );
            assert!(!is_loopback_bind(addr), "{addr:?}");
        }
    }

    #[test]
    fn gateway_bind_validation_allows_non_loopback_only_with_tls() {
        // The parameter exists for a future TLS listener; today run_gateway
        // always passes false, so this arm is unreachable in production.
        assert!(validate_gateway_bind("0.0.0.0", true).is_ok());
    }

    #[test]
    fn gateway_default_config_binds_loopback_only() {
        let config = GatewayConfig::default();
        assert_eq!(config.bind_addr, "127.0.0.1");
        assert!(validate_gateway_bind(&config.bind_addr, false).is_ok());
    }

    #[test]
    fn gateway_cors_allows_only_loopback_origins_exactly() {
        for origin in [
            "http://127.0.0.1:7643",
            "http://localhost:3000",
            "https://[::1]:8443",
            "http://127.0.0.53",
        ] {
            assert_eq!(
                allowed_cors_origin(origin).as_deref(),
                Some(origin),
                "{origin}"
            );
        }
        for origin in [
            "https://evil.test",
            "http://127.0.0.1.evil.test",
            "http://user@127.0.0.1:7643",
            "http://127.0.0.1:7643/path",
            "null",
            "*",
            "file://localhost",
            "http://192.168.1.10:7643",
            "",
        ] {
            assert_eq!(allowed_cors_origin(origin), None, "{origin:?}");
        }
        // Responses never carry a wildcard or a credentials grant.
        let denied = String::from_utf8(http_response(200, "OK", "{}", None)).unwrap();
        assert!(!denied.contains("Access-Control-Allow-Origin"), "{denied}");
        let allowed = String::from_utf8(http_response(
            200,
            "OK",
            "{}",
            Some("http://localhost:3000"),
        ))
        .unwrap();
        assert!(
            allowed.contains("Access-Control-Allow-Origin: http://localhost:3000"),
            "{allowed}"
        );
        assert!(!allowed.contains("Allow-Origin: *"), "{allowed}");
        assert!(!allowed.contains("Allow-Credentials"), "{allowed}");
    }

    #[test]
    fn gateway_retry_delay_is_bounded_exponential_backoff() {
        assert_eq!(gateway_retry_delay(1), Duration::from_millis(100));
        assert_eq!(gateway_retry_delay(2), Duration::from_millis(200));
        assert_eq!(gateway_retry_delay(6), Duration::from_millis(3200));
        assert_eq!(gateway_retry_delay(7), MAX_GATEWAY_RETRY_DELAY);
        assert_eq!(gateway_retry_delay(u32::MAX), MAX_GATEWAY_RETRY_DELAY);
    }
}
