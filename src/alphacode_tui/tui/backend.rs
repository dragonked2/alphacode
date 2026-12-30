//! Backend abstraction for TUI runtime transports.
//!
//! This module provides a unified interface for message processing across
//! local harnesses and server-backed remote clients.
//!
//! Also provides debug socket events for exposing full TUI state.

use crate::alphacode_tui::message::ToolCall;
use crate::alphacode_tui::protocol::{AuthChanged, FeatureToggle, Request, ServerEvent};
use crate::alphacode_tui::server;
use crate::alphacode_tui::transport::{Stream, WriteHalf};
use crate::alphacode_tui::tui::remote_diff::RemoteDiffTracker;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

/// Debug events broadcast by local harnesses via debug socket.
/// These expose the full internal state for debugging/comparison.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DebugEvent {
    /// Full state snapshot (sent on connect)
    StateSnapshot {
        display_messages: Vec<DebugMessage>,
        streaming_text: String,
        streaming_tool_calls: Vec<ToolCall>,
        input: String,
        cursor_pos: usize,
        is_processing: bool,
        scroll_offset: usize,
        status: String,
        provider_name: String,
        provider_model: String,
        mcp_servers: Vec<String>,
        skills: Vec<String>,
        session_id: Option<String>,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
        queued_messages: Vec<String>,
    },

    /// Text delta appended to streaming_text
    TextDelta { text: String },

    /// Tool started
    ToolStart { id: String, name: String },

    /// Tool input delta
    ToolInput { delta: String },

    /// Tool about to execute
    ToolExec { id: String, name: String },

    /// Tool completed
    ToolDone {
        id: String,
        name: String,
        output: String,
        is_error: bool,
    },

    /// Message added to display_messages
    MessageAdded { message: DebugMessage },

    /// Streaming text cleared (turn complete)
    StreamingCleared,

    /// Processing state changed
    ProcessingChanged { is_processing: bool },

    /// Status changed
    StatusChanged { status: String },

    /// Token usage update
    TokenUsage {
        input_tokens: u64,
        output_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    },

    /// Input changed (user typing)
    InputChanged { input: String, cursor_pos: usize },

    /// Scroll offset changed
    ScrollChanged { offset: usize },

    /// Message queued
    MessageQueued { content: String },

    /// Queued message sent
    QueuedMessageSent { index: usize },

    /// Session ID set
    SessionId { id: String },

    /// Thinking started
    ThinkingStart,

    /// Thinking ended
    ThinkingEnd,

    /// Compaction occurred
    Compaction { trigger: String, pre_tokens: u64 },

    /// Error occurred
    Error { message: String },
}

/// Simplified message for debug serialization
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugMessage {
    pub role: String,
    pub content: String,
    pub tool_calls: Vec<String>,
    pub duration_secs: Option<f32>,
    pub title: Option<String>,
    pub tool_data: Option<ToolCall>,
}

/// Events emitted by backends during message processing
#[derive(Debug, Clone)]
pub enum BackendEvent {
    /// Text content delta from assistant
    TextDelta(String),

    /// Tool execution started
    ToolStart {
        id: String,
        name: String,
    },

    /// Tool input JSON delta
    ToolInput {
        delta: String,
    },

    /// Tool is about to execute (after input complete)
    ToolExec {
        id: String,
        name: String,
    },

    /// Tool execution completed
    ToolDone {
        id: String,
        name: String,
        output: String,
        is_error: bool,
    },

    /// Token usage update
    TokenUsage {
        input_tokens: u64,
        output_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    },

    /// Thinking started (extended thinking mode)
    ThinkingStart,

    /// Thinking ended
    ThinkingEnd,

    /// Thinking completed with duration
    ThinkingDone {
        duration_secs: f32,
    },

    /// Context compaction occurred
    Compaction {
        trigger: String,
        pre_tokens: u64,
    },

    /// Session ID assigned/updated
    SessionId(String),

    /// Message processing complete
    Done,

    /// Error occurred
    Error(String),

    /// Server is reloading (remote only)
    Reloading,

    /// Connection state changed
    Connected,
    Disconnected,
}

#[derive(Debug, Clone)]
pub enum RemoteDisconnectReason {
    PeerClosed,
    Io(String),
    Protocol(String),
}

#[derive(Debug, Clone)]
#[expect(
    clippy::large_enum_variant,
    reason = "remote reads carry full server events directly to keep transport handling simple"
)]
pub enum RemoteRead {
    Event(ServerEvent),
    Disconnected(RemoteDisconnectReason),
}

/// Information about the backend's provider
#[derive(Debug, Clone)]
pub struct BackendInfo {
    pub provider_name: String,
    pub provider_model: String,
    pub mcp_servers: Vec<String>,
    pub skills: Vec<String>,
}

/// Remote connection to alphacode server
pub struct RemoteConnection {
    reader: BufReader<crate::transport::ReadHalf>,
    writer: Arc<Mutex<WriteHalf>>,
    write_failed: Arc<AtomicBool>,
    _dummy_peer: Option<Stream>,
    session_id: Option<String>,
    client_instance_id: Option<String>,
    next_request_id: u64,
    tool_diff: RemoteDiffTracker,
    /// Bytes pulled from the socket that have not yet been split into complete
    /// newline-delimited protocol lines. This buffer is persistent across
    /// `next_event` calls so a future cancelled by a `tokio::select!` peer
    /// branch never loses partially-read bytes.
    read_buffer: Vec<u8>,
    /// First byte in `read_buffer` that has not yet been checked for a newline.
    ///
    /// Large History events can be tens of megabytes and arrive over thousands
    /// of socket reads. Searching from byte zero after every read makes framing
    /// quadratic and eventually backpressures the server writer. Keeping this
    /// cursor makes each received byte participate in at most one newline scan.
    read_buffer_scan_start: usize,
    #[cfg(test)]
    protocol_bytes_scanned: usize,
    has_loaded_history: bool,
    /// Events consumed while proving protocol attachment. They must be replayed
    /// to the main loop in their original arrival order after `connect` returns.
    pending_events: VecDeque<ServerEvent>,
    call_output_tokens_seen: u64,
}

const DETACHED_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// A dropped write_all future may already have sent a JSON prefix. Retire
/// that connection instead of letting the next request complete a torn frame.
struct RequestWriteGuard {
    failed: Arc<AtomicBool>,
    completed: bool,
}

impl Drop for RequestWriteGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.failed.store(true, Ordering::Release);
        }
    }
}

/// Maximum time allowed for Subscribe + session identity + History. A raw
/// transport write is not a successful reconnect; the protocol must attach.
const REMOTE_BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STRAY_REMOTE_PROTOCOL_LINES: usize = 32;
/// Hard cap for one newline-delimited server event. History events can be large
/// because they may contain images, but an authenticated or compromised peer
/// must not be able to grow the client process without bound.
const MAX_REMOTE_PROTOCOL_FRAME_BYTES: usize = 256 * 1024 * 1024;
/// Capacity above which the persistent `read_buffer` is considered oversized
/// once its backlog drains. A single multi-megabyte protocol line (e.g. a
/// `History` event with embedded images) would otherwise pin that capacity
/// for the lifetime of the connection.
const READ_BUFFER_SHRINK_THRESHOLD: usize = 256 * 1024;
/// Capacity retained after shrinking an oversized `read_buffer`. Comfortably
/// above typical streaming line sizes so steady-state traffic never causes
/// grow/shrink thrash.
const READ_BUFFER_RETAIN_CAPACITY: usize = 64 * 1024;

fn remote_protocol_frame_exceeds_limit(buffered: usize, incoming: usize) -> bool {
    buffered
        .checked_add(incoming)
        .is_none_or(|total| total > MAX_REMOTE_PROTOCOL_FRAME_BYTES)
}

pub(crate) trait RemoteEventState {
    fn handle_tool_start(&mut self, id: &str, name: &str);
    fn handle_tool_input(&mut self, delta: &str);
    fn get_current_tool_input(&self) -> serde_json::Value;
    fn handle_tool_exec(&mut self, id: &str, name: &str);
    fn handle_tool_done(&mut self, id: &str, name: &str, output: &str) -> String;
    fn clear_pending(&mut self);
    fn call_output_tokens_seen(&mut self) -> &mut u64;
    fn reset_call_output_tokens_seen(&mut self);
    fn set_session_id(&mut self, id: String);
    fn has_loaded_history(&self) -> bool;
    fn mark_history_loaded(&mut self);
}

#[derive(Default)]
pub(crate) struct ReplayRemoteState {
    tool_diff: RemoteDiffTracker,
    call_output_tokens_seen: u64,
}

impl RemoteConnection {
    /// Connect to the server
    pub async fn connect() -> Result<Self> {
        Self::connect_with_session(None, None, false, false, None).await
    }

    /// Connect to the server and optionally resume a specific session.
    ///
    /// When `client_has_local_history` is true, the client already restored the
    /// transcript locally. The server still returns authoritative bootstrap
    /// metadata/history so reconnect validation cannot report success before the
    /// session is actually attached; the TUI may reuse the local rendering when
    /// the payload matches.
    pub async fn connect_with_session(
        resume_session: Option<&str>,
        client_instance_id: Option<&str>,
        client_has_local_history: bool,
        allow_session_takeover: bool,
        remote_working_dir: Option<&str>,
    ) -> Result<Self> {
        let connect_start = Instant::now();
        let socket_connect_start = Instant::now();
        let stream = Stream::connect(server::socket_path()).await?;
        let socket_connect_ms = socket_connect_start.elapsed().as_millis();
        let (reader, writer) = stream.into_split();

        let mut conn = Self {
            reader: BufReader::new(reader),
            writer: Arc::new(Mutex::new(writer)),
            write_failed: Arc::new(AtomicBool::new(false)),
            _dummy_peer: None,
            session_id: None,
            client_instance_id: client_instance_id.map(str::to_string),
            next_request_id: 1,
            tool_diff: RemoteDiffTracker::default(),
            read_buffer: Vec::new(),
            read_buffer_scan_start: 0,
            #[cfg(test)]
            protocol_bytes_scanned: 0,
            has_loaded_history: false,
            pending_events: VecDeque::new(),
            call_output_tokens_seen: 0,
        };

        // Subscribe to events
        let subscribe_start = Instant::now();
        let (working_dir, selfdev) = super::subscribe_metadata(remote_working_dir);
        let resume_target = resume_session.map(|session_id| session_id.to_string());
        let subscribe_id = conn.next_request_id;
        conn.send_request(Request::Subscribe {
            id: subscribe_id,
            working_dir,
            selfdev,
            target_session_id: resume_target.clone(),
            client_instance_id: conn.client_instance_id.clone(),
            client_has_local_history,
            allow_session_takeover,
            swarm_enabled: None,
            terminal_env: crate::terminal_launch::snapshot_client_terminal_env(),
        })
        .await?;
        let subscribe_ms = subscribe_start.elapsed().as_millis();
        conn.next_request_id += 1;

        // If resuming a session, the target-aware Subscribe attaches directly to
        // that session and returns History, so avoid a second bootstrap request.
        let bootstrap_request_start = Instant::now();
        let mut bootstrap_request = "get_history";
        let history_request_id = if resume_target.is_none() {
            let id = conn.next_request_id;
            conn.send_request(Request::GetHistory { id }).await?;
            conn.next_request_id += 1;
            Some(id)
        } else {
            bootstrap_request = "subscribe_resume";
            None
        };
        // Avoid a reconnect/reload thundering herd: every headed client used to
        // request the full expanded model catalog immediately after attach. On
        // large OpenRouter catalogs this is ~800KB per client and can make many
        // TUI processes parse/render at once, which showed up as multi-second
        // draw stalls during scrolling. The TUI hydrates the persisted remote
        // catalog cache for normal `/model` use; explicit refresh paths still
        // request fresh catalog data when needed.
        if std::env::var_os("ALPHACODE_REMOTE_BOOTSTRAP_MODEL_CATALOG").is_some() {
            conn.send_request(Request::GetModelCatalog {
                id: conn.next_request_id,
            })
            .await?;
            conn.next_request_id += 1;
        }

        conn.await_protocol_bootstrap(subscribe_id, history_request_id, resume_target.as_deref())
            .await?;

        let bootstrap_request_ms = bootstrap_request_start.elapsed().as_millis();

        crate::logging::info(&format!(
            "[TIMING] remote connect: socket={}ms, subscribe={}ms, bootstrap_request={}ms, total={}ms, resumed={}, request={}",
            socket_connect_ms,
            subscribe_ms,
            bootstrap_request_ms,
            connect_start.elapsed().as_millis(),
            resume_session.is_some(),
            bootstrap_request,
        ));

        Ok(conn)
    }

    /// Wait until the new transport is actually attached to a server session.
    /// Socket connect + request write alone is insufficient: the peer can close
    /// immediately after rejecting Subscribe, and the old reconnect loop would
    /// briefly report success and reset its backoff.
    async fn await_protocol_bootstrap(
        &mut self,
        subscribe_id: u64,
        history_request_id: Option<u64>,
        expected_session_id: Option<&str>,
    ) -> Result<()> {
        self.await_protocol_bootstrap_with_timeout(
            subscribe_id,
            history_request_id,
            expected_session_id,
            REMOTE_BOOTSTRAP_TIMEOUT,
        )
        .await
    }

    async fn await_protocol_bootstrap_with_timeout(
        &mut self,
        subscribe_id: u64,
        history_request_id: Option<u64>,
        expected_session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<()> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .unwrap_or_else(Instant::now);
        let mut got_session_id = false;
        let mut got_subscribe_done = false;
        let mut got_history = history_request_id.is_none();
        let mut bootstrap_events = VecDeque::new();

        while !(got_session_id && got_subscribe_done && got_history) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                anyhow::bail!(
                    "server bootstrap timed out after {:?} (session={}, subscribe_done={}, history={})",
                    timeout,
                    got_session_id,
                    got_subscribe_done,
                    got_history
                );
            }
            let event = tokio::time::timeout(remaining, self.next_event())
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "server bootstrap timed out after {:?} (session={}, subscribe_done={}, history={})",
                        timeout,
                        got_session_id,
                        got_subscribe_done,
                        got_history
                    )
                })?;
            let event = match event {
                RemoteRead::Event(event) => event,
                RemoteRead::Disconnected(reason) => {
                    anyhow::bail!("server disconnected during protocol bootstrap: {reason:?}")
                }
            };

            if let ServerEvent::Error { id, message, .. } = &event
                && (*id == subscribe_id || history_request_id == Some(*id) || *id == 0)
            {
                anyhow::bail!("server rejected protocol bootstrap: {message}");
            }
            if let ServerEvent::SessionId { session_id } = &event {
                if session_id.is_empty() {
                    anyhow::bail!("server returned an empty session id during bootstrap");
                }
                if expected_session_id.is_some_and(|expected| expected != session_id) {
                    anyhow::bail!(
                        "server attached to unexpected session '{}' (requested '{}')",
                        session_id,
                        expected_session_id.unwrap_or_default()
                    );
                }
                self.session_id = Some(session_id.clone());
                got_session_id = true;
            }
            if let ServerEvent::History { session_id, .. } = &event
                && expected_session_id.is_some_and(|expected| expected != session_id)
            {
                anyhow::bail!(
                    "server returned history for unexpected session '{}' (requested '{}')",
                    session_id,
                    expected_session_id.unwrap_or_default()
                );
            }
            if matches!(&event, ServerEvent::History { .. }) {
                self.has_loaded_history = true;
                got_history = true;
            }
            if matches!(&event, ServerEvent::Done { id } if *id == subscribe_id) {
                got_subscribe_done = true;
            }

            // The main loop has not started yet. Keep bootstrap events in a
            // local queue until the attach is complete; putting them into
            // `self.pending_events` immediately would make the next
            // `next_event()` call replay the first event instead of reading
            // the next wire frame.
            bootstrap_events.push_back(event);
        }

        self.pending_events.extend(bootstrap_events);
        crate::logging::info(&format!(
            "Remote protocol bootstrap attached session={:?} subscribe_id={} history_id={:?} pending_events={}",
            self.session_id,
            subscribe_id,
            history_request_id,
            self.pending_events.len()
        ));
        Ok(())
    }

    fn interrupt_request_log_fields(
        &self,
        request: &Request,
        trigger: Option<&str>,
    ) -> Option<String> {
        let trigger = trigger.unwrap_or("unspecified");
        let base = |kind: &str, id: u64| {
            format!(
                "kind={} id={} trigger={} session={:?} client_instance={:?}",
                kind, id, trigger, self.session_id, self.client_instance_id
            )
        };

        match request {
            Request::Cancel { id } => Some(base("cancel", *id)),
            Request::SoftInterrupt {
                id,
                content,
                urgent,
                ..
            } => Some(format!(
                "{} urgent={} content_bytes={} content_chars={}",
                base("soft_interrupt", *id),
                urgent,
                content.len(),
                content.chars().count()
            )),
            Request::CancelSoftInterrupts { id } => Some(base("cancel_soft_interrupts", *id)),
            Request::BackgroundTool { id } => Some(base("background_tool", *id)),
            _ => None,
        }
    }

    async fn send_request_with_interrupt_trigger(
        &self,
        request: Request,
        interrupt_trigger: Option<&str>,
    ) -> Result<()> {
        if self.write_failed.load(Ordering::Acquire) {
            anyhow::bail!(
                "connection write failed previously; reconnect before sending another request"
            );
        }
        let mut json = serde_json::to_vec(&request)?;
        json.push(b'\n');
        if json.len() > crate::protocol::MAX_REQUEST_FRAME_BYTES {
            anyhow::bail!(
                "request is {} bytes; the server limit is {} bytes; reduce the prompt or attachments",
                json.len(),
                crate::protocol::MAX_REQUEST_FRAME_BYTES
            );
        }
        let interrupt_log = self.interrupt_request_log_fields(&request, interrupt_trigger);
        if let Some(fields) = &interrupt_log {
            crate::logging::info(&format!(
                "REMOTE_INTERRUPT_SEND_START {} json_bytes={}",
                fields,
                json.len()
            ));
        }

        let total_start = Instant::now();
        let mut writer_wait_ms = 0;
        let mut write_started = None;
        let write_future = async {
            let writer_wait_start = Instant::now();
            let mut w = self.writer.lock().await;
            writer_wait_ms = writer_wait_start.elapsed().as_millis();
            if self.write_failed.load(Ordering::Acquire) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "connection is no longer writable",
                ));
            }
            let mut guard = RequestWriteGuard {
                failed: Arc::clone(&self.write_failed),
                completed: false,
            };
            write_started = Some(Instant::now());
            w.write_all(&json).await?;
            w.flush().await?;
            guard.completed = true;
            Ok(())
        };
        let result = match tokio::time::timeout(REQUEST_WRITE_TIMEOUT, write_future).await {
            Ok(result) => result,
            Err(_) => {
                self.write_failed.store(true, Ordering::Release);
                Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "request write timed out; delivery is uncertain, reconnect required",
                ))
            }
        };
        let write_ms = write_started
            .map(|started| started.elapsed().as_millis())
            .unwrap_or(0);
        if write_started.is_none() {
            writer_wait_ms = total_start.elapsed().as_millis();
        }
        if let Some(fields) = &interrupt_log {
            match &result {
                Ok(()) => crate::logging::info(&format!(
                    "REMOTE_INTERRUPT_SEND_OK {} writer_wait_ms={} write_ms={} total_ms={}",
                    fields,
                    writer_wait_ms,
                    write_ms,
                    total_start.elapsed().as_millis()
                )),
                Err(error) => crate::logging::warn(&format!(
                    "REMOTE_INTERRUPT_SEND_ERR {} writer_wait_ms={} write_ms={} total_ms={} error={}",
                    fields,
                    writer_wait_ms,
                    write_ms,
                    total_start.elapsed().as_millis(),
                    error
                )),
            }
        }
        if total_start.elapsed() >= Duration::from_millis(250) {
            crate::logging::info(&format!(
                "REMOTE_WRITE_SLOW request_id={} bytes={} writer_wait_ms={} write_ms={} total_ms={}",
                request.id(),
                json.len(),
                writer_wait_ms,
                write_ms,
                total_start.elapsed().as_millis()
            ));
        }
        result?;
        Ok(())
    }

    async fn send_request(&self, request: Request) -> Result<()> {
        self.send_request_with_interrupt_trigger(request, None)
            .await
    }

    fn send_request_detached(&self, request: Request, label: &'static str) {
        let writer = Arc::clone(&self.writer);
        let write_failed = Arc::clone(&self.write_failed);
        tokio::spawn(async move {
            let mut json = match serde_json::to_vec(&request) {
                Ok(json) => json,
                Err(error) => {
                    crate::logging::warn(&format!(
                        "Failed to serialize detached remote request {}: {}",
                        label, error
                    ));
                    return;
                }
            };
            json.push(b'\n');

            if write_failed.load(Ordering::Acquire)
                || json.len() > crate::protocol::MAX_REQUEST_FRAME_BYTES
            {
                crate::logging::warn(&format!(
                    "Detached remote request {label} skipped: unavailable connection or oversized frame"
                ));
                return;
            }
            let write_future = async {
                let mut w = writer.lock().await;
                if write_failed.load(Ordering::Acquire) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "connection is no longer writable",
                    ));
                }
                let mut guard = RequestWriteGuard {
                    failed: Arc::clone(&write_failed),
                    completed: false,
                };
                w.write_all(&json).await?;
                w.flush().await?;
                guard.completed = true;
                Ok(())
            };

            match tokio::time::timeout(DETACHED_REQUEST_TIMEOUT, write_future).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    crate::logging::warn(&format!(
                        "Detached remote request {} failed: {}",
                        label, error
                    ));
                }
                Err(_) => {
                    crate::logging::warn(&format!(
                        "Detached remote request {} timed out after {:?}",
                        label, DETACHED_REQUEST_TIMEOUT
                    ));
                }
            }
        });
    }

    /// Send a message to the server
    /// Send a message to the server and return the request ID
    pub async fn send_message(&mut self, content: String) -> Result<u64> {
        self.send_message_with_images_and_reminder(content, vec![], None)
            .await
    }

    /// Clear the server-side conversation and replace it with a fresh session.
    pub async fn clear(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::Clear { id }).await?;
        Ok(id)
    }

    /// Send a message with images to the server and return the request ID
    pub async fn send_message_with_images(
        &mut self,
        content: String,
        images: Vec<(String, String)>,
    ) -> Result<u64> {
        self.send_message_with_images_and_reminder(content, images, None)
            .await
    }

    pub async fn send_message_with_images_and_reminder(
        &mut self,
        content: String,
        images: Vec<(String, String)>,
        system_reminder: Option<String>,
    ) -> Result<u64> {
        // Output token usage snapshots are cumulative within a single API call.
        // Reset per-call watermark before sending the next user request.
        self.reset_call_output_tokens_seen();

        let id = self.next_request_id;
        let request = Request::Message {
            id,
            content,
            images,
            system_reminder,
        };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Request server reload
    pub async fn reload(&mut self) -> Result<()> {
        let request = Request::Reload {
            id: self.next_request_id,
            force: true,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Ask the server to continue every live session that was interrupted and
    /// would auto-resume on a reload. Returns the request id so the client can
    /// correlate the `ResumeAllResult` event.
    pub async fn resume_all_sessions(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::ResumeAllSessions { id }).await?;
        Ok(id)
    }

    /// Re-request the session history payload from the server.
    ///
    /// Used by the client-side history-recovery watchdog: if the bootstrap
    /// `History` event never arrives after a (re)connect (e.g. it was dropped
    /// during a reload handoff, or the server was momentarily busy), the client
    /// would otherwise be stuck forever on "loading session…" with every prompt
    /// gated behind `has_loaded_history()`. Sending a fresh `GetHistory` lets the
    /// server resend the payload so the session can recover without a `/restart`.
    pub async fn request_history(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::GetHistory { id }).await?;
        Ok(id)
    }

    /// Retrieve full retained conversation text for an explicit /copy request.
    pub async fn request_session_transcript(&mut self, session_id: &str) -> Result<u64> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::GetSessionTranscript {
            id,
            session_id: session_id.to_string(),
        })
        .await?;
        Ok(id)
    }

    /// Ask the server for the fully route-expanded model catalog.
    ///
    /// The bootstrap `History` payload deliberately ships model *names* only
    /// (route expansion is expensive), and live bus catalog pushes are
    /// downgraded to names-only above a size cap. Without this request a client
    /// whose persisted catalog cache is missing or stale has nothing but
    /// placeholder "remote-catalog" rows in `/model`.
    pub async fn request_model_catalog(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::GetModelCatalog { id }).await?;
        Ok(id)
    }

    /// Resume a specific session by ID
    pub async fn resume_session(&mut self, session_id: &str) -> Result<()> {
        let request = Request::ResumeSession {
            id: self.next_request_id,
            session_id: session_id.to_string(),
            client_instance_id: self.client_instance_id.clone(),
            client_has_local_history: false,
            allow_session_takeover: false,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Request a wider compacted-history window for the active session.
    pub async fn get_compacted_history(&mut self, visible_messages: usize) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::GetCompactedHistory {
            id,
            visible_messages,
        };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Ask the server to truncate the active session to a 1-based message index.
    pub async fn rewind(&mut self, message_index: usize) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::Rewind { id, message_index };
        self.next_request_id += 1;

        // The server responds by sending a fresh History payload for the same
        // session. Allow that payload to replace the current display state even
        // though this connection has already completed its initial bootstrap.
        self.has_loaded_history = false;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Ask the server to undo the most recent rewind for the active session.
    pub async fn rewind_undo(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        self.next_request_id += 1;

        // The server responds by sending a fresh History payload for the same
        // session. Allow that payload to replace the current display state.
        self.has_loaded_history = false;
        self.send_request(Request::RewindUndo { id }).await?;
        Ok(id)
    }

    /// Cycle the active model on the server
    pub async fn cycle_model(&mut self, direction: i8) -> Result<()> {
        let request = Request::CycleModel {
            id: self.next_request_id,
            direction,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Trigger a background refresh of available models on the server.
    pub async fn refresh_models(&mut self) -> Result<()> {
        let request = Request::RefreshModels {
            id: self.next_request_id,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Set the active model on the server
    pub async fn set_model(&mut self, model: &str) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::SetModel {
            id,
            model: model.to_string(),
        };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    pub async fn set_route_selection(
        &mut self,
        selection: crate::provider::RouteSelection,
    ) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::SetRoute { id, selection };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Set or clear the session-scoped subagent model on the server.
    pub async fn set_subagent_model(&mut self, model: Option<String>) -> Result<()> {
        let request = Request::SetSubagentModel {
            id: self.next_request_id,
            model,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Launch a subagent immediately on the active remote session.
    pub async fn run_subagent(
        &mut self,
        prompt: String,
        subagent_type: String,
        model: Option<String>,
        session_id: Option<String>,
    ) -> Result<()> {
        let request = Request::RunSubagent {
            id: self.next_request_id,
            prompt,
            subagent_type,
            model,
            session_id,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Set Copilot premium request conservation mode on the server
    pub async fn set_premium_mode(&mut self, mode: u8) -> Result<()> {
        let request = Request::SetPremiumMode {
            id: self.next_request_id,
            mode,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Set reasoning effort on the server (for OpenAI models)
    pub async fn set_reasoning_effort(&mut self, effort: &str) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::SetReasoningEffort {
            id: self.next_request_id,
            effort: effort.to_string(),
            target_session_id: None,
        };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Set service tier on the server (for OpenAI models)
    pub async fn set_service_tier(&mut self, service_tier: &str) -> Result<()> {
        let request = Request::SetServiceTier {
            id: self.next_request_id,
            service_tier: service_tier.to_string(),
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Set connection transport on the server (for OpenAI models)
    pub async fn set_transport(&mut self, transport: &str) -> Result<()> {
        let request = Request::SetTransport {
            id: self.next_request_id,
            transport: transport.to_string(),
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Toggle a runtime feature on the server for this session
    pub async fn set_feature(&mut self, feature: FeatureToggle, enabled: bool) -> Result<()> {
        let request = Request::SetFeature {
            id: self.next_request_id,
            feature,
            enabled,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Set compaction mode on the server for this session.
    pub async fn set_compaction_mode(&mut self, mode: crate::config::CompactionMode) -> Result<()> {
        let request = Request::SetCompactionMode {
            id: self.next_request_id,
            mode,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Install the session dispatch policy on the server (`/mode`
    /// sticky mode, or a custom agent's one-shot restriction). The
    /// daemon runs tool dispatch, so this request — not the client's
    /// environment — is what makes the policy enforceable there.
    pub async fn set_dispatch_policy(
        &mut self,
        mode: Option<String>,
        allowed_tools: Option<Vec<String>>,
        one_shot: bool,
        clear: bool,
    ) -> Result<()> {
        let request = Request::SetDispatchPolicy {
            id: self.next_request_id,
            mode,
            allowed_tools,
            one_shot,
            clear,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Set or clear the custom session display title on the server.
    pub async fn rename_session(&mut self, title: Option<String>) -> Result<()> {
        let request = Request::RenameSession {
            id: self.next_request_id,
            title,
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Inject externally transcribed text into the active remote TUI session.
    pub async fn send_transcript(
        &mut self,
        text: String,
        mode: crate::protocol::TranscriptMode,
    ) -> Result<()> {
        let request = Request::Transcript {
            id: self.next_request_id,
            text,
            mode,
            session_id: self.session_id.clone(),
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Execute a `!cmd` shell command in the active remote session.
    pub async fn send_input_shell(&mut self, command: String) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::InputShell { id, command };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Send stdin input back to a running command
    pub async fn send_stdin_response(&mut self, request_id: &str, input: &str) -> Result<()> {
        let request = Request::StdinResponse {
            id: self.next_request_id,
            request_id: request_id.to_string(),
            input: input.to_string(),
        };
        self.next_request_id += 1;
        self.send_request(request).await
    }

    /// Cancel the current generation on the server
    pub async fn cancel(&mut self) -> Result<()> {
        self.cancel_with_reason("remote.cancel").await
    }

    /// Cancel the current generation on the server, tagging logs with the UI trigger.
    pub async fn cancel_with_reason(&mut self, reason: &'static str) -> Result<()> {
        let request = Request::Cancel {
            id: self.next_request_id,
        };
        self.next_request_id += 1;
        self.send_request_with_interrupt_trigger(request, Some(reason))
            .await
    }

    /// Move the currently executing tool to background
    pub async fn background_tool(&mut self) -> Result<()> {
        let request = Request::BackgroundTool {
            id: self.next_request_id,
        };
        self.next_request_id += 1;
        self.send_request_with_interrupt_trigger(request, Some("background_tool"))
            .await
    }

    /// Queue a soft interrupt message to be injected at the next safe point
    /// This doesn't cancel anything - the message is naturally incorporated
    pub async fn soft_interrupt(
        &mut self,
        content: String,
        images: Vec<(String, String)>,
        urgent: bool,
    ) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::SoftInterrupt {
            id,
            content,
            images,
            urgent,
        };
        self.next_request_id += 1;
        self.send_request_with_interrupt_trigger(request, Some("soft_interrupt"))
            .await?;
        Ok(id)
    }

    pub async fn cancel_soft_interrupts(&mut self) -> Result<()> {
        let request = Request::CancelSoftInterrupts {
            id: self.next_request_id,
        };
        self.next_request_id += 1;
        self.send_request_with_interrupt_trigger(request, Some("cancel_soft_interrupts"))
            .await
    }

    /// Split the current session - ask server to clone conversation into a new session
    pub async fn split(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::Split { id };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Transfer the current session into a compacted handoff session
    pub async fn transfer(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::Transfer { id };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Trigger manual context compaction on the server
    pub async fn compact(&mut self) -> Result<u64> {
        let id = self.next_request_id;
        let request = Request::Compact { id };
        self.next_request_id += 1;
        self.send_request(request).await?;
        Ok(id)
    }

    /// Trigger immediate memory extraction on the server for the active session.
    pub async fn trigger_memory_extraction(&mut self) -> Result<()> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::TriggerMemoryExtraction { id })
            .await
    }

    /// Notify the server that auth credentials changed (e.g., after login)
    pub async fn notify_auth_changed(&mut self) -> Result<()> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::NotifyAuthChanged {
            id,
            provider: None,
            auth: None,
            prefer_strongest: false,
        })
        .await
    }

    /// Notify the server about a typed auth lifecycle change and report
    /// transport failure to the caller.
    pub async fn notify_auth_changed_event(
        &mut self,
        provider: Option<&str>,
        auth: Option<AuthChanged>,
        prefer_strongest: bool,
    ) -> Result<()> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::NotifyAuthChanged {
            id,
            provider: provider.map(str::to_string),
            auth,
            prefer_strongest,
        })
        .await
    }

    /// Notify the server about auth changes without blocking the caller.
    pub fn notify_auth_changed_detached(&mut self) {
        self.notify_auth_changed_for_provider_detached(None);
    }

    /// Notify the server about a provider-specific auth change without blocking the caller.
    pub fn notify_auth_changed_for_provider_detached(&mut self, provider: Option<&str>) {
        self.notify_auth_changed_detached_event(provider, None, false);
    }

    /// Notify the server about a typed auth lifecycle change without blocking the caller.
    pub fn notify_auth_changed_detached_event(
        &mut self,
        provider: Option<&str>,
        auth: Option<AuthChanged>,
        prefer_strongest: bool,
    ) {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request_detached(
            Request::NotifyAuthChanged {
                id,
                provider: provider.map(str::to_string),
                auth,
                prefer_strongest,
            },
            "notify_auth_changed",
        );
    }

    /// Ask server to switch active Anthropic account for this process/session.
    pub async fn switch_anthropic_account(&mut self, label: &str) -> Result<()> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::SwitchAnthropicAccount {
            id,
            label: label.to_string(),
        })
        .await
    }

    /// Ask server to switch active OpenAI account for this process/session.
    pub async fn switch_openai_account(&mut self, label: &str) -> Result<()> {
        let id = self.next_request_id;
        self.next_request_id += 1;
        self.send_request(Request::SwitchOpenAiAccount {
            id,
            label: label.to_string(),
        })
        .await
    }

    /// Send a response for a client debug request
    pub async fn send_client_debug_response(&mut self, id: u64, output: String) -> Result<()> {
        self.send_request(Request::ClientDebugResponse { id, output })
            .await
    }

    /// A failed/cancelled write may have delivered a request prefix. Callers
    /// must synchronize history before deciding whether to submit it again.
    pub fn request_delivery_uncertain(&self) -> bool {
        self.write_failed.load(Ordering::Acquire)
    }

    /// Read the next event from the server.
    ///
    /// This is **cancellation safe** and may be used directly as a branch in a
    /// `tokio::select!`. Every byte pulled from the socket is moved into the
    /// persistent [`Self::read_buffer`] immediately, and the only `.await`
    /// point is [`AsyncBufReadExt::fill_buf`], which tokio guarantees reads
    /// nothing when its future is dropped. A previous implementation used
    /// `BufReader::read_line`, which tokio documents as **not** cancellation
    /// safe: when a large payload (e.g. a multi-megabyte `History` event for a
    /// session with images) was mid-read and a sibling `select!` branch (a
    /// redraw tick, terminal event, or bus event) completed first, the
    /// `read_line` future was dropped and the bytes it had already consumed
    /// from the socket were lost. That desynced the newline-framed protocol
    /// stream: the next read began mid-payload, surfaced as "stray non-JSON
    /// protocol line" warnings, the real `History` was discarded, and the
    /// session stayed stuck on "loading session…" until a manual `/restart`.
    pub async fn next_event(&mut self) -> RemoteRead {
        if self.write_failed.load(Ordering::Acquire) {
            return RemoteRead::Disconnected(RemoteDisconnectReason::Io("connection retired after a failed or interrupted request write; delivery may be uncertain".to_string()));
        }
        if let Some(event) = self.pending_events.pop_front() {
            return RemoteRead::Event(event);
        }
        let mut stray_lines = 0usize;
        loop {
            // Serve any complete line already buffered before touching the
            // socket. This drains backlog left by a previous (possibly
            // cancelled) call before issuing a new read.
            if let Some(line) = self.take_buffered_line() {
                if let Some(event) = Self::classify_protocol_line(
                    &line,
                    &mut stray_lines,
                    self.session_id.as_deref(),
                    self.client_instance_id.as_deref(),
                ) {
                    return event;
                }
                continue;
            }

            // No complete line yet: pull more bytes. `fill_buf` is cancel safe,
            // so if a `select!` peer wins the race here nothing is read or lost.
            let chunk = match self.reader.fill_buf().await {
                Ok(buf) => buf,
                Err(error) => {
                    crate::logging::warn(&format!(
                        "RemoteConnection::next_event: io error={} (session_id={:?}, client_instance_id={:?})",
                        error, self.session_id, self.client_instance_id
                    ));
                    return RemoteRead::Disconnected(RemoteDisconnectReason::Io(error.to_string()));
                }
            };
            if chunk.is_empty() {
                // EOF. Surface any trailing partial line for diagnostics, then
                // report a clean peer-closed disconnect.
                if self.read_buffer.is_empty() {
                    crate::logging::warn(&format!(
                        "RemoteConnection::next_event: peer closed (session_id={:?}, client_instance_id={:?})",
                        self.session_id, self.client_instance_id
                    ));
                } else {
                    let preview: String = String::from_utf8_lossy(
                        &self.read_buffer[..self.read_buffer.len().min(1024)],
                    )
                    .chars()
                    .take(240)
                    .collect();
                    crate::logging::warn(&format!(
                        "RemoteConnection::next_event: peer closed mid-line, discarding {} buffered bytes preview={:?} (session_id={:?}, client_instance_id={:?})",
                        self.read_buffer.len(),
                        preview,
                        self.session_id,
                        self.client_instance_id
                    ));
                    self.read_buffer.clear();
                    self.read_buffer_scan_start = 0;
                }
                return RemoteRead::Disconnected(RemoteDisconnectReason::PeerClosed);
            }
            let newline = memchr::memchr(b'\n', chunk);
            let len = newline.map_or(chunk.len(), |index| index + 1);
            if remote_protocol_frame_exceeds_limit(self.read_buffer.len(), len) {
                self.reader.consume(len);
                self.read_buffer.clear();
                self.read_buffer_scan_start = 0;
                return RemoteRead::Disconnected(RemoteDisconnectReason::Protocol(format!(
                    "remote protocol frame exceeded {} bytes",
                    MAX_REMOTE_PROTOCOL_FRAME_BYTES
                )));
            }
            // Most streaming events are already complete in the socket buffer.
            // Parse in place and consume before the next await. Partial frames
            // still go through the persistent, cancellation-safe read buffer.
            if let Some(end) = newline
                && self.read_buffer.is_empty()
            {
                let event = Self::classify_protocol_line(
                    &chunk[..end],
                    &mut stray_lines,
                    self.session_id.as_deref(),
                    self.client_instance_id.as_deref(),
                );
                self.reader.consume(len);
                if let Some(event) = event {
                    return event;
                }
                continue;
            }
            self.read_buffer.extend_from_slice(&chunk[..len]);
            self.reader.consume(len);
        }
    }

    /// Split off the next complete newline-delimited line (without the trailing
    /// `\n`) from the persistent read buffer, leaving any partial remainder in
    /// place for the next read.
    fn take_buffered_line(&mut self) -> Option<Vec<u8>> {
        // Only inspect bytes appended since the previous unsuccessful scan.
        // Without this cursor, a 27 MB History line delivered in 8 KB chunks
        // causes roughly 45 GB of redundant memory scanning.
        let scan_start = self.read_buffer_scan_start.min(self.read_buffer.len());
        let unscanned = &self.read_buffer[scan_start..];
        let relative_newline = memchr::memchr(b'\n', unscanned);
        #[cfg(test)]
        {
            self.protocol_bytes_scanned += relative_newline.map_or(unscanned.len(), |i| i + 1);
        }
        let Some(relative_newline) = relative_newline else {
            self.read_buffer_scan_start = self.read_buffer.len();
            return None;
        };
        let newline = scan_start + relative_newline;
        // Transfer large frame storage to the JSON parser. Copy only the small
        // following tail, instead of allocating/copying the whole history twice.
        let mut line: Vec<u8> = if newline >= READ_BUFFER_SHRINK_THRESHOLD {
            let tail = self.read_buffer.split_off(newline + 1);
            let frame = std::mem::replace(&mut self.read_buffer, tail);
            self.read_buffer
                .reserve(READ_BUFFER_RETAIN_CAPACITY.saturating_sub(self.read_buffer.len()));
            frame
        } else {
            self.read_buffer.drain(..=newline).collect()
        };
        line.pop(); // drop trailing '\n'
        // `position` stopped at the first newline, so none of the remaining
        // bytes have been inspected yet.
        self.read_buffer_scan_start = 0;
        // A single oversized line (e.g. a multi-megabyte `History` event)
        // permanently grows this persistent buffer. Once the line has been
        // split off, release the excess so each connection returns to a small
        // steady-state footprint. The mostly-unused check (len < cap/4) plus
        // the retain floor keep normal streaming from ever reallocating.
        if self.read_buffer.capacity() > READ_BUFFER_SHRINK_THRESHOLD
            && self.read_buffer.len() < self.read_buffer.capacity() / 4
        {
            self.read_buffer
                .shrink_to(self.read_buffer.len().max(READ_BUFFER_RETAIN_CAPACITY));
        }
        Some(line)
    }

    /// Decide what a single decoded protocol line means: a real event, a line
    /// to skip (blank/stray), or a fatal protocol/transport error.
    fn classify_protocol_line(
        line: &[u8],
        stray_lines: &mut usize,
        session_id: Option<&str>,
        client_instance_id: Option<&str>,
    ) -> Option<RemoteRead> {
        // Normal protocol events are JSON objects. Parse those directly from
        // bytes so successful frames avoid a separate full-line UTF-8 scan
        // before serde_json scans them. Keep the existing text-based fallback
        // for blank/stray lines and parse failures so diagnostics stay exact.
        if line
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
            .is_some_and(|start| line[start] == b'{')
            && let Ok(event) = serde_json::from_slice::<ServerEvent>(line)
        {
            return Some(RemoteRead::Event(event));
        }

        let text = match std::str::from_utf8(line) {
            Ok(text) => text,
            Err(_) => {
                *stray_lines += 1;
                let preview: String = String::from_utf8_lossy(&line[..line.len().min(1024)])
                    .chars()
                    .take(240)
                    .collect();
                crate::logging::warn(&format!(
                    "RemoteConnection::next_event: skipping stray non-UTF-8 protocol line {}/{} preview={:?} (session_id={:?}, client_instance_id={:?})",
                    *stray_lines,
                    MAX_STRAY_REMOTE_PROTOCOL_LINES,
                    preview,
                    session_id,
                    client_instance_id
                ));
                if *stray_lines >= MAX_STRAY_REMOTE_PROTOCOL_LINES {
                    return Some(RemoteRead::Disconnected(RemoteDisconnectReason::Protocol(
                        "too many stray non-JSON protocol lines".to_string(),
                    )));
                }
                return None;
            }
        };
        let trimmed = text.trim_start();
        if trimmed.is_empty() {
            crate::logging::warn(&format!(
                "RemoteConnection::next_event: skipping blank line (session_id={:?}, client_instance_id={:?})",
                session_id, client_instance_id
            ));
            return None;
        }
        if !trimmed.starts_with('{') {
            *stray_lines += 1;
            let preview: String = text.chars().take(240).collect();
            crate::logging::warn(&format!(
                "RemoteConnection::next_event: skipping stray non-JSON protocol line {}/{} preview={:?} (session_id={:?}, client_instance_id={:?})",
                *stray_lines,
                MAX_STRAY_REMOTE_PROTOCOL_LINES,
                preview,
                session_id,
                client_instance_id
            ));
            if *stray_lines >= MAX_STRAY_REMOTE_PROTOCOL_LINES {
                return Some(RemoteRead::Disconnected(RemoteDisconnectReason::Protocol(
                    "too many stray non-JSON protocol lines".to_string(),
                )));
            }
            return None;
        }
        match serde_json::from_str(text) {
            Ok(event) => Some(RemoteRead::Event(event)),
            Err(error) => {
                // A single unparseable JSON line (e.g. the tail half of a frame
                // split by a lost write, or an event variant this client build
                // doesn't know) must not kill the whole session. Count it
                // against the stray-line budget and resync on the next line;
                // only give up if the stream keeps failing to parse (which
                // indicates a real protocol/version mismatch). See issue #422:
                // huge sessions used to die permanently on one corrupt frame.
                *stray_lines += 1;
                let preview: String = text.chars().take(240).collect();
                crate::logging::warn(&format!(
                    "RemoteConnection::next_event: skipping unparseable protocol line {}/{} error={} preview={:?} (session_id={:?}, client_instance_id={:?})",
                    *stray_lines,
                    MAX_STRAY_REMOTE_PROTOCOL_LINES,
                    error,
                    preview,
                    session_id,
                    client_instance_id
                ));
                if *stray_lines >= MAX_STRAY_REMOTE_PROTOCOL_LINES {
                    return Some(RemoteRead::Disconnected(RemoteDisconnectReason::Protocol(
                        format!("too many unparseable protocol lines; last error: {}", error),
                    )));
                }
                None
            }
        }
    }

    /// Get writer for sending requests
    pub fn writer(&self) -> Arc<Mutex<WriteHalf>> {
        Arc::clone(&self.writer)
    }

    /// Get session ID
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Create a dummy RemoteConnection for replay mode (no real server)
    #[cfg(test)]
    pub fn dummy() -> Self {
        let (a, b) = crate::transport::Stream::pair()
            .unwrap_or_else(|err| panic!("failed to create dummy socketpair for tests: {}", err));
        let (reader, writer) = a.into_split();
        Self {
            reader: BufReader::new(reader),
            writer: Arc::new(Mutex::new(writer)),
            write_failed: Arc::new(AtomicBool::new(false)),
            _dummy_peer: Some(b),
            session_id: None,
            client_instance_id: None,
            next_request_id: 1,
            tool_diff: RemoteDiffTracker::default(),
            read_buffer: Vec::new(),
            read_buffer_scan_start: 0,
            #[cfg(test)]
            protocol_bytes_scanned: 0,
            has_loaded_history: false,
            pending_events: VecDeque::new(),
            call_output_tokens_seen: 0,
        }
    }

    /// Set session ID
    pub fn set_session_id(&mut self, id: String) {
        self.session_id = Some(id);
    }

    /// Check if history has been loaded
    pub fn has_loaded_history(&self) -> bool {
        self.has_loaded_history
    }

    /// Whether the socket reader already holds part of an inbound protocol
    /// frame. A history recovery request must not be sent in this state: the
    /// original response is in flight, and another request only queues another
    /// full copy behind it.
    pub fn has_buffered_inbound_frame(&self) -> bool {
        !self.read_buffer.is_empty()
    }

    /// Mark history as loaded
    pub fn mark_history_loaded(&mut self) {
        self.has_loaded_history = true;
    }

    /// Handle tool start - begin tracking for diff generation
    pub fn handle_tool_start(&mut self, id: &str, name: &str) {
        self.tool_diff.handle_tool_start(id, name);
    }

    /// Handle tool input delta
    pub fn handle_tool_input(&mut self, delta: &str) {
        self.tool_diff.handle_tool_input(delta);
    }

    /// Get parsed current tool input (before it's cleared in handle_tool_exec)
    pub fn get_current_tool_input(&self) -> serde_json::Value {
        self.tool_diff.current_tool_input_json()
    }

    /// Handle tool exec - cache file content if edit/write
    pub fn handle_tool_exec(&mut self, id: &str, name: &str) {
        self.tool_diff.handle_tool_exec(id, name);
    }

    /// Handle tool done - generate diff if we have pending data
    pub fn handle_tool_done(&mut self, id: &str, name: &str, output: &str) -> String {
        self.tool_diff.finish_tool(id, name, output)
    }

    /// Clear pending diff state
    pub fn clear_pending(&mut self) {
        self.tool_diff.clear();
    }

    /// Per-API-call output token watermark (for TPS delta accumulation).
    pub fn call_output_tokens_seen(&mut self) -> &mut u64 {
        &mut self.call_output_tokens_seen
    }

    /// Reset per-call output token watermark.
    pub fn reset_call_output_tokens_seen(&mut self) {
        self.call_output_tokens_seen = 0;
    }
}

impl RemoteEventState for RemoteConnection {
    fn handle_tool_start(&mut self, id: &str, name: &str) {
        Self::handle_tool_start(self, id, name);
    }

    fn handle_tool_input(&mut self, delta: &str) {
        Self::handle_tool_input(self, delta);
    }

    fn get_current_tool_input(&self) -> serde_json::Value {
        Self::get_current_tool_input(self)
    }

    fn handle_tool_exec(&mut self, id: &str, name: &str) {
        Self::handle_tool_exec(self, id, name);
    }

    fn handle_tool_done(&mut self, id: &str, name: &str, output: &str) -> String {
        Self::handle_tool_done(self, id, name, output)
    }

    fn clear_pending(&mut self) {
        Self::clear_pending(self);
    }

    fn call_output_tokens_seen(&mut self) -> &mut u64 {
        Self::call_output_tokens_seen(self)
    }

    fn reset_call_output_tokens_seen(&mut self) {
        Self::reset_call_output_tokens_seen(self);
    }

    fn set_session_id(&mut self, id: String) {
        Self::set_session_id(self, id);
    }

    fn has_loaded_history(&self) -> bool {
        Self::has_loaded_history(self)
    }

    fn mark_history_loaded(&mut self) {
        Self::mark_history_loaded(self);
    }
}

impl RemoteEventState for ReplayRemoteState {
    fn handle_tool_start(&mut self, id: &str, name: &str) {
        self.tool_diff.handle_tool_start(id, name);
    }

    fn handle_tool_input(&mut self, delta: &str) {
        self.tool_diff.handle_tool_input(delta);
    }

    fn get_current_tool_input(&self) -> serde_json::Value {
        self.tool_diff.current_tool_input_json()
    }

    fn handle_tool_exec(&mut self, id: &str, name: &str) {
        self.tool_diff.handle_tool_exec(id, name);
    }

    fn handle_tool_done(&mut self, id: &str, name: &str, output: &str) -> String {
        self.tool_diff.finish_tool(id, name, output)
    }

    fn clear_pending(&mut self) {
        self.tool_diff.clear();
    }

    fn call_output_tokens_seen(&mut self) -> &mut u64 {
        &mut self.call_output_tokens_seen
    }

    fn reset_call_output_tokens_seen(&mut self) {
        self.call_output_tokens_seen = 0;
    }

    fn set_session_id(&mut self, _id: String) {}

    fn has_loaded_history(&self) -> bool {
        true
    }

    fn mark_history_loaded(&mut self) {}
}

#[cfg(test)]
#[path = "backend/tests.rs"]
mod tests;
