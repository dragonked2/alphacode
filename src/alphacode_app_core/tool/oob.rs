//! Out-of-band callback listener for blind vulnerability classes.
//!
//! Blind SSRF, XXE, and command injection cannot be confirmed in-band:
//! the proof is the target connecting back to a listener the operator
//! controls, carrying a per-probe token. This tool is that listener.
//!
//! Honest bound: a local listener only proves anything when the target
//! can route back to this host (lab/LAN target, public address with a
//! forwarded port, or an operator-supplied tunnel named via
//! `public_base_url`). It sends no target traffic itself — the probe
//! that triggers the callback still runs through the scope-gated HTTP
//! tools — so it is deliberately not a network tool for scope purposes.
//!
//! Correlation: the token is the first path segment, a free-form probe
//! label follows it (`/<token>/<label>`), so one listener serves many
//! probes and every hit self-attributes. Requests without the token are
//! counted and dropped, never recorded as evidence: internet scanner
//! noise must not become a finding. `response_body` lets the listener
//! serve an external DTD for blind XXE.

use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::RwLock;

const MAX_LISTENERS_PER_SESSION: usize = 4;
const MAX_HITS: usize = 256;
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 8 * 1024;
const DEFAULT_TTL_SECS: u64 = 1800;
const MAX_TTL_SECS: u64 = 14400;

#[derive(Clone, Debug, serde::Serialize)]
struct Hit {
    at: String,
    peer_ip: String,
    method: String,
    probe_label: String,
    path: String,
    headers: Vec<String>,
    body_preview: String,
}

struct Listener {
    kind: &'static str,
    bind_addr: SocketAddr,
    hits: Arc<Mutex<Vec<Hit>>>,
    dropped_unmatched: Arc<Mutex<u64>>,
    expires_at: std::time::Instant,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
pub struct OobTool {
    /// Keyed by (owner session, listener id): base tools are
    /// process-shared, so unkeyed state would leak hits across sessions.
    listeners: Arc<RwLock<HashMap<(String, String), Listener>>>,
}

#[derive(Deserialize)]
struct OobInput {
    action: String,
    #[serde(default)]
    listener_id: Option<String>,
    #[serde(default)]
    bind: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    public_base_url: Option<String>,
    #[serde(default)]
    ttl_secs: Option<u64>,
    #[serde(default)]
    response_body: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    wait_secs: Option<u64>,
    /// start_dns: base domain the token hangs under
    /// (`<label>.<token>.<base_domain>`).
    #[serde(default)]
    base_domain: Option<String>,
    /// start_dns: answer NXDOMAIN instead of an A record.
    #[serde(default)]
    nxdomain: Option<bool>,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

// ---------------------------------------------------------------------------
// DNS OOB listener
// ---------------------------------------------------------------------------
//
// Blind SSRF/XXE often cannot reach an HTTP listener but the target's
// resolver still leaks a DNS query: `<label>.<token>.<base>` encodes
// the probe in the QNAME. This listener answers A queries with
// 127.0.0.1 (or NXDOMAIN) and records only queries carrying the
// token label; everything else is counted and dropped, same
// anti-scanner-noise rule as the HTTP listener. Honest bound: the
// query must actually be routed here (delegated subdomain, lab
// resolver, or `public_base_url`-style operator domain pointing at
// this host) — a loopback UDP socket sees nothing from the internet.

/// Parse a DNS question section: returns (qname labels, qtype,
/// question end offset). Pure; malformed packets return None.
pub fn parse_dns_question(packet: &[u8]) -> Option<(Vec<String>, u16, usize)> {
    if packet.len() < 12 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    if qdcount == 0 {
        return None;
    }
    let mut offset = 12usize;
    let mut labels = Vec::new();
    loop {
        let len = *packet.get(offset)? as usize;
        offset += 1;
        if len == 0 {
            break;
        }
        if len & 0xC0 != 0 || offset + len > packet.len() {
            return None; // compression in a question / truncation
        }
        labels.push(String::from_utf8_lossy(&packet[offset..offset + len]).to_string());
        offset += len;
        if labels.len() > 32 {
            return None;
        }
    }
    if offset + 4 > packet.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([packet[offset], packet[offset + 1]]);
    Some((labels, qtype, offset + 4))
}

/// Correlation: QNAME is `<label>.<token>.<base...>` (label optional:
/// `<token>.<base...>`). Returns the probe label when the token
/// matches, so one listener attributes many probes.
pub fn dns_probe_label(labels: &[String], token: &str) -> Option<String> {
    let lower: Vec<String> = labels.iter().map(|l| l.to_ascii_lowercase()).collect();
    let token = token.to_ascii_lowercase();
    if lower.first().is_some_and(|first| first == &token) {
        return Some(String::new());
    }
    if lower.get(1).is_some_and(|second| second == &token) {
        return Some(lower[0].clone());
    }
    None
}

/// Build the response: A answer 127.0.0.1 for A queries, NXDOMAIN
/// otherwise (or when `nxdomain` is set, for resolver-behavior
/// differentials). Pure.
pub fn build_dns_response(
    query: &[u8],
    question_end: usize,
    qtype: u16,
    nxdomain: bool,
) -> Vec<u8> {
    let mut response = Vec::with_capacity(question_end + 16);
    response.extend_from_slice(&query[..question_end.min(query.len())]);
    // Flags: QR=1, AA=1, RD copied, RA=0; RCODE 3 for NXDOMAIN.
    let rd = query.get(2).copied().unwrap_or(0) & 0x01;
    response[2] = 0x84 | rd;
    response[3] = if nxdomain { 0x03 } else { 0x00 };
    let answer = !nxdomain && qtype == 1;
    response[6..8].copy_from_slice(&u16::from(answer).to_be_bytes());
    response[8..10].copy_from_slice(&0u16.to_be_bytes());
    response[10..12].copy_from_slice(&0u16.to_be_bytes());
    if answer {
        response.extend_from_slice(&[0xC0, 0x0C]); // name pointer
        response.extend_from_slice(&1u16.to_be_bytes()); // A
        response.extend_from_slice(&1u16.to_be_bytes()); // IN
        response.extend_from_slice(&60u32.to_be_bytes()); // TTL
        response.extend_from_slice(&4u16.to_be_bytes());
        response.extend_from_slice(&[127, 0, 0, 1]);
    }
    response
}

async fn serve_dns(
    udp: tokio::net::UdpSocket,
    token: String,
    nxdomain: bool,
    hits: Arc<Mutex<Vec<Hit>>>,
    dropped: Arc<Mutex<u64>>,
    deadline: std::time::Instant,
) {
    let mut buf = vec![0u8; 2048];
    loop {
        let received = tokio::time::timeout_at(deadline.into(), udp.recv_from(&mut buf)).await;
        let Ok(Ok((len, peer))) = received else {
            return;
        };
        let packet = &buf[..len];
        let Some((labels, qtype, question_end)) = parse_dns_question(packet) else {
            if let Ok(mut count) = dropped.lock() {
                *count += 1;
            }
            continue;
        };
        match dns_probe_label(&labels, &token) {
            Some(probe_label) => {
                let hit = Hit {
                    at: now_rfc3339(),
                    peer_ip: peer.ip().to_string(),
                    method: format!("DNS qtype={qtype}"),
                    probe_label,
                    path: labels.join("."),
                    headers: Vec::new(),
                    body_preview: String::new(),
                };
                if let Ok(mut guard) = hits.lock() {
                    if guard.len() >= MAX_HITS {
                        guard.remove(0);
                    }
                    guard.push(hit);
                }
            }
            None => {
                if let Ok(mut count) = dropped.lock() {
                    *count += 1;
                }
            }
        }
        let response = build_dns_response(packet, question_end, qtype, nxdomain);
        let _ = udp.send_to(&response, peer).await;
    }
}

async fn serve(
    tcp: tokio::net::TcpListener,
    token: String,
    response_body: Option<String>,
    hits: Arc<Mutex<Vec<Hit>>>,
    dropped: Arc<Mutex<u64>>,
    deadline: std::time::Instant,
) {
    loop {
        let accept = tokio::time::timeout_at(deadline.into(), tcp.accept()).await;
        let Ok(Ok((mut stream, peer))) = accept else {
            // Deadline reached or listener error: TTL is the cleanup
            // mechanism (there is no session-end hook in the tool layer).
            return;
        };
        let token = token.clone();
        let response_body = response_body.clone();
        let hits = hits.clone();
        let dropped = dropped.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_REQUEST_BYTES];
            let mut read = 0usize;
            let read_result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    match stream.read(&mut buf[read..]).await {
                        Ok(0) => break,
                        Ok(n) => {
                            read += n;
                            if read >= MAX_REQUEST_BYTES
                                || buf[..read].windows(4).any(|w| w == b"\r\n\r\n")
                            {
                                // Headers complete (plus whatever body
                                // arrived with them) is enough evidence.
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .await;
            if read_result.is_err() && read == 0 {
                return;
            }
            let text = String::from_utf8_lossy(&buf[..read]).to_string();
            let mut lines = text.lines();
            let request_line = lines.next().unwrap_or_default();
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_string();
            let path = parts.next().unwrap_or_default().to_string();
            let headers: Vec<String> = lines
                .take_while(|line| !line.is_empty())
                .take(50)
                .map(|line| line.chars().take(512).collect())
                .collect();
            let body_preview: String = text
                .split_once("\r\n\r\n")
                .map(|(_, body)| body.chars().take(1024).collect())
                .unwrap_or_default();

            let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            if segments.first().copied() != Some(token.as_str()) {
                if let Ok(mut count) = dropped.lock() {
                    *count += 1;
                }
            } else {
                let hit = Hit {
                    at: now_rfc3339(),
                    peer_ip: peer.ip().to_string(),
                    method,
                    probe_label: segments.get(1).copied().unwrap_or_default().to_string(),
                    path: path.chars().take(512).collect(),
                    headers,
                    body_preview,
                };
                if let Ok(mut guard) = hits.lock() {
                    if guard.len() >= MAX_HITS {
                        guard.remove(0);
                    }
                    guard.push(hit);
                }
            }
            let body = response_body.unwrap_or_else(|| "ok".to_string());
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}

#[async_trait]
impl Tool for OobTool {
    fn name(&self) -> &str {
        "oob"
    }

    fn description(&self) -> &str {
        "Out-of-band callback listener for blind SSRF/XXE/command-injection confirmation. \
         action=start binds a local HTTP listener and returns a token callback_url; \
         action=start_dns binds a UDP DNS listener for blind classes where only the \
         resolver leaks (embed <label>.<token>.<base_domain> in the probe); embed \
         callback_url + a probe label (callback_url + \"ssrf1\") in the probe sent via \
         httpflow/http, then action=poll to read hits (peer IP, method, label, headers). \
         action=stop ends it. response_body serves a fixed body (e.g. an external DTD for \
         blind XXE). Reachability bound: the target must be able to route back to this \
         host (lab/LAN, forwarded port, or operator tunnel via public_base_url); a \
         loopback listener proves nothing against a remote target that cannot reach it. \
         No hit within the wait is inconclusive, never proof the control works."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {"type": "string", "enum": ["start", "start_dns", "poll", "stop", "list"],
                    "description": "start: bind HTTP listener, returns callback_url. start_dns: bind UDP DNS listener, returns token + base_domain pattern. poll: read hits (optional wait_secs up to 60). stop: end listener. list: this session's listeners."},
                "base_domain": {"type": "string", "description": "start_dns: domain delegated/routed to this host; probes use <label>.<token>.<base_domain>."},
                "nxdomain": {"type": "boolean", "description": "start_dns: answer NXDOMAIN instead of A 127.0.0.1."},
                "listener_id": {"type": "string", "description": "poll/stop: id returned by start."},
                "bind": {"type": "string", "description": "start: bind address, default 127.0.0.1. Non-loopback exposes an inbound listener; only when the target must reach this host directly."},
                "port": {"type": "integer", "minimum": 0, "maximum": 65535, "description": "start: port, default 0 (ephemeral)."},
                "public_base_url": {"type": "string", "description": "start: operator tunnel/public base (e.g. https://tunnel.example) used to build callback_url instead of the bind address."},
                "ttl_secs": {"type": "integer", "minimum": 10, "maximum": 14400, "description": "start: listener lifetime, default 1800."},
                "response_body": {"type": "string", "description": "start: fixed response body (max 8 KiB), e.g. an external DTD for blind XXE."},
                "label": {"type": "string", "description": "start: human label for this listener."},
                "wait_secs": {"type": "integer", "minimum": 0, "maximum": 60, "description": "poll: wait up to this long for a first hit before returning."}
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: OobInput = serde_json::from_value(input)?;
        // Prune expired listeners for this session on every call.
        {
            let mut guard = self.listeners.write().await;
            let now = std::time::Instant::now();
            guard.retain(|(owner, _), listener| {
                let keep = owner != &ctx.session_id || listener.expires_at > now;
                if !keep {
                    listener.task.abort();
                }
                keep
            });
        }
        match params.action.trim().to_ascii_lowercase().as_str() {
            "start" => {
                let bind_ip = params.bind.as_deref().unwrap_or("127.0.0.1");
                let addr: SocketAddr = format!("{bind_ip}:{}", params.port.unwrap_or(0))
                    .parse()
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "bind must be an IP address (got {bind_ip:?}); use public_base_url for a tunnel hostname"
                        )
                    })?;
                if let Some(body) = &params.response_body
                    && body.len() > MAX_RESPONSE_BYTES
                {
                    anyhow::bail!("response_body exceeds {MAX_RESPONSE_BYTES} bytes");
                }
                let ttl = params
                    .ttl_secs
                    .unwrap_or(DEFAULT_TTL_SECS)
                    .clamp(10, MAX_TTL_SECS);
                let mut guard = self.listeners.write().await;
                let mine = guard
                    .keys()
                    .filter(|(owner, _)| owner == &ctx.session_id)
                    .count();
                anyhow::ensure!(
                    mine < MAX_LISTENERS_PER_SESSION,
                    "listener cap reached ({MAX_LISTENERS_PER_SESSION} per session); stop one first"
                );
                let tcp = tokio::net::TcpListener::bind(addr)
                    .await
                    .map_err(|error| anyhow::anyhow!("cannot bind {addr}: {error}"))?;
                let bound = tcp.local_addr()?;
                let token = uuid::Uuid::new_v4().simple().to_string();
                let listener_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                let hits = Arc::new(Mutex::new(Vec::new()));
                let dropped = Arc::new(Mutex::new(0u64));
                let expires_at = std::time::Instant::now() + std::time::Duration::from_secs(ttl);
                let task = tokio::spawn(serve(
                    tcp,
                    token.clone(),
                    params.response_body.clone(),
                    hits.clone(),
                    dropped.clone(),
                    expires_at,
                ));
                guard.insert(
                    (ctx.session_id.clone(), listener_id.clone()),
                    Listener {
                        kind: "http",
                        bind_addr: bound,
                        hits,
                        dropped_unmatched: dropped,
                        expires_at,
                        task,
                    },
                );
                let base = params
                    .public_base_url
                    .as_deref()
                    .map(|base| base.trim_end_matches('/').to_string())
                    .unwrap_or_else(|| format!("http://{bound}"));
                let mut out = json!({
                    "listener_id": listener_id,
                    "token": token,
                    "callback_url": format!("{base}/{token}/"),
                    "bind_addr": bound.to_string(),
                    "ttl_secs": ttl,
                    "label": params.label,
                    "usage": "Append a probe label per probe (callback_url + \"ssrf1\"), send the probe via httpflow/http, then action=poll. A hit with the target's egress IP + your label is the blind-class proof; no hit is inconclusive.",
                });
                if !bound.ip().is_loopback() {
                    out["warning"] = json!(
                        "non-loopback bind: this host now accepts inbound connections on this port until TTL/stop; the token path is the only gate"
                    );
                }
                if params.public_base_url.is_none() && bound.ip().is_loopback() {
                    out["reachability"] = json!(
                        "loopback only: a remote target cannot call back to 127.0.0.1. Bind a reachable address or supply public_base_url (operator tunnel) for internet targets"
                    );
                }
                Ok(ToolOutput::new(out.to_string()))
            }
            "start_dns" => {
                let bind_ip = params.bind.as_deref().unwrap_or("127.0.0.1");
                let addr: SocketAddr = format!("{bind_ip}:{}", params.port.unwrap_or(0))
                    .parse()
                    .map_err(|_| anyhow::anyhow!("bind must be an IP address (got {bind_ip:?})"))?;
                let ttl = params
                    .ttl_secs
                    .unwrap_or(DEFAULT_TTL_SECS)
                    .clamp(10, MAX_TTL_SECS);
                let mut guard = self.listeners.write().await;
                let mine = guard
                    .keys()
                    .filter(|(owner, _)| owner == &ctx.session_id)
                    .count();
                anyhow::ensure!(
                    mine < MAX_LISTENERS_PER_SESSION,
                    "listener cap reached ({MAX_LISTENERS_PER_SESSION} per session); stop one first"
                );
                let udp = tokio::net::UdpSocket::bind(addr)
                    .await
                    .map_err(|error| anyhow::anyhow!("cannot bind UDP {addr}: {error}"))?;
                let bound = udp.local_addr()?;
                // DNS labels cap at 63 chars; 16 hex chars of token
                // is plenty of correlation entropy per listener.
                let token = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
                let listener_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                let hits = Arc::new(Mutex::new(Vec::new()));
                let dropped = Arc::new(Mutex::new(0u64));
                let expires_at = std::time::Instant::now() + std::time::Duration::from_secs(ttl);
                let task = tokio::spawn(serve_dns(
                    udp,
                    token.clone(),
                    params.nxdomain.unwrap_or(false),
                    hits.clone(),
                    dropped.clone(),
                    expires_at,
                ));
                guard.insert(
                    (ctx.session_id.clone(), listener_id.clone()),
                    Listener {
                        kind: "dns",
                        bind_addr: bound,
                        hits,
                        dropped_unmatched: dropped,
                        expires_at,
                        task,
                    },
                );
                let base_domain = params
                    .base_domain
                    .as_deref()
                    .unwrap_or("oob.invalid")
                    .trim_matches('.')
                    .to_string();
                Ok(ToolOutput::new(
                    json!({
                        "listener_id": listener_id,
                        "kind": "dns",
                        "token": token,
                        "bind_addr": bound.to_string(),
                        "probe_pattern": format!("<label>.{token}.{base_domain}"),
                        "usage": "Embed a unique label per probe (ssrf1.<token>.<base>) in the target-side URL/hostname; the resolver query is the blind proof. Poll for hits with resolver peer IP + label.",
                        "reachability": "queries must route to this host: delegate the base domain's NS here, use a lab resolver, or bind a reachable address on port 53. Loopback proves nothing against a remote target.",
                    })
                    .to_string(),
                ))
            }
            "poll" => {
                let listener_id = params.listener_id.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("poll requires listener_id from action=start")
                })?;
                let wait = params.wait_secs.unwrap_or(0).min(60);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
                loop {
                    let snapshot = {
                        let guard = self.listeners.read().await;
                        guard
                            .get(&(ctx.session_id.clone(), listener_id.to_string()))
                            .map(|listener| {
                                (
                                    listener
                                        .hits
                                        .lock()
                                        .map(|hits| hits.clone())
                                        .unwrap_or_default(),
                                    listener
                                        .dropped_unmatched
                                        .lock()
                                        .map(|count| *count)
                                        .unwrap_or(0),
                                )
                            })
                    };
                    let Some((hits, dropped)) = snapshot else {
                        anyhow::bail!(
                            "unknown listener_id {listener_id:?} for this session (expired, stopped, or another session's); action=list shows yours, action=start creates one"
                        );
                    };
                    if !hits.is_empty() || std::time::Instant::now() >= deadline {
                        return Ok(ToolOutput::new(
                            json!({
                                "listener_id": listener_id,
                                "hits": hits,
                                "hit_count": hits.len(),
                                "dropped_unmatched_requests": dropped,
                                "interpretation": if hits.is_empty() {
                                    "no callback yet: inconclusive, not proof the control works. Check target-to-listener reachability before concluding"
                                } else {
                                    "callback received: token + probe label + peer IP attribute it to your probe; record as evidence with the triggering request"
                                },
                            })
                            .to_string(),
                        ));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
            "stop" => {
                let listener_id = params.listener_id.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("stop requires listener_id from action=start")
                })?;
                let mut guard = self.listeners.write().await;
                match guard.remove(&(ctx.session_id.clone(), listener_id.to_string())) {
                    Some(listener) => {
                        listener.task.abort();
                        let hit_count = listener.hits.lock().map(|hits| hits.len()).unwrap_or(0);
                        Ok(ToolOutput::new(
                            json!({"listener_id": listener_id, "stopped": true, "hit_count": hit_count})
                                .to_string(),
                        ))
                    }
                    None => anyhow::bail!(
                        "unknown listener_id {listener_id:?} for this session; action=list shows yours"
                    ),
                }
            }
            "list" => {
                let guard = self.listeners.read().await;
                let mine: Vec<Value> = guard
                    .iter()
                    .filter(|((owner, _), _)| owner == &ctx.session_id)
                    .map(|((_, id), listener)| {
                        json!({
                            "listener_id": id,
                            "kind": listener.kind,
                            "bind_addr": listener.bind_addr.to_string(),
                            "hit_count": listener.hits.lock().map(|hits| hits.len()).unwrap_or(0),
                            "expires_in_secs": listener
                                .expires_at
                                .saturating_duration_since(std::time::Instant::now())
                                .as_secs(),
                        })
                    })
                    .collect();
                Ok(ToolOutput::new(json!({"listeners": mine}).to_string()))
            }
            other => anyhow::bail!(
                "unknown oob action {other:?}. Valid actions: start, start_dns, poll, stop, list. Example: {{\"action\":\"start\"}} then {{\"action\":\"poll\",\"listener_id\":\"<id>\",\"wait_secs\":30}}"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(session: &str) -> ToolContext {
        ToolContext {
            session_id: session.to_string(),
            message_id: "m".into(),
            tool_call_id: "c".into(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
        }
    }

    async fn get(addr: &str, path: &str) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut stream, &mut buf)
            .await
            .unwrap();
        buf
    }

    #[tokio::test]
    async fn callback_hit_poll_stop_and_session_isolation() {
        let tool = OobTool::default();
        let started: Value = serde_json::from_str(
            &tool
                .execute(
                    json!({"action": "start", "response_body": "<!ENTITY x 'y'>"}),
                    ctx("s1"),
                )
                .await
                .unwrap()
                .output,
        )
        .unwrap();
        let id = started["listener_id"].as_str().unwrap().to_string();
        let token = started["token"].as_str().unwrap().to_string();
        let addr = started["bind_addr"].as_str().unwrap().to_string();

        // Wrong token: counted, not recorded.
        get(&addr, "/wrongtoken/probe").await;
        // Right token + label: recorded, DTD body served.
        let response = get(&addr, &format!("/{token}/ssrf1")).await;
        assert!(response.contains("<!ENTITY x 'y'>"), "{response}");

        let polled: Value = serde_json::from_str(
            &tool
                .execute(json!({"action": "poll", "listener_id": id}), ctx("s1"))
                .await
                .unwrap()
                .output,
        )
        .unwrap();
        assert_eq!(polled["hit_count"], 1);
        assert_eq!(polled["hits"][0]["probe_label"], "ssrf1");
        assert_eq!(polled["hits"][0]["peer_ip"], "127.0.0.1");
        assert_eq!(polled["dropped_unmatched_requests"], 1);

        // Another session cannot poll or stop it.
        assert!(
            tool.execute(json!({"action": "poll", "listener_id": id}), ctx("s2"))
                .await
                .is_err()
        );
        assert!(
            tool.execute(json!({"action": "stop", "listener_id": id}), ctx("s2"))
                .await
                .is_err()
        );

        let stopped: Value = serde_json::from_str(
            &tool
                .execute(json!({"action": "stop", "listener_id": id}), ctx("s1"))
                .await
                .unwrap()
                .output,
        )
        .unwrap();
        assert_eq!(stopped["hit_count"], 1);
        assert!(
            tool.execute(json!({"action": "poll", "listener_id": id}), ctx("s1"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn unknown_action_lists_valid_actions() {
        let tool = OobTool::default();
        let error = tool
            .execute(json!({"action": "launch"}), ctx("s1"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("start, start_dns, poll, stop, list"),
            "{error}"
        );
    }

    fn dns_query(name: &str, qtype: u16) -> Vec<u8> {
        let mut packet = vec![0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            packet.push(label.len() as u8);
            packet.extend_from_slice(label.as_bytes());
        }
        packet.push(0);
        packet.extend_from_slice(&qtype.to_be_bytes());
        packet.extend_from_slice(&1u16.to_be_bytes());
        packet
    }

    #[test]
    fn dns_question_parse_and_token_correlation() {
        let packet = dns_query("ssrf1.abc123.oob.example", 1);
        let (labels, qtype, end) = parse_dns_question(&packet).unwrap();
        assert_eq!(labels, vec!["ssrf1", "abc123", "oob", "example"]);
        assert_eq!(qtype, 1);
        assert_eq!(dns_probe_label(&labels, "abc123").as_deref(), Some("ssrf1"));
        assert_eq!(dns_probe_label(&labels, "other"), None);
        let bare = dns_query("abc123.oob.example", 1);
        let (labels, _, _) = parse_dns_question(&bare).unwrap();
        assert_eq!(dns_probe_label(&labels, "abc123").as_deref(), Some(""));
        assert!(parse_dns_question(&[0u8; 4]).is_none());
        let response = build_dns_response(&packet, end, 1, false);
        assert_eq!(response[2] & 0x80, 0x80, "QR set");
        assert_eq!(&response[response.len() - 4..], &[127, 0, 0, 1]);
        let nx = build_dns_response(&packet, end, 1, true);
        assert_eq!(nx[3] & 0x0F, 3, "NXDOMAIN rcode");
    }

    #[tokio::test]
    async fn dns_listener_records_token_query_and_drops_noise() {
        let tool = OobTool::default();
        let started: Value = serde_json::from_str(
            &tool
                .execute(
                    json!({"action": "start_dns", "base_domain": "oob.example"}),
                    ctx("dns1"),
                )
                .await
                .unwrap()
                .output,
        )
        .unwrap();
        let id = started["listener_id"].as_str().unwrap().to_string();
        let token = started["token"].as_str().unwrap().to_string();
        let bind = started["bind_addr"].as_str().unwrap().to_string();
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        udp.send_to(&dns_query(&format!("xxe1.{token}.oob.example"), 1), &bind)
            .await
            .unwrap();
        udp.send_to(&dns_query("scanner.noise.example", 1), &bind)
            .await
            .unwrap();
        // Poll until the listener has processed both packets: a fixed
        // sleep races the UDP reader on a loaded runner, and the poll
        // wait only guarantees the first hit, not the dropped count.
        let mut polled = Value::Null;
        for _ in 0..50 {
            polled = serde_json::from_str(
                &tool
                    .execute(
                        json!({"action": "poll", "listener_id": id, "wait_secs": 5}),
                        ctx("dns1"),
                    )
                    .await
                    .unwrap()
                    .output,
            )
            .unwrap();
            if polled["hit_count"] == 1 && polled["dropped_unmatched_requests"] == 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(polled["hit_count"], 1, "{polled}");
        assert_eq!(polled["hits"][0]["probe_label"], "xxe1");
        assert_eq!(polled["dropped_unmatched_requests"], 1);
    }
}
