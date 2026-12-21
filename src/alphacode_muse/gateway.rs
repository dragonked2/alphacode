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
        ws.send(WsMessage::Binary(buf[..len].to_vec().into()))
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
        ws.send(WsMessage::Binary(buf[..len].to_vec().into()))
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
                .send(WsMessage::Binary(cipher.into()))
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
            WsMessage::Binary(data) => return Ok(data.to_vec()),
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
#[path = "gateway/tests.rs"]
mod tests;
