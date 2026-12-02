//! Native muse.ai gateway client.
//!
//! Transport stack (derived from the muse.ai web client's own protocol):
//!
//! ```text
//! HTTPS   cookies -> POST /api/auth/check      -> access token
//!                    POST /api/hatch/token     -> gateway token
//!                    GET  /api/session         -> VM id
//! WSS     wss://hatch.metaaivm.com/v1/noise?vm_id=..&auth_token=..
//!         Noise_XX_25519_AESGCM_SHA256, empty handshake payloads
//!         protobuf NoiseTransportFrame -> Noise transport -> ServiceRequest
//! ```
//!
//! Deliberate design points:
//!
//! * Each request exclusively borrows the connection, preserving the order
//!   of reads and writes and their Noise nonces.
//! * Replies larger than one Noise message (65535 bytes) arrive split across
//!   transport frames sharing a `chunk_id`; only the joined payload parses as a
//!   `ServiceResponse`, so frames are buffered per chunk until complete.
//! * The reply to a chat message is read by polling `chat.history`, not by
//!   watching the live event stream: threaded replies never arrive as live
//!   events, and only the history shape carries the `reply_to_message_id`
//!   discriminator that separates a genuine reply from proactive pushes.

use crate::alphacode_muse::auth;
use crate::alphacode_muse::proto::{
    ApplicationRequest, BodyChunk, Header, NoiseTransportFrame, ServiceFrame, ServiceRequest,
    ServiceResponse,
};
use anyhow::{Context, Result};
use futures::{SinkExt, StreamExt};
use prost::Message as _;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message as WsMessage;

const SERVICE_DAEMON: i32 = 0;
/// `hatch.noise.ServiceType` for the sentinel service. Approval and
/// permission calls (`/approvals`, `/permissions`, ...) are routed to
/// sentinel, not daemon; sending them to daemon returns "not found".
const SERVICE_SENTINEL: i32 = 1;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Bounds for multi-frame response reassembly. `total_chunks` and
/// `chunk_index` are peer-controlled, and a single Noise message is capped
/// at 65,535 bytes by the protocol, so 512 chunks bound one reassembled
/// payload — and the total buffered across in-flight chunk ids — to
/// roughly 32 MiB. Without a bound, a hostile or broken gateway could grow
/// the reassembly buffer until the client runs out of memory, or park it
/// forever on an index that can never complete the set.
const MAX_TOTAL_CHUNKS: u32 = 512;
const MAX_BUFFERED_CHUNK_BYTES: usize = 32 * 1024 * 1024;
/// Noise caps a single message at 65535 bytes, and snow rejects a plaintext
/// larger than `65535 - 16` (the AES-GCM tag). A protobuf frame adds a small
/// header of its own, so outbound payloads are split with headroom.
const MAX_NOISE_MESSAGE: usize = 65535;
/// Largest plaintext one Noise message can carry.
const MAX_NOISE_PLAINTEXT: usize = MAX_NOISE_MESSAGE - 16;
/// Chunk payload size: comfortably under the Noise limit and under the
/// varint-encoded length of a protobuf `bytes` field, so each
/// `NoiseTransportFrame` still fits in one Noise message.
const SEND_CHUNK_SIZE: usize = 60_000;
/// Longest a single `chat.send` will wait for the assistant reply.
pub const MAX_REPLY_WAIT: Duration = Duration::from_secs(300);

/// A gateway-level error carrying the HTTP status the gateway returned.
#[derive(Debug)]
pub struct GatewayError {
    pub status: i32,
    pub body: String,
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.status < 0 {
            write!(f, "Muse gateway error: {}", self.body)
        } else {
            write!(f, "Muse gateway HTTP {}: {}", self.status, self.body)
        }
    }
}

impl std::error::Error for GatewayError {}

/// One authenticated connection to the user's personal VM gateway.
pub struct MuseGateway {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    /// Noise transport state. Stateless mode is used so encrypt/decrypt can be
    /// driven with explicit nonces.
    noise: snow::StatelessTransportState,
    send_nonce: u64,
    recv_nonce: u64,
    next_stream: i64,
    /// Partial multi-frame replies, keyed by `chunk_id`.
    chunks: HashMap<i64, HashMap<u32, Vec<u8>>>,
    pub vm_id: String,
}

impl MuseGateway {
    /// Connect using a stored cookie jar.
    pub async fn connect(cookie: &str) -> Result<Self> {
        let access_token = auth::fetch_access_token(cookie).await?;
        let vm_id = auth::fetch_vm_id(cookie).await?;
        let hatch_token = auth::fetch_hatch_token(cookie, &access_token, &vm_id).await?;
        Self::connect_with_token(&vm_id, &hatch_token).await
    }

    /// Connect with an already-minted gateway token.
    pub async fn connect_with_token(vm_id: &str, hatch_token: &str) -> Result<Self> {
        let url = gateway_noise_url(vm_id, hatch_token);

        Self::connect_at(&url, vm_id, CONNECT_TIMEOUT).await
    }

    /// Connect to an explicit gateway URL and run the Noise handshake.
    /// Split out of `connect_with_token` so tests can point the client at a
    /// local mock gateway — and shrink the timeout — without DNS, TLS, or
    /// the real service.
    async fn connect_at(url: &str, vm_id: &str, timeout: Duration) -> Result<Self> {
        let connect = tokio_tungstenite::connect_async(url);
        let (ws, _response) = tokio::time::timeout(timeout, connect)
            .await
            .context("Timed out connecting to the Muse gateway")?
            .context("Failed to connect to the Muse gateway")?;

        // Noise_XX handshake, initiator side, empty payloads both ways.
        let private = zeroize::Zeroizing::new(rand::random::<[u8; 32]>());
        let mut handshake = super::noise::builder()?
            .local_private_key(private.as_ref())
            .context("Invalid Noise private key")?
            .build_initiator()
            .context("Failed to start the Noise handshake")?;

        let mut ws = ws;
        // -> e
        let mut buf = vec![0u8; MAX_NOISE_MESSAGE];
        let len = handshake
            .write_message(&[], &mut buf)
            .context("Noise handshake write failed")?;
        ws.send(WsMessage::Binary(buf[..len].to_vec()))
            .await
            .context("Failed to send the Noise handshake")?;

        // <- e, ee, s, es
        let reply = next_binary(&mut ws, timeout).await?;
        handshake
            .read_message(&reply, &mut buf)
            .context("Noise handshake read failed")?;

        // -> s, se
        let len = handshake
            .write_message(&[], &mut buf)
            .context("Noise handshake finish failed")?;
        ws.send(WsMessage::Binary(buf[..len].to_vec()))
            .await
            .context("Failed to finish the Noise handshake")?;

        if !handshake.is_handshake_finished() {
            anyhow::bail!("Muse gateway Noise handshake did not complete");
        }
        let noise = handshake
            .into_stateless_transport_mode()
            .context("Noise transport mode failed")?;

        Ok(Self {
            ws,
            noise,
            send_nonce: 0,
            recv_nonce: 0,
            next_stream: 1,
            chunks: HashMap::new(),
            vm_id: vm_id.to_string(),
        })
    }

    // -- framing ----------------------------------------------------------

    fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        if plaintext.len() > MAX_NOISE_PLAINTEXT {
            anyhow::bail!(
                "Muse gateway payload of {} bytes exceeds one Noise message ({} bytes)",
                plaintext.len(),
                MAX_NOISE_PLAINTEXT
            );
        }
        let mut out = vec![0u8; plaintext.len() + 64];
        let len = self
            .noise
            .write_message(self.send_nonce, plaintext, &mut out)
            .context("Noise transport encrypt failed")?;
        self.send_nonce += 1;
        out.truncate(len);
        Ok(out)
    }

    fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let mut out = vec![0u8; ciphertext.len().saturating_sub(16)];
        let nonce = self.recv_nonce;
        let len = self
            .noise
            .read_message(nonce, ciphertext, &mut out)
            .context("Noise transport decrypt failed")?;
        self.recv_nonce += 1;
        out.truncate(len);
        Ok(out)
    }

    async fn send_envelope_service(
        &mut self,
        stream_id: i64,
        service: i32,
        request: ApplicationRequest,
    ) -> Result<()> {
        let frame = ServiceFrame {
            stream_id,
            request: Some(request),
            ..Default::default()
        };
        let inner = ServiceRequest {
            service,
            payload: frame.encode_to_vec(),
        };
        // A long prompt or tool result can exceed one Noise message. The
        // gateway reassembles frames that share a `chunk_id`, so split the
        // protobuf payload and send the chunks in order. A single chunk keeps
        // the common case byte-identical to the original framing.
        let payload = inner.encode_to_vec();
        let chunk_id = random_i64();
        let chunks = split_payload(&payload);
        let total_chunks = chunks.len() as u32;
        for (index, chunk) in chunks.into_iter().enumerate() {
            let transport = NoiseTransportFrame {
                chunk_id,
                chunk_index: index as u32,
                total_chunks,
                payload: chunk.to_vec(),
            };
            let cipher = self.encrypt(&transport.encode_to_vec())?;
            self.ws
                .send(WsMessage::Binary(cipher))
                .await
                .context("Failed to send to the Muse gateway")?;
        }
        Ok(())
    }

    /// Read one whole `ServiceFrame`, joining multi-frame replies. A read
    /// that reaches `deadline` is an error, which is what unary callers want.
    async fn read_frame(&mut self, deadline: Instant) -> Result<ServiceFrame> {
        match self.try_read_frame(deadline).await? {
            Some(frame) => Ok(frame),
            None => anyhow::bail!("Muse gateway response timed out"),
        }
    }

    /// Like [`Self::read_frame`] but returns `Ok(None)` when `deadline`
    /// elapses instead of erroring, so a subscription reader can keep
    /// waiting until its own overall bound.
    async fn try_read_frame(&mut self, deadline: Instant) -> Result<Option<ServiceFrame>> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let remaining = deadline - now;
            let message = match tokio::time::timeout(remaining, self.ws.next()).await {
                Err(_) => return Ok(None),
                Ok(message) => message
                    .context("Muse gateway connection closed")?
                    .context("Muse gateway connection closed")?,
            };
            let data = match message {
                WsMessage::Binary(data) => data,
                WsMessage::Ping(payload) => {
                    self.ws.send(WsMessage::Pong(payload)).await.ok();
                    continue;
                }
                WsMessage::Close(_) => anyhow::bail!("Muse gateway closed the connection"),
                _ => continue,
            };
            let plaintext = self.decrypt(&data)?;
            let transport = NoiseTransportFrame::decode(&plaintext[..])
                .context("Malformed Noise transport frame")?;
            let total = transport.total_chunks.max(1);
            let payload = if total == 1 {
                transport.payload
            } else {
                // The peer controls both fields: validate before buffering
                // anything (see MAX_TOTAL_CHUNKS).
                if total > MAX_TOTAL_CHUNKS || transport.chunk_index >= total {
                    anyhow::bail!(
                        "Muse gateway sent an out-of-range chunked frame (chunk {} of {})",
                        transport.chunk_index,
                        transport.total_chunks
                    );
                }
                {
                    let entry = self.chunks.entry(transport.chunk_id).or_default();
                    entry.insert(transport.chunk_index, transport.payload);
                }
                let complete = self
                    .chunks
                    .get(&transport.chunk_id)
                    .is_some_and(|parts| (0..total).all(|index| parts.contains_key(&index)));
                if complete {
                    let parts = self.chunks.remove(&transport.chunk_id).unwrap_or_default();
                    (0..total)
                        .filter_map(|index| parts.get(&index).cloned())
                        .flatten()
                        .collect()
                } else {
                    let buffered: usize = self
                        .chunks
                        .values()
                        .flat_map(|parts| parts.values())
                        .map(Vec::len)
                        .sum();
                    if buffered > MAX_BUFFERED_CHUNK_BYTES {
                        self.chunks.clear();
                        anyhow::bail!("Muse gateway chunked response exceeds the reassembly limit");
                    }
                    continue;
                }
            };
            let response = ServiceResponse::decode(&payload[..])
                .context("Malformed gateway service response")?;
            let frame = ServiceFrame::decode(&response.payload[..])
                .context("Malformed gateway service frame")?;
            return Ok(Some(frame));
        }
    }

    // -- request/response -------------------------------------------------

    /// Perform one unary request and return the joined response body.
    async fn exchange(
        &mut self,
        service: i32,
        verb: &str,
        path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        let stream_id = self.next_stream;
        self.next_stream += 1;

        let raw = match body {
            Some(value) => serde_json::to_vec(value)?,
            None => Vec::new(),
        };
        let mut headers = vec![Header {
            key: "x-request-id".to_string(),
            value: uuid::Uuid::new_v4().to_string(),
        }];
        if !raw.is_empty() {
            headers.push(Header {
                key: "content-type".to_string(),
                value: "application/json".to_string(),
            });
        }
        let request = ApplicationRequest {
            verb: verb.to_string(),
            path: path.to_string(),
            headers,
            body: raw,
            end_body: true,
        };
        self.send_envelope_service(stream_id, service, request)
            .await?;

        let deadline = Instant::now() + timeout;
        let mut collected: Vec<u8> = Vec::new();
        let mut status: Option<i32> = None;
        let mut error_body: Vec<u8> = Vec::new();
        let mut finished = false;

        while !finished {
            let frame = self.read_frame(deadline).await?;
            if frame.stream_id != stream_id {
                // A frame from an earlier request can arrive between polls.
                continue;
            }
            if let Some(reset) = frame.reset {
                anyhow::bail!("Muse gateway reset the stream: {}", reset.reason);
            }
            if let Some(response) = frame.response {
                status = Some(response.status);
                let sink = if (200..300).contains(&response.status) {
                    &mut collected
                } else {
                    &mut error_body
                };
                // The per-frame reassembly cap in `read_frame` does not bound
                // the application-level total across frames, so enforce the
                // same 32 MiB ceiling here before extending either sink.
                if sink.len().saturating_add(response.body.len()) > MAX_BUFFERED_CHUNK_BYTES {
                    anyhow::bail!(
                        "Muse gateway response body exceeds the {}-byte limit",
                        MAX_BUFFERED_CHUNK_BYTES
                    );
                }
                sink.extend_from_slice(&response.body);
                finished = response.end_body;
            } else if let Some(BodyChunk { data, end_body }) = frame.body_chunk {
                let sink = if matches!(status, Some(s) if (200..300).contains(&s)) {
                    &mut collected
                } else {
                    &mut error_body
                };
                if sink.len().saturating_add(data.len()) > MAX_BUFFERED_CHUNK_BYTES {
                    anyhow::bail!(
                        "Muse gateway response body exceeds the {}-byte limit",
                        MAX_BUFFERED_CHUNK_BYTES
                    );
                }
                sink.extend_from_slice(&data);
                finished = end_body;
            }
        }

        match status {
            Some(status) if (200..300).contains(&status) => Ok(collected),
            Some(status) => Err(GatewayError {
                status,
                body: String::from_utf8_lossy(&error_body)
                    .chars()
                    .take(500)
                    .collect(),
            }
            .into()),
            None => anyhow::bail!("Muse gateway returned no response"),
        }
    }

    /// Unary request decoded as JSON.
    pub async fn call_json(
        &mut self,
        verb: &str,
        path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<serde_json::Value> {
        self.call_json_on(SERVICE_DAEMON, verb, path, body, timeout)
            .await
    }

    /// Unary request against an explicit gateway service (`daemon` or
    /// `sentinel`). Approval and permission routes live on sentinel.
    pub async fn call_json_on(
        &mut self,
        service: i32,
        verb: &str,
        path: &str,
        body: Option<&serde_json::Value>,
        timeout: Duration,
    ) -> Result<serde_json::Value> {
        let raw = self.exchange(service, verb, path, body, timeout).await?;
        if raw.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        let value: serde_json::Value =
            serde_json::from_slice(&raw).context("Muse gateway returned a non-JSON response")?;
        // The gateway wraps successful payloads as {"ok": true, "result": {...}}.
        // Unwrap `result` so callers see the documented shape (e.g.
        // `session.start` -> {session_id}), and surface `ok: false` as an error
        // instead of returning a body with no `result`.
        if let serde_json::Value::Object(map) = &value {
            if map.get("ok").and_then(|ok| ok.as_bool()) == Some(false) {
                let detail = map
                    .get("error")
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "unspecified gateway error".to_string());
                anyhow::bail!("Muse gateway rejected the request: {detail}");
            }
            if let Some(result) = map.get("result") {
                return Ok(result.clone());
            }
        }
        Ok(value)
    }

    /// Existing chat history (GET `/chat/history`).
    pub async fn history(
        &mut self,
        session_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<serde_json::Value>> {
        let mut query = vec![format!("limit={limit}")];
        if let Some(session_id) = session_id {
            query.push(format!("session_id={}", urlencoding_encode(session_id)));
        }
        let path = format!("/chat/history?{}", query.join("&"));
        let value = self.call_json("GET", &path, None, DEFAULT_TIMEOUT).await?;
        Ok(value
            .get("chat_events")
            .and_then(|events| events.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// Start a fresh side chat and return its id.
    pub async fn start_session(&mut self, title: Option<&str>) -> Result<String> {
        let body = serde_json::json!({
            "method": "/api/session/start",
            "params": { "origin": "fresh", "lifecycle": "persistent" },
        });
        let value = self
            .call_json("POST", "/session/start", Some(&body), DEFAULT_TIMEOUT)
            .await?;
        let session_id = value
            .get("session_id")
            .or_else(|| value.get("id"))
            .and_then(|id| id.as_str())
            .map(str::to_string)
            .context("Muse did not return a session id")?;
        if let Some(title) = title {
            let rename = serde_json::json!({ "session_id": session_id, "title": title });
            // A failed rename must never hide the id we did get.
            let _ = self
                .call_json("POST", "/session/rename", Some(&rename), DEFAULT_TIMEOUT)
                .await;
        }
        Ok(session_id)
    }

    /// Current highest chat-event sequence for a side chat (0 when empty).
    /// Used as the "only events newer than this are new" baseline when opening
    /// a realtime subscription.
    pub async fn history_baseline(&mut self, session_id: Option<&str>) -> Result<i64> {
        Ok(self
            .history(session_id, 1)
            .await?
            .iter()
            .filter_map(|event| event.get("seq").and_then(|seq| seq.as_i64()))
            .max()
            .unwrap_or(0))
    }

    /// Send a message and wait for the assistant reply text.
    ///
    /// `node_id` identifies this install to the gateway; a random one per
    /// connection is accepted and avoids inventing a stable device identity.
    pub async fn send_and_wait(
        &mut self,
        text: &str,
        session_id: Option<&str>,
        max_wait: Duration,
    ) -> Result<String> {
        let baseline = self.history_baseline(session_id).await?;

        let params = chat_prompt_body(text, session_id, serde_json::json!({}));
        // chat.stream submits the prompt; the reply itself is read from history.
        let response = self
            .exchange(
                SERVICE_DAEMON,
                "POST",
                "/chat/stream",
                Some(&params),
                DEFAULT_TIMEOUT,
            )
            .await
            .context("Muse did not acknowledge the prompt submission")?;
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response)
            && value.get("ok").and_then(serde_json::Value::as_bool) == Some(false)
        {
            anyhow::bail!("Muse rejected the prompt submission");
        }

        self.wait_for_history_reply(session_id, baseline, max_wait)
            .await
    }

    async fn wait_for_history_reply(
        &mut self,
        session_id: Option<&str>,
        baseline: i64,
        max_wait: Duration,
    ) -> Result<String> {
        let deadline = Instant::now() + max_wait;
        let poll = Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let events = match tokio::time::timeout(remaining, self.history(session_id, 20)).await {
                Ok(Ok(events)) => events,
                Ok(Err(error)) => {
                    crate::alphacode_logging::warn(&format!("Muse history poll failed: {error}"));
                    tokio::time::sleep(
                        poll.min(deadline.saturating_duration_since(Instant::now())),
                    )
                    .await;
                    continue;
                }
                Err(_) => break,
            };
            let mut sorted = events;
            sorted.sort_by_key(|event| event.get("seq").and_then(|seq| seq.as_i64()).unwrap_or(0));
            for event in sorted {
                if let Some(text) = assistant_reply_text(&event, baseline) {
                    return Ok(text);
                }
            }
            tokio::time::sleep(poll.min(deadline.saturating_duration_since(Instant::now()))).await;
        }
        anyhow::bail!(
            "Muse did not reply within {}s. The message may still be processing; check the Muse chat before retrying.",
            max_wait.as_secs()
        );
    }

    pub fn close(self) {
        // Dropping the WebSocket closes it; kept explicit for call-site clarity.
    }
}

/// A live chat subscription returned by [`MuseGateway::subscribe_chat`].
pub struct ChatSubscription {
    /// Server-pushed events, in order, until the subscription ends or the
    /// gateway disconnects.
    pub events: tokio::sync::mpsc::Receiver<Result<MuseEvent>>,
    /// The gateway stream id the subscription runs on.
    pub stream_id: i64,
}

impl MuseGateway {
    /// Submit one turn and read its response as it arrives. If the gateway
    /// ends the response body before delivering an answer, read the same turn
    /// from history without submitting the prompt again.
    pub async fn stream_chat(
        self,
        text: &str,
        session_id: &str,
        baseline: i64,
        max_wait: Duration,
    ) -> Result<ChatSubscription> {
        let body = chat_prompt_body(text, Some(session_id), serde_json::json!({}));
        self.open_chat_stream(
            "/chat/stream",
            body,
            64,
            Duration::from_secs(5),
            Some((session_id.to_string(), baseline, max_wait)),
        )
        .await
    }

    /// Subscribe to live chat events using the gateway's subscription route.
    pub async fn subscribe_chat(
        self,
        text: Option<&str>,
        session_id: Option<&str>,
        after_seq: i64,
        capabilities: serde_json::Value,
        buffer: usize,
        idle_timeout: Duration,
    ) -> Result<ChatSubscription> {
        let mut body = if let Some(text) = text {
            chat_prompt_body(text, session_id, capabilities)
        } else {
            let mut body = serde_json::json!({"capabilities": capabilities});
            if let Some(session_id) = session_id {
                body["session_id"] = serde_json::json!(session_id);
            }
            body
        };
        body["after_stream_seq"] = serde_json::json!(after_seq);
        body["after_chat_event_seq"] = serde_json::json!(after_seq);
        self.open_chat_stream("/chat/subscribe", body, buffer, idle_timeout, None)
            .await
    }

    async fn open_chat_stream(
        mut self,
        path: &str,
        body: serde_json::Value,
        buffer: usize,
        idle_timeout: Duration,
        history_fallback: Option<(String, i64, Duration)>,
    ) -> Result<ChatSubscription> {
        let stream_id = self.next_stream;
        self.next_stream += 1;

        let raw = serde_json::to_vec(&body)?;
        let request = ApplicationRequest {
            verb: "POST".to_string(),
            path: path.to_string(),
            headers: vec![
                Header {
                    key: "x-request-id".to_string(),
                    value: uuid::Uuid::new_v4().to_string(),
                },
                Header {
                    key: "content-type".to_string(),
                    value: "application/json".to_string(),
                },
            ],
            body: raw,
            end_body: true,
        };
        self.send_envelope_service(stream_id, SERVICE_DAEMON, request)
            .await?;

        let (tx, rx) = tokio::sync::mpsc::channel(buffer.max(16));
        tokio::spawn(async move {
            let mut splitter = JsonStreamSplitter::default();
            let mut acknowledged = false;
            'read: loop {
                let wait = if history_fallback.is_some() && !acknowledged {
                    DEFAULT_TIMEOUT
                } else {
                    idle_timeout
                };
                let deadline = Instant::now() + wait;
                let next = tokio::select! {
                    _ = tx.closed() => return,
                    next = self.try_read_frame(deadline) => next,
                };
                match next {
                    Ok(Some(frame)) if frame.stream_id == stream_id => {
                        if let Some(reset) = frame.reset {
                            let _ = tx
                                .send(Err(anyhow::anyhow!(
                                    "Muse gateway reset the chat stream: {}",
                                    reset.reason
                                )))
                                .await;
                            return;
                        }
                        if let Some(response) = &frame.response {
                            if !(200..300).contains(&response.status) {
                                let _ = tx
                                    .send(Err(anyhow::anyhow!(
                                        "Muse rejected the chat request (status {}).",
                                        response.status
                                    )))
                                    .await;
                                return;
                            }
                            acknowledged = true;
                        }
                        let response_body = frame.response.map(|r| (r.body, r.end_body));
                        let chunk_body = frame.body_chunk.map(|c| (c.data, c.end_body));
                        for (data, ended) in response_body.into_iter().chain(chunk_body) {
                            for raw in splitter.push(&data) {
                                if let Some(event) = parse_event(&raw) {
                                    if tx.send(Ok(event)).await.is_err() {
                                        return;
                                    }
                                } else if let Ok(value) =
                                    serde_json::from_slice::<serde_json::Value>(&raw)
                                    && value.get("ok").and_then(serde_json::Value::as_bool)
                                        == Some(false)
                                {
                                    let _ = tx
                                        .send(Err(anyhow::anyhow!(
                                            "Muse rejected the chat request."
                                        )))
                                        .await;
                                    return;
                                }
                            }
                            if ended {
                                break 'read;
                            }
                        }
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) if history_fallback.is_none() => continue,
                    Ok(None) if acknowledged => break,
                    Ok(None) => {
                        let _ = tx.send(Err(anyhow::anyhow!(
                            "Muse did not acknowledge the prompt. Check the Muse chat before retrying."
                        ))).await;
                        return;
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        return;
                    }
                }
            }
            if let Some((session_id, baseline, max_wait)) = history_fallback {
                let reply = tokio::select! {
                    _ = tx.closed() => return,
                    reply = self.wait_for_history_reply(Some(&session_id), baseline, max_wait) => reply,
                };
                let _ = tx
                    .send(reply.map(|text| MuseEvent {
                        event_name: "delta.message_done".to_string(),
                        data: serde_json::json!({"status": "completed", "content": text}),
                        seq: 0,
                    }))
                    .await;
            }
        });

        Ok(ChatSubscription {
            events: rx,
            stream_id,
        })
    }

    /// Pending egress approvals (`GET /approvals` on the sentinel service).
    ///
    /// Returns the `pending_approvals` array (falling back to `pending`), each
    /// entry carrying at least `approval_id`, `reason`, `display_name` and
    /// `payload_preview`.
    pub async fn pending_approvals(&mut self) -> Result<Vec<serde_json::Value>> {
        let value = self
            .call_json_on(SERVICE_SENTINEL, "GET", "/approvals", None, DEFAULT_TIMEOUT)
            .await?;
        Ok(value
            .get("pending_approvals")
            .or_else(|| value.get("pending"))
            .and_then(|items| items.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// Decide a pending approval (`POST /approvals/{id}/decide` on sentinel).
    ///
    /// `decision` is one of `allow_once`, `allow_always`, `deny_once`,
    /// `deny_always`. Returns the updated approval object.
    pub async fn decide_approval(
        &mut self,
        approval_id: &str,
        decision: &str,
        reason: Option<&str>,
    ) -> Result<serde_json::Value> {
        let mut body = serde_json::json!({ "decision": decision });
        if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty()) {
            body["reason"] = serde_json::Value::String(reason.to_string());
        }
        let path = format!(
            "/approvals/{}/decide",
            urlencoding_encode(approval_id.trim())
        );
        let value = self
            .call_json_on(
                SERVICE_SENTINEL,
                "POST",
                &path,
                Some(&body),
                DEFAULT_TIMEOUT,
            )
            .await?;
        Ok(value.get("approval").cloned().unwrap_or(value))
    }
}

/// Incremental splitter for a stream of concatenated JSON objects.
///
/// The gateway's subscription delivers events as body chunks that may contain
/// several JSON objects, or a single object split across chunks. This buffers
/// bytes and yields each complete top-level object as it is closed, tracking
/// brace depth so braces inside strings do not miscount.
#[derive(Default)]
struct JsonStreamSplitter {
    buffer: Vec<u8>,
}

impl JsonStreamSplitter {
    /// Upper bound on a single in-flight object; a hostile or broken gateway
    /// must not grow the buffer without limit.
    const MAX_OBJECT_BYTES: usize = 8 * 1024 * 1024;

    fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            let Some(end) = self.first_object_end() else {
                if self.buffer.len() > Self::MAX_OBJECT_BYTES {
                    self.buffer.clear();
                }
                break;
            };
            let object: Vec<u8> = self.buffer.drain(..end).collect();
            // Drop the object's trailing byte(s) that only separated it from
            // the next value (whitespace/newlines).
            let trimmed: Vec<u8> = object
                .into_iter()
                .skip_while(|byte| byte.is_ascii_whitespace())
                .collect();
            if !trimmed.is_empty() {
                out.push(trimmed);
            }
        }
        out
    }

    /// Byte index just past the first complete top-level `{...}` object, if
    /// one is buffered.
    fn first_object_end(&self) -> Option<usize> {
        let mut start = None;
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (index, &byte) in self.buffer.iter().enumerate() {
            if start.is_none() {
                if byte.is_ascii_whitespace() {
                    continue;
                }
                if byte != b'{' {
                    // Not a JSON object; skip a leading byte so we do not
                    // stall forever on stray data.
                    return Some(index + 1);
                }
                start = Some(index);
                depth = 1;
                continue;
            }
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => in_string = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index + 1);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

/// One server-pushed chat event read from a `chat.subscribe` /
/// `chat.stream` subscription.
#[derive(Clone, Debug, PartialEq)]
pub struct MuseEvent {
    /// Wire event name, e.g. `delta.text_append`, `delta.message_done`,
    /// `delta.tool_start`, `approval`.
    pub event_name: String,
    /// The event's JSON object (the same shape the web client consumes).
    pub data: serde_json::Value,
    /// Monotonic server sequence, when present.
    pub seq: i64,
}

impl MuseEvent {
    fn field(&self, name: &str) -> Option<&str> {
        self.data
            .get("payload")
            .and_then(|payload| payload.get(name))
            .and_then(|value| value.as_str())
            .or_else(|| self.data.get(name).and_then(|value| value.as_str()))
    }

    /// Text appended by this event, if it is `delta.text_append`.
    pub fn text_delta(&self) -> Option<&str> {
        (self.event_name == "delta.text_append")
            .then(|| self.field("text"))
            .flatten()
    }

    /// Terminal status of a completed assistant message (`completed`,
    /// `interrupted`, `failed`), if this event is `delta.message_done`.
    pub fn message_done_status(&self) -> Option<(&str, String)> {
        if self.event_name != "delta.message_done" && self.event_name != "message.assistant" {
            return None;
        }
        let status = self.field("status");
        if self.event_name == "message.assistant"
            && (!matches!(status, Some("completed" | "interrupted" | "failed"))
                || self
                    .field("reply_to_message_id")
                    .is_some_and(|id| !id.is_empty()))
        {
            return None;
        }
        let status = status.unwrap_or("completed");
        let text = self
            .field("display_text")
            .filter(|text| !text.trim().is_empty())
            .or_else(|| self.field("content"))
            .unwrap_or("")
            .to_string();
        Some((status, text))
    }

    /// A tool the agent began or finished, as `(name, tool_type, status)`.
    pub fn tool(&self) -> Option<(&str, &str, &str)> {
        let status = match self.event_name.as_str() {
            "delta.tool_start" | "tool_call.started" => "running",
            "delta.tool_done" | "tool_call.completed" => "completed",
            _ => return None,
        };
        let name = self.field("name").unwrap_or("");
        let tool_type = self.field("tool_type").unwrap_or(name);
        Some((name, tool_type, status))
    }
}

/// Parse a raw subscription payload (one JSON object per streamed blob) into
/// a [`MuseEvent`]. Returns `None` for anything that is not a JSON object,
/// so a keepalive or a split frame is skipped rather than misread.
pub fn parse_event(raw: &[u8]) -> Option<MuseEvent> {
    let value: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let object = value.as_object()?;
    let event_name = object
        .get("event_name")
        .or_else(|| object.get("event"))
        .and_then(|v| v.as_str())?
        .to_string();
    let seq = object.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
    Some(MuseEvent {
        event_name,
        data: value,
        seq,
    })
}

fn chat_prompt_body(
    text: &str,
    session_id: Option<&str>,
    capabilities: serde_json::Value,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "items": [{"type": "text", "text": text}],
        "node_id": uuid::Uuid::new_v4().to_string(),
        "capabilities": capabilities,
    });
    if let Some(session_id) = session_id {
        body["session_id"] = serde_json::json!(session_id);
    }
    body
}

/// Extract reply text from a history event iff it is a genuine assistant reply.
///
/// Genuine replies are `message.assistant` events newer than the send baseline
/// with an *empty* `reply_to_message_id`; proactive pushes from the agent
/// (background tasks, drafts) are self-referential there. A reply still being
/// written has no `status` yet and its text is truncated, so it is skipped.
fn assistant_reply_text(event: &serde_json::Value, baseline: i64) -> Option<String> {
    if event.get("event_name").and_then(|n| n.as_str()) != Some("message.assistant") {
        return None;
    }
    if event.get("seq").and_then(|seq| seq.as_i64()).unwrap_or(0) <= baseline {
        return None;
    }
    let payload = event.get("payload").filter(|p| p.is_object());
    let has_reply_to = event
        .get("reply_to_message_id")
        .and_then(|v| v.as_str())
        .is_some_and(|v| !v.is_empty())
        || payload
            .and_then(|p| p.get("reply_to_message_id"))
            .and_then(|v| v.as_str())
            .is_some_and(|v| !v.is_empty());
    if has_reply_to {
        return None;
    }
    let payload = payload?;
    let text = ["display_text", "content"].into_iter().find_map(|field| {
        payload
            .get(field)
            .and_then(serde_json::Value::as_str)
            .filter(|text| !text.trim().is_empty())
    })?;
    // Only a completed message carries the final, untruncated text.
    let completed = payload
        .get("status")
        .and_then(|v| v.as_str())
        .is_some_and(|status| status == "completed");
    completed.then(|| text.to_string())
}

async fn next_binary(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    timeout: Duration,
) -> Result<Vec<u8>> {
    loop {
        let message = tokio::time::timeout(timeout, ws.next())
            .await
            .context("Muse gateway handshake timed out")?
            .context("Muse gateway closed during the handshake")??;
        match message {
            WsMessage::Binary(data) => return Ok(data),
            WsMessage::Ping(payload) => {
                ws.send(WsMessage::Pong(payload)).await.ok();
            }
            WsMessage::Close(_) => anyhow::bail!("Muse gateway closed during the handshake"),
            _ => continue,
        }
    }
}

/// Build the gateway WebSocket URL (W-20 exception, documented).
///
/// SECURITY EXCEPTION: the gateway token travels in the `auth_token` query
/// parameter. That is the upstream muse.ai gateway protocol's design — the
/// `/v1/noise` endpoint takes its credentials this way and offers no header
/// alternative for this client handshake — so it cannot be moved into an
/// `Authorization` header without breaking the connection. This mirrors,
/// in reverse, the local gateway's `refuse_query_token_source` policy
/// (`alphacode_base::gateway::auth`): alphacode's *own* gateway refuses
/// query-string tokens because it controls that protocol; here alphacode
/// is the client of someone else's protocol and must follow it.
///
/// Mitigations: the token is a short-lived, per-connection hatch token
/// minted just before this call (see `connect`), both values are
/// percent-encoded, and the constructed URL must NEVER be logged, put in
/// an error message, or formatted for display — callers pass it straight
/// to `connect_at`. Keep this function the only place the token is
/// formatted into a URL.
fn gateway_noise_url(vm_id: &str, hatch_token: &str) -> String {
    format!(
        "wss://{}/v1/noise?vm_id={}&auth_token={}",
        auth::GATEWAY_HOST,
        urlencoding_encode(vm_id),
        urlencoding_encode(hatch_token),
    )
}

fn random_i64() -> i64 {
    rand::random()
}

/// Split an outbound payload into chunks that each fit in one Noise message.
///
/// An empty payload still yields one (empty) chunk so the peer always sees a
/// frame for the request.
fn split_payload(payload: &[u8]) -> Vec<&[u8]> {
    let mut chunks: Vec<&[u8]> = payload.chunks(SEND_CHUNK_SIZE).collect();
    if chunks.is_empty() {
        chunks.push(&[]);
    }
    chunks
}

/// Minimal RFC 3986 percent-encoding for query/path segments.
fn urlencoding_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(
        name: &str,
        seq: i64,
        reply_to: Option<&str>,
        status: Option<&str>,
        text: &str,
    ) -> serde_json::Value {
        let mut payload = serde_json::json!({ "display_text": text });
        if let Some(status) = status {
            payload["status"] = serde_json::Value::String(status.to_string());
        }
        if let Some(reply_to) = reply_to {
            payload["reply_to_message_id"] = serde_json::Value::String(reply_to.to_string());
        }
        let mut value = serde_json::json!({
            "event_name": name,
            "seq": seq,
            "payload": payload,
        });
        if let Some(reply_to) = reply_to {
            value["reply_to_message_id"] = serde_json::Value::String(reply_to.to_string());
        }
        value
    }

    #[test]
    fn completed_assistant_reply_is_accepted() {
        let ev = event("message.assistant", 10, None, Some("completed"), "hello");
        assert_eq!(assistant_reply_text(&ev, 5).as_deref(), Some("hello"));
    }

    #[test]
    fn reply_at_or_before_baseline_is_rejected() {
        let ev = event("message.assistant", 5, None, Some("completed"), "stale");
        assert_eq!(assistant_reply_text(&ev, 5), None);
    }

    #[test]
    fn self_referential_proactive_push_is_rejected() {
        let ev = event(
            "message.assistant",
            11,
            Some("msg-1"),
            Some("completed"),
            "push",
        );
        assert_eq!(assistant_reply_text(&ev, 5), None);
    }

    #[test]
    fn in_progress_reply_without_status_is_rejected() {
        // A reply still streaming has truncated text and no status yet.
        let ev = event("message.assistant", 12, None, None, "partial");
        assert_eq!(assistant_reply_text(&ev, 5), None);
    }

    #[test]
    fn non_assistant_event_is_rejected() {
        let ev = event("message.user", 12, None, Some("completed"), "hi");
        assert_eq!(assistant_reply_text(&ev, 5), None);
    }

    #[test]
    fn empty_text_is_rejected() {
        let ev = event("message.assistant", 12, None, Some("completed"), "");
        assert_eq!(assistant_reply_text(&ev, 5), None);
    }

    // -- mock gateway -----------------------------------------------------
    //
    // The tests below run the real client against a one-shot mock gateway
    // on an ephemeral localhost port: a real WebSocket accept and a real
    // Noise_XX handshake (responder side), so the failure modes exercised
    // are the ones production hits — a garbage handshake reply, a peer
    // that never answers, and transport frames that are malformed at each
    // layer (ciphertext, frame encoding, chunk header).

    type MockWs = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

    async fn spawn_mock_gateway<F, Fut>(handler: F) -> String
    where
        F: FnOnce(MockWs) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("mock listener binds");
        let addr = listener.local_addr().expect("mock listener addr");
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("mock accept");
            let ws = tokio_tungstenite::accept_async(stream)
                .await
                .expect("mock websocket accept");
            handler(ws).await;
        });
        format!("ws://{addr}/v1/noise?vm_id=test-vm&auth_token=test")
    }

    async fn next_mock_binary(ws: &mut MockWs) -> Vec<u8> {
        loop {
            match ws
                .next()
                .await
                .expect("mock stream open")
                .expect("mock message")
            {
                WsMessage::Binary(data) => return data,
                WsMessage::Ping(payload) => {
                    ws.send(WsMessage::Pong(payload)).await.ok();
                }
                _ => continue,
            }
        }
    }

    /// The responder half of the Noise_XX handshake; returns the transport
    /// state for encrypting server -> client frames. The stateful
    /// transport manages the nonce sequence itself (starting where the
    /// client's receive counter starts), so no nonce is ever written out
    /// by hand in the mock.
    async fn mock_server_handshake(ws: &mut MockWs) -> snow::TransportState {
        let private: [u8; 32] = rand::random();
        let mut handshake = super::super::noise::builder()
            .expect("noise builder")
            .local_private_key(&private)
            .expect("responder key")
            .build_responder()
            .expect("responder builds");
        let mut buf = vec![0u8; MAX_NOISE_MESSAGE];
        let first = next_mock_binary(ws).await;
        handshake
            .read_message(&first, &mut buf)
            .expect("handshake message 1");
        let len = handshake
            .write_message(&[], &mut buf)
            .expect("handshake message 2");
        ws.send(WsMessage::Binary(buf[..len].to_vec()))
            .await
            .expect("send handshake message 2");
        let third = next_mock_binary(ws).await;
        handshake
            .read_message(&third, &mut buf)
            .expect("handshake message 3");
        handshake.into_transport_mode().expect("transport mode")
    }

    fn mock_encrypt(transport: &mut snow::TransportState, plaintext: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; plaintext.len() + 64];
        let len = transport
            .write_message(plaintext, &mut out)
            .expect("mock encrypt");
        out.truncate(len);
        out
    }

    #[tokio::test]
    async fn stream_chat_submits_once_and_recovers_the_completed_reply() {
        let history_path = "/chat/history?limit=1&session_id=side-chat";
        let url = spawn_mock_gateway(move |mut ws| async move {
            let mut transport = mock_server_handshake(&mut ws).await;
            let assistant = |seq, content| {
                serde_json::json!({
                    "event_name": "message.assistant",
                    "seq": seq,
                    "payload": {"status": "completed", "display_text": "", "content": content},
                })
            };
            for (verb, path, response) in [
                ("GET", history_path, serde_json::json!({"chat_events": [assistant(7, "Old reply")]})),
                (
                    "POST",
                    "/chat/stream",
                    serde_json::json!({"event_name": "delta.text_append", "text": "New "}),
                ),
                (
                    "GET",
                    "/chat/history?limit=20&session_id=side-chat",
                    serde_json::json!({"chat_events": [assistant(7, "Old reply"), assistant(8, "New reply")]}),
                ),
            ] {
                let cipher = next_mock_binary(&mut ws).await;
                let mut plain = vec![0; cipher.len()];
                let len = transport.read_message(&cipher, &mut plain).unwrap();
                let wire = NoiseTransportFrame::decode(&plain[..len]).unwrap();
                let envelope = ServiceRequest::decode(wire.payload.as_slice()).unwrap();
                let frame = ServiceFrame::decode(envelope.payload.as_slice()).unwrap();
                let request = frame.request.unwrap();
                assert_eq!(envelope.service, SERVICE_DAEMON);
                assert_eq!(request.verb, verb);
                assert_eq!(request.path, path);
                if verb == "POST" {
                    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                    assert_eq!(body["session_id"], "side-chat");
                    assert_eq!(body["items"][0]["text"], "Hello Muse");
                }
                let response = ServiceFrame {
                    stream_id: frame.stream_id,
                    response: Some(crate::alphacode_muse::proto::ApplicationResponse {
                        status: 200,
                        body: serde_json::to_vec(&response).unwrap(),
                        end_body: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let wire = NoiseTransportFrame {
                    total_chunks: 1,
                    payload: ServiceResponse { payload: response.encode_to_vec() }.encode_to_vec(),
                    ..Default::default()
                };
                ws.send(WsMessage::Binary(mock_encrypt(&mut transport, &wire.encode_to_vec())))
                    .await
                    .unwrap();
            }
        })
        .await;
        let mut gateway = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
            .await
            .unwrap();
        let baseline = gateway.history_baseline(Some("side-chat")).await.unwrap();
        assert_eq!(baseline, 7);
        let mut stream = gateway
            .stream_chat("Hello Muse", "side-chat", baseline, Duration::from_secs(3))
            .await
            .unwrap();
        let delta = stream.events.recv().await.unwrap().unwrap();
        assert_eq!(delta.text_delta(), Some("New "));
        let completed = stream.events.recv().await.unwrap().unwrap();
        assert_eq!(
            completed.message_done_status(),
            Some(("completed", "New reply".to_string()))
        );
        assert!(stream.events.recv().await.is_none());
    }

    /// Connect a real client to a mock that completes the handshake and
    /// then sends one crafted frame; returns the client's read_frame error.
    async fn read_frame_error_after(frame: Vec<u8>) -> String {
        let url = spawn_mock_gateway(move |mut ws| async move {
            let mut transport = mock_server_handshake(&mut ws).await;
            let cipher = mock_encrypt(&mut transport, &frame);
            ws.send(WsMessage::Binary(cipher))
                .await
                .expect("send frame");
            // Keep the socket open until the client has read the frame.
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
        .await;
        let mut gateway = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
            .await
            .expect("client connects to the mock gateway");
        let err = gateway
            .read_frame(Instant::now() + Duration::from_secs(5))
            .await
            .expect_err("the crafted frame must fail");
        format!("{err:#}")
    }

    #[tokio::test]
    async fn handshake_failure_against_a_garbage_reply_is_an_error() {
        let url = spawn_mock_gateway(|mut ws| async move {
            // Not a Noise handshake message at all.
            ws.send(WsMessage::Binary(vec![0xFF; 32]))
                .await
                .expect("send garbage");
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
        .await;
        let err = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
            .await
            .err()
            .expect("a garbage handshake reply must fail the connect");
        assert!(
            format!("{err:#}").contains("Noise handshake"),
            "unexpected error: {err:#}"
        );
    }

    #[tokio::test]
    async fn handshake_timeout_against_a_silent_peer_is_an_error() {
        let url = spawn_mock_gateway(|mut ws| async move {
            // Read the client's first handshake message, then never answer.
            let _ = next_mock_binary(&mut ws).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        })
        .await;
        let err = MuseGateway::connect_at(&url, "test-vm", Duration::from_millis(300))
            .await
            .err()
            .expect("a silent peer must time the handshake out");
        assert!(
            format!("{err:#}").contains("handshake timed out"),
            "unexpected error: {err:#}"
        );
    }

    #[tokio::test]
    async fn malformed_transport_frame_is_an_error() {
        // Valid Noise encryption around bytes that are not a prost frame.
        let error = read_frame_error_after(vec![0xFF, 0xFF, 0xFF]).await;
        assert!(
            error.contains("Malformed Noise transport frame"),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn out_of_range_chunk_header_is_an_error() {
        let frame = NoiseTransportFrame {
            chunk_id: 7,
            chunk_index: 0,
            total_chunks: MAX_TOTAL_CHUNKS + 1,
            payload: vec![1],
        }
        .encode_to_vec();
        let error = read_frame_error_after(frame).await;
        assert!(
            error.contains("out-of-range chunked frame"),
            "unexpected error: {error}"
        );

        let frame = NoiseTransportFrame {
            chunk_id: 7,
            chunk_index: 5,
            total_chunks: 2,
            payload: vec![1],
        }
        .encode_to_vec();
        let error = read_frame_error_after(frame).await;
        assert!(
            error.contains("out-of-range chunked frame"),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn malformed_ciphertext_is_an_error() {
        let url = spawn_mock_gateway(|mut ws| async move {
            let _transport = mock_server_handshake(&mut ws).await;
            // Not a Noise transport message: decryption must fail.
            ws.send(WsMessage::Binary(vec![0xAB; 64]))
                .await
                .expect("send garbage ciphertext");
            tokio::time::sleep(Duration::from_millis(500)).await;
        })
        .await;
        let mut gateway = MuseGateway::connect_at(&url, "test-vm", Duration::from_secs(5))
            .await
            .expect("client connects to the mock gateway");
        let err = gateway
            .read_frame(Instant::now() + Duration::from_secs(5))
            .await
            .expect_err("garbage ciphertext must fail");
        assert!(
            format!("{err:#}").contains("Noise transport decrypt failed"),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn gateway_noise_url_carries_percent_encoded_credentials_in_query() {
        // W-20 regression pin: the upstream protocol requires the token in
        // the query string (see `gateway_noise_url`'s comment). This test
        // proves the URL's *format* — scheme, host, path, parameter names,
        // and percent-encoding of both values — and nothing more: it does
        // not (and cannot, from here) prove the URL is never logged at a
        // call site. That half of the exception is a code-review rule
        // stated on the builder; this builder is the only place the token
        // is formatted into a URL.
        let url = gateway_noise_url("vm 1/x", "tok en/?");
        assert_eq!(
            url,
            format!(
                "wss://{}/v1/noise?vm_id=vm%201%2Fx&auth_token=tok%20en%2F%3F",
                auth::GATEWAY_HOST
            )
        );
        // A token with no reserved characters passes through unchanged.
        let url = gateway_noise_url("vm-1", "abc123");
        assert!(url.ends_with("?vm_id=vm-1&auth_token=abc123"), "{url}");
    }

    #[test]
    fn percent_encoding_matches_query_expectations() {
        assert_eq!(urlencoding_encode("a b/c"), "a%20b%2Fc");
        assert_eq!(urlencoding_encode("safe-._~"), "safe-._~");
    }

    #[test]
    fn subscription_events_are_parsed_and_classified() {
        let text = parse_event(
            br#"{"event_name":"delta.text_append","seq":7,"message_id":"m1","text":"Hel"}"#,
        )
        .expect("text delta parsed");
        assert_eq!(text.event_name, "delta.text_append");
        assert_eq!(text.seq, 7);
        assert_eq!(text.text_delta(), Some("Hel"));
        assert!(text.tool().is_none());

        let tool = parse_event(
            br#"{"event_name":"delta.tool_start","seq":8,"message_id":"m1","name":"bash","tool_type":"shell"}"#,
        )
        .expect("tool event parsed");
        assert_eq!(tool.tool(), Some(("bash", "shell", "running")));

        let done = parse_event(
            br#"{"event_name":"delta.message_done","seq":9,"message_id":"m1","status":"completed","display_text":"Hello"}"#,
        )
        .expect("done event parsed");
        assert_eq!(
            done.message_done_status(),
            Some(("completed", "Hello".to_string()))
        );
        assert_eq!(done.text_delta(), None);
    }

    #[test]
    fn assistant_snapshot_requires_status_and_reads_nested_content() {
        let pending = parse_event(
            br#"{"event_name":"message.assistant","seq":7,"payload":{"display_text":"draft"}}"#,
        )
        .unwrap();
        assert_eq!(pending.message_done_status(), None);

        let proactive = parse_event(
            br#"{"event_name":"message.assistant","seq":8,"payload":{"status":"completed","reply_to_message_id":"self","display_text":"background"}}"#,
        )
        .unwrap();
        assert_eq!(proactive.message_done_status(), None);

        let done = parse_event(
            br#"{"event_name":"message.assistant","seq":9,"payload":{"status":"completed","display_text":"","content":"Final answer"}}"#,
        )
        .unwrap();
        assert_eq!(
            done.message_done_status(),
            Some(("completed", "Final answer".to_string()))
        );
    }

    #[test]
    fn non_object_subscription_blobs_are_skipped() {
        // Keepalives and partial frames must not be misread as events.
        assert!(parse_event(b"\n").is_none());
        assert!(parse_event(b"keepalive").is_none());
        assert!(parse_event(br#"{"seq":5}"#).is_none());
    }

    #[test]
    fn json_stream_splitter_joins_split_and_batched_objects() {
        let mut splitter = JsonStreamSplitter::default();
        // First chunk ends mid-object and also carries a whole object.
        let mut out = splitter.push(b"{\"event_name\":\"a\"}\n{\"event_name\":\"b\",\"text\":\"x");
        assert_eq!(out.len(), 1);
        assert_eq!(
            String::from_utf8(out.pop().unwrap()).unwrap(),
            "{\"event_name\":\"a\"}"
        );
        // Second chunk completes the split object and adds one more.
        let out = splitter.push(b"yz\"}{\"event_name\":\"c\"}");
        let joined: Vec<String> = out
            .iter()
            .map(|raw| String::from_utf8(raw.clone()).unwrap())
            .collect();
        assert_eq!(
            joined,
            vec![
                "{\"event_name\":\"b\",\"text\":\"xyz\"}".to_string(),
                "{\"event_name\":\"c\"}".to_string(),
            ]
        );
    }

    #[test]
    fn json_stream_splitter_ignores_braces_inside_strings() {
        let mut splitter = JsonStreamSplitter::default();
        let out = splitter.push(br#"{"text":"a } b { c","event_name":"d"}"#);
        assert_eq!(out.len(), 1);
        let parsed = parse_event(&out[0]).expect("parsed");
        assert_eq!(parsed.text_delta(), None);
        assert_eq!(parsed.event_name, "d");
    }

    #[test]
    fn oversized_payload_is_split_into_noise_sized_chunks() {
        // Regression: a single protobuf frame larger than one Noise message
        // used to make `snow::write_message` fail with `Error::Input`
        // ("Noise transport encrypt failed: input error"). Every chunk, once
        // wrapped in a NoiseTransportFrame, must still fit one Noise message.
        let payload = vec![0xABu8; SEND_CHUNK_SIZE * 2 + 123];
        let chunks = split_payload(&payload);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), payload.len());

        for (index, chunk) in chunks.iter().enumerate() {
            let frame = NoiseTransportFrame {
                chunk_id: 7,
                chunk_index: index as u32,
                total_chunks: chunks.len() as u32,
                payload: chunk.to_vec(),
            };
            let encoded = frame.encode_to_vec();
            assert!(
                encoded.len() <= MAX_NOISE_PLAINTEXT,
                "chunk {index} encodes to {} bytes, over the {} byte limit",
                encoded.len(),
                MAX_NOISE_PLAINTEXT
            );
        }
    }

    #[test]
    fn small_and_empty_payloads_stay_single_frame() {
        assert_eq!(split_payload(b"tiny").len(), 1);
        let empty = split_payload(b"");
        assert_eq!(empty.len(), 1);
        assert!(empty[0].is_empty());
    }

    #[test]
    fn chunked_payload_reassembles_in_order() {
        // Mirrors `read_frame`'s reassembly: index frames by chunk_index and
        // join in order.
        let payload: Vec<u8> = (0..(SEND_CHUNK_SIZE + 500))
            .map(|i| (i % 251) as u8)
            .collect();
        let chunks = split_payload(&payload);
        assert_eq!(chunks.len(), 2);
        let joined: Vec<u8> = chunks.concat();
        assert_eq!(joined, payload);
    }
}
