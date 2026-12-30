//! Small local desktop client. Status reads use existing daemon snapshots;
//! GUI-owned chats use a normal client connection and no terminal UI.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, OnceCell, Semaphore, mpsc, oneshot, watch};

use crate::alphacode_app_core::server::{connect_socket, socket_path};
use crate::alphacode_app_core::transport::{ReadHalf, WriteHalf};
use crate::alphacode_provider_core::{EventStream, Provider};
use crate::protocol::{Request, ServerEvent};
use crate::server::Client;

#[path = "../alphacode_app_core/server/debug_sessions_index.rs"]
mod session_index;

#[path = "gui/db.rs"]
mod db;

#[path = "gui/provider_connections.rs"]
mod provider_connections;

#[path = "gui/turn_state.rs"]
mod turn_state;

#[path = "gui/transcript_text.rs"]
mod transcript_text;
use transcript_text::{
    append_bounded, append_bounded_amortized, display_text, display_text_tail,
    display_text_tail_joined,
};

#[path = "gui/web.rs"]
pub mod web;

#[path = "gui/desktop.rs"]
pub mod desktop;

static OWNED_SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(1);
#[cfg(target_os = "windows")]
static DESKTOP_STOP_HOTKEY_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

const OWN_CHAT: &str = "__companion__";
const MAX_PROMPT_BYTES: usize = 64 * 1024;
/// Ceiling for a submitted prompt (message text plus expanded attachments).
/// Matches the CLI's submit limit (`MAX_SUBMITTED_TEXT_BYTES` in the TUI):
/// the daemon protocol carries multi-megabyte messages, so the desktop
/// must not reject pastes and logs the CLI would have accepted. The 64 KiB
/// `MAX_PROMPT_BYTES` above still bounds command *input* and slash-command
/// output display, which are different surfaces.
const MAX_SUBMIT_PROMPT_BYTES: usize = 3 * 1024 * 1024;
const MAX_REPLY_BYTES: usize = 24 * 1024;
const REPLY_TRIM_SLACK_BYTES: usize = 4 * 1024;
const MAX_THINKING_BYTES: usize = 24 * 1024;
const LIVE_TEXT_TRIM_SLACK_BYTES: usize = 1024;
const MAX_TOOL_ARGS_BYTES: usize = 16 * 1024;
const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;
const MAX_FILE_READ_BYTES: usize = 512 * 1024;
const MAX_FILE_WRITE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_SHELL_TIMEOUT_MS: u64 = 30_000;
const MAX_SHELL_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_SHELL_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_SHELL_OUTPUT_BYTES: usize = 256 * 1024;
const BRIDGE_WORK_QUEUE_CAPACITY: usize = 16;
const BRIDGE_OUTPUT_QUEUE_CAPACITY: usize = 32;
const MAX_BRIDGE_INPUT_LINE_BYTES: usize = 8 * 1024 * 1024;
const STORED_TRANSCRIPT_CONCURRENCY: usize = 4;

/// Read one newline-delimited bridge request without allowing an untrusted
/// line to grow memory indefinitely. Overlong lines are drained through their
/// newline so the next request remains aligned on the stream.
async fn read_bridge_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Result<Vec<u8>, ()>>> {
    let mut line = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if line.is_empty() && !oversized {
                return Ok(None);
            }
            return Ok(Some(if oversized { Err(()) } else { Ok(line) }));
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let consumed = newline.map_or(available.len(), |index| index + 1);
        let payload_len = newline.unwrap_or(available.len());
        if !oversized {
            let current_len = line.len();
            if current_len.saturating_add(payload_len) > MAX_BRIDGE_INPUT_LINE_BYTES {
                oversized = true;
                line.clear();
            } else {
                line.extend_from_slice(&available[..payload_len]);
            }
        }
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(Some(if oversized { Err(()) } else { Ok(line) }));
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct CompanionSession {
    id: String,
    title: String,
    state: String,
    detail: String,
    saved: bool,
    /// The workspace this live session is attached to.  The desktop uses this
    /// when the user explicitly carries a live workspace into a new companion
    /// chat; keeping it in the bridge row avoids guessing from the title.
    #[serde(skip_serializing_if = "Option::is_none")]
    working_dir: Option<String>,
    #[serde(skip)]
    socket: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Serialize)]
struct LiveThinking {
    text: String,
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_secs: Option<f64>,
}

#[derive(Clone, Debug)]
struct LiveToolCall {
    id: String,
    name: String,
    args_raw: String,
    args: Option<Value>,
    output: String,
    error: Option<String>,
    metadata: Option<serde_json::Value>,
    status: String,
}

/// Manual `Serialize` for one dedup: once `args` holds the parsed
/// object, `args_raw` is the same JSON as text (up to 16 KiB per
/// tool) and the frontend only reads it when `args` is absent or
/// not an object. Sending both in every 25 Hz live snapshot
/// duplicated the tool input for the whole turn. Field order and
/// skip rules otherwise match the derived form.
impl Serialize for LiveToolCall {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("LiveToolCall", 8)?;
        state.serialize_field("id", &self.id)?;
        state.serialize_field("name", &self.name)?;
        if !matches!(self.args, Some(Value::Object(_))) {
            state.serialize_field("args_raw", &self.args_raw)?;
        }
        if self.args.is_some() {
            state.serialize_field("args", &self.args)?;
        }
        // Running tools stream their output into every snapshot;
        // tail-cap it at 2 KiB until completion, when the full
        // (16 KiB-capped) output is sent once.
        if matches!(self.status.as_str(), "done" | "error") {
            state.serialize_field("output", &self.output)?;
        } else {
            state.serialize_field("output", &display_text_tail(&self.output, 2 * 1024))?;
        }
        if self.error.is_some() {
            state.serialize_field("error", &self.error)?;
        }
        if self.metadata.is_some() {
            state.serialize_field("metadata", &self.metadata)?;
        }
        state.serialize_field("status", &self.status)?;
        state.end()
    }
}

#[derive(Default)]
struct OwnedChat {
    session_id: Option<String>,
    busy: bool,
    prompt_pre_recorded: bool,
    turn_seq: u64,
    client_prompt_id: Option<String>,
    live_notify: Option<Arc<Notify>>,
    error: Option<String>,
    detail: String,
    /// Transient transport/connection phase shown while a turn is waiting on
    /// the provider (e.g. `"Connection failed — retrying (2/4) in 2s…"`).
    /// Cleared as soon as output streams or the turn finishes.
    live_status_detail: Option<String>,
    reply: String,
    /// Text blocks the agent produced in this turn. A new block starts after a
    /// tool call so each agent reply renders as its own message.
    reply_segments: VecDeque<String>,
    reply_segments_bytes: usize,
    reply_boundary_pending: bool,
    transcript: String,
    title: Option<String>,
    saved: bool,
    input_request: Option<CommandInput>,
    /// Steering messages queued into the running turn, in send order. The
    /// server injects each at its next safe point; the entry leaves this
    /// list when the matching `SoftInterruptInjected` event arrives.
    queued_steers: Vec<String>,
    /// Steering messages the server has injected into a finished turn, kept
    /// until the next prompt rotation folds them into the transcript so the
    /// conversation record keeps them in order.
    injected_steers: Vec<String>,
    /// Workspace the next owned turn should subscribe in. Reset by `new_chat`.
    working_dir: Option<String>,
    live_thinking: LiveThinking,
    live_tools: Vec<LiveToolCall>,
    side_pane_images: Vec<Value>,
    generated_images: Vec<Value>,
    turn_started_at: Option<Instant>,
    /// Wall-clock turn start (Unix epoch milliseconds), published so the
    /// desktop can render a live elapsed-time readout from the real turn
    /// boundary instead of guessing when streaming was first observed.
    turn_started_epoch_ms: Option<u64>,
    /// Exact duration and terminal outcome of the most recently finished
    /// turn, published once so the readout can settle into a completion
    /// line ("Finished in 02:35") rather than stopping mid-tick.
    last_turn_duration_ms: Option<u64>,
    last_turn_outcome: Option<&'static str>,
    api_call_started_at: Option<Instant>,
    /// Time spent in model output phases only; tool execution and provider
    /// first-token latency are excluded from the displayed generation rate.
    generation_started_at: Option<Instant>,
    generation_elapsed: Duration,
    generation_output_tokens: u64,
    generation_call_reported_tokens: u64,
    generation_rate_estimated: bool,
    tokens_per_sec: f64,
    last_context_tokens: usize,
    session_input_tokens: u64,
    session_output_tokens: u64,
    session_cache_read_tokens: u64,
    session_cache_creation_tokens: u64,
}

fn unix_epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

impl OwnedChat {
    fn resume_generation_rate(&mut self) {
        if self.generation_started_at.is_none() {
            self.generation_started_at = Some(Instant::now());
        }
    }

    fn begin_generation_call(&mut self) {
        self.pause_generation_rate();
        self.generation_call_reported_tokens = 0;
        self.generation_rate_estimated = true;
        // Opening the call's output window is the whole point: pausing the
        // previous window above leaves no window running, so without this the
        // very first streamed token would divide by zero elapsed time and
        // report 0.0 tokens/sec until the provider's first usage event.
        self.resume_generation_rate();
    }

    fn pause_generation_rate(&mut self) {
        if let Some(started) = self.generation_started_at.take() {
            self.generation_elapsed += started.elapsed();
        }
        self.refresh_generation_rate();
    }

    fn refresh_generation_rate(&mut self) {
        let elapsed = self.generation_elapsed
            + self
                .generation_started_at
                .map_or(Duration::ZERO, |started| started.elapsed());
        let rate = compute_tokens_per_sec(
            self.generation_output_tokens,
            elapsed.max(MIN_GENERATION_WINDOW),
        );
        if rate > 0.0 {
            self.tokens_per_sec = rate;
        }
    }

    /// Stamp the real start of a turn: the monotonic clock (for exact
    /// duration maths) and the wall clock (for the frontend's live tick).
    /// Keep `reply_segments` seeded from `reply` when a test or older path set
    /// `reply` directly without streaming through `TextDelta`.
    pub(super) fn sync_reply_segments(&mut self) {
        if self.reply_segments.is_empty() && !self.reply.is_empty() {
            self.reply_segments.push_back(self.reply.clone());
            self.reply_segments_bytes = self.reply.len();
        }
    }

    /// Append streamed text to the current agent reply block, starting a new
    /// block when a tool call happened since the last text.
    pub(super) fn push_reply_delta(&mut self, text: &str) {
        self.sync_reply_segments();
        if self.reply_segments.is_empty() {
            self.reply_segments.push_back(String::new());
        }
        if self.reply_boundary_pending {
            let last_has_text = self
                .reply_segments
                .back()
                .is_some_and(|segment| !segment.trim().is_empty());
            if last_has_text {
                self.reply_segments.push_back(String::new());
                append_reply(&mut self.reply, "\n\n");
            }
            self.reply_boundary_pending = false;
        }
        let previous_len = self.reply_segments.back().map_or(0, String::len);
        if let Some(segment) = self.reply_segments.back_mut() {
            append_bounded_amortized(segment, text, MAX_REPLY_BYTES, REPLY_TRIM_SLACK_BYTES);
        }
        let current_len = self.reply_segments.back().map_or(0, String::len);
        self.reply_segments_bytes = self
            .reply_segments_bytes
            .saturating_sub(previous_len)
            .saturating_add(current_len);
        self.trim_reply_segments();
        append_bounded_amortized(
            &mut self.reply,
            text,
            MAX_REPLY_BYTES,
            REPLY_TRIM_SLACK_BYTES,
        );
    }

    /// Keep the aggregate live-reply segments bounded as well as each segment.
    /// A long tool-heavy turn can otherwise accumulate an unbounded number of
    /// individually bounded strings, all of which are cloned for live updates.
    fn trim_reply_segments(&mut self) {
        let mut excess = self
            .reply_segments_bytes
            .saturating_sub(MAX_REPLY_BYTES + REPLY_TRIM_SLACK_BYTES);
        if excess > 0 {
            // Retain the slack window between trims so frequent small deltas
            // do not repeatedly shift the full oldest segment.
            excess = excess.saturating_add(REPLY_TRIM_SLACK_BYTES);
        }
        while excess > 0 {
            let Some(first) = self.reply_segments.front() else {
                self.reply_segments_bytes = 0;
                break;
            };
            let first_len = first.len();
            if first_len <= excess {
                self.reply_segments.pop_front();
                self.reply_segments_bytes = self.reply_segments_bytes.saturating_sub(first_len);
                excess -= first_len;
            } else {
                let Some(first) = self.reply_segments.front_mut() else {
                    self.reply_segments_bytes = 0;
                    break;
                };
                let removed = first.ceil_char_boundary(excess);
                first.drain(..removed);
                self.reply_segments_bytes = self.reply_segments_bytes.saturating_sub(removed);
                excess = 0;
            }
        }
    }

    pub(super) fn replace_reply_delta(&mut self, text: &str) {
        self.sync_reply_segments();
        if self.reply_segments.is_empty() {
            self.reply_segments.push_back(String::new());
        }
        let previous_len = self.reply_segments.back().map_or(0, String::len);
        if let Some(segment) = self.reply_segments.back_mut() {
            segment.clear();
            append_bounded(segment, text, MAX_REPLY_BYTES);
        }
        let current_len = self.reply_segments.back().map_or(0, String::len);
        self.reply_segments_bytes = self
            .reply_segments_bytes
            .saturating_sub(previous_len)
            .saturating_add(current_len);
        self.trim_reply_segments();
        self.reply_boundary_pending = false;
        self.reply = self
            .reply_segments
            .iter()
            .filter(|segment| !segment.trim().is_empty())
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n\n");
    }

    pub(super) fn note_reply_tool_boundary(&mut self) {
        self.sync_reply_segments();
        if self
            .reply_segments
            .back()
            .is_some_and(|segment| !segment.trim().is_empty())
        {
            self.reply_boundary_pending = true;
        }
    }

    pub(super) fn clear_reply_state(&mut self) {
        self.reply.clear();
        self.reply_segments.clear();
        self.reply_segments_bytes = 0;
        self.reply_boundary_pending = false;
    }

    pub(super) fn visible_reply_segments(&self) -> Vec<String> {
        // Tail directly from the borrowed segment: cloning each
        // segment and then cloning it again into its display tail
        // doubled the reply bytes copied under the owned lock on
        // every live snapshot.
        if self.reply_segments.is_empty() {
            if self.reply.trim().is_empty() {
                Vec::new()
            } else {
                vec![display_text_tail(&self.reply, MAX_REPLY_BYTES)]
            }
        } else {
            self.reply_segments
                .iter()
                .filter(|segment| !segment.trim().is_empty())
                .map(|segment| display_text_tail(segment, MAX_REPLY_BYTES))
                .collect()
        }
    }

    fn mark_turn_started(&mut self) {
        self.turn_started_at = Some(Instant::now());
        self.turn_started_epoch_ms = Some(unix_epoch_millis());
        self.last_turn_duration_ms = None;
        self.last_turn_outcome = None;
        self.live_status_detail = None;
    }

    fn notify_live_change(&self) {
        if let Some(notify) = &self.live_notify {
            notify.notify_one();
        }
    }

    fn live_update(&self) -> Value {
        // Dedup slice of the 10 Hz snapshot: when `live_replies`
        // carries the reply text, the flat `live_reply` copy (up to
        // 24 KiB, built/cloned/serialized/parsed 10x per second)
        // is omitted. The frontend prefers segments and only falls
        // back to `live_reply` when no segment has text; the status
        // snapshot still carries both, so a reconnecting client
        // always gets the flat form. `live_reply` is still sent
        // when segments are empty or clean to nothing, preserving
        // the explicit-clear signal.
        let live_replies = self.visible_reply_segments();
        let segments_carry_text = live_replies
            .iter()
            .any(|segment| !segment.trim().is_empty());
        let mut update = json!({
            "action": "live_status",
            "owned_snapshot_seq": OWNED_SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed),
            "client_prompt_id": self.client_prompt_id,
            "owned_session_id": self.session_id,
            "owned_busy": self.busy,
            "owned_completed": !self.busy && self.detail == turn_state::RESPONSE_READY,
            "owned_error": self.error,
            "live_status_detail": self.live_status_detail,
            "input_request": self.input_request,
            "queued_steers": self.queued_steers,
            "injected_steers": self.injected_steers,
            "turn_started_epoch_ms": self.turn_started_epoch_ms,
            "turn_duration_ms": self.last_turn_duration_ms,
            "turn_outcome": self.last_turn_outcome,
            "live_replies": live_replies,
            "live_thinking": self.live_thinking,
            "live_tools": self.live_tools,
            "generated_images": self.generated_images,
        });
        if !segments_carry_text {
            update["live_reply"] = json!(display_text_tail(&self.reply, MAX_REPLY_BYTES));
        }
        update
    }
}

#[derive(Clone, Serialize)]
struct CommandInput {
    request_id: String,
    prompt: String,
    is_password: bool,
}

#[derive(Default, Deserialize)]
struct BridgeRequest {
    action: String,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    auth_method: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    api_base: Option<String>,
    #[serde(default)]
    setup_value: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    input_request_id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    images: Vec<(String, String)>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// Custom title for `rename`, or bookmark label for `save`.
    #[serde(default)]
    title: Option<String>,
    /// Working directory for `new_chat`, `files`, `shell_exec`, etc.
    #[serde(default, alias = "cwd")]
    working_dir: Option<String>,
    /// Optional Quick Open query; when set, `files` searches the full workspace.
    #[serde(default)]
    query: Option<String>,
    /// `archive` with `saved=false` removes the bookmark.
    #[serde(default)]
    saved: Option<bool>,
    /// Maximum rows for `sessions` (0 = server default).
    #[serde(default)]
    limit: Option<u32>,
    /// Byte range for bounded workspace file downloads.
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    byte_count: Option<usize>,
    #[serde(default)]
    include_workflow: bool,
    /// Path for `read_file`, `write_file`, `create_file`, `create_dir`, `delete_path`, `rename_path`, `git_action`.
    #[serde(default)]
    path: Option<String>,
    /// Destination path for `rename_path`.
    #[serde(default)]
    new_path: Option<String>,
    /// File contents for `write_file` / `create_file`.
    #[serde(default)]
    content: Option<String>,
    /// Contents the desktop editor opened before editing an existing file.
    #[serde(default)]
    expected_content: Option<String>,
    /// Git operation for `git_action`: "stage" | "unstage" | "discard" | "commit".
    #[serde(default)]
    git_op: Option<String>,
    /// Commit message or memory content.
    #[serde(default)]
    message: Option<String>,
    /// Shell or slash command string.
    #[serde(default)]
    command: Option<String>,
    /// Optional shell timeout override in milliseconds.
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// Optional shell output cap override in bytes.
    #[serde(default)]
    max_output_bytes: Option<usize>,
    /// Tool name for `run_tool` / `run_recon`.
    #[serde(default)]
    tool: Option<String>,
    /// Tool arguments for `run_tool` / `run_recon`.
    #[serde(default)]
    args: Option<Value>,
    /// Target domain/URL/host for `run_recon`.
    #[serde(default)]
    target: Option<String>,
    /// Sub-operation for `memory` ("list"|"save"|"delete") or `schedule` ("list"|"cancel"|"pause"|"resume").
    #[serde(default)]
    op: Option<String>,
    /// Memory ID or schedule ID.
    #[serde(default)]
    id: Option<String>,
    /// Memory category.
    #[serde(default)]
    category: Option<String>,
    /// Memory tags.
    #[serde(default)]
    tags: Option<Vec<String>>,
    /// Memory scope ("project"|"global").
    #[serde(default)]
    scope: Option<String>,
    /// Config key for `config_set`.
    #[serde(default)]
    key: Option<String>,
    /// Config value for `config_set`.
    #[serde(default)]
    value: Option<Value>,
    /// Batch config updates for `config_set`.
    #[serde(default)]
    updates: Option<Value>,
    /// Account label for `account_switch`.
    #[serde(default)]
    label: Option<String>,
    /// Message index for `/rewind <n>`.
    #[serde(default)]
    message_index: Option<usize>,
    /// Pin flag for `workspace_pin`.
    #[serde(default)]
    pinned: Option<bool>,
    /// Collapse flag for `workspace_collapse`.
    #[serde(default)]
    collapsed: Option<bool>,
    /// Optional display name for `workspace_add`.
    #[serde(default)]
    name: Option<String>,
    /// Original file name for `save_upload`.
    #[serde(default)]
    file_name: Option<String>,
    /// Base64 chunk payload for `save_upload`.
    #[serde(default)]
    data: Option<String>,
    /// Upload identifier grouping the chunks of one `save_upload` file.
    #[serde(default)]
    upload_id: Option<String>,
    /// Snapshot-delta protocol versions the frontend can decode
    /// (advertised on `subscribe`). Empty = legacy full snapshots.
    #[serde(default)]
    snapshot_delta_versions: Vec<u32>,
    /// Negotiated snapshot-delta version reported on `status` polls.
    #[serde(default)]
    snapshot_delta_version: Option<u32>,
    /// `owned_snapshot_seq` of the last `status` snapshot the frontend
    /// applied; the delta base it can reconstruct from.
    #[serde(default)]
    snapshot_base_seq: Option<u64>,
    /// Explicit full-snapshot resync request on `status`.
    #[serde(default)]
    snapshot_full: bool,
    /// Zero-based chunk index for `save_upload`.
    #[serde(default)]
    chunk_index: Option<u32>,
    /// Total chunk count for `save_upload`.
    #[serde(default)]
    chunk_count: Option<u32>,
}

struct DesktopInput {
    content: String,
    images: Vec<(String, String)>,
    accepted: oneshot::Sender<Result<(), String>>,
}

struct DesktopCommandAnswer {
    request_id: String,
    content: String,
    accepted: oneshot::Sender<Result<(), String>>,
}

enum OwnedControl {
    Ready(oneshot::Sender<Result<Value, String>>),
    Clear(oneshot::Sender<Result<Value, String>>),
    Compact(oneshot::Sender<Result<Value, String>>),
    Rewind {
        message_index: usize,
        reply: oneshot::Sender<Result<Value, String>>,
    },
    RewindUndo(oneshot::Sender<Result<Value, String>>),
    Split(oneshot::Sender<Result<Value, String>>),
    Transfer(oneshot::Sender<Result<Value, String>>),
    GetSessionTranscript {
        session_id: String,
        reply: oneshot::Sender<Result<Option<String>, String>>,
    },
    SwitchAccount {
        provider: String,
        label: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetServiceTier {
        tier: String,
        reply: oneshot::Sender<Result<Option<String>, String>>,
    },
    SetTransport {
        transport: String,
        reply: oneshot::Sender<Result<Option<String>, String>>,
    },
    /// Queue a steering message into the running turn (soft interrupt).
    /// Unlike the other controls this one is valid *because* the session is
    /// busy; the idle path accepts it too, since the server holds the queue
    /// for the next turn.
    QueueSteer {
        content: String,
        images: Vec<(String, String)>,
        reply: oneshot::Sender<Result<Value, String>>,
    },
    /// Remove every queued steering message before injection.
    ClearSteers {
        reply: oneshot::Sender<Result<Value, String>>,
    },
    /// Install the session dispatch policy (`/mode` sticky mode or a
    /// custom agent's one-shot restriction) in the daemon that runs
    /// tool dispatch. Valid while busy too: a mode change mid-turn
    /// applies to subsequent tool calls.
    SetDispatchPolicy {
        mode: Option<String>,
        allowed_tools: Option<Vec<String>>,
        one_shot: bool,
        clear: bool,
        reply: oneshot::Sender<Result<Value, String>>,
    },
}

struct BridgeSocketClient {
    reader: BufReader<ReadHalf>,
    read_buf: Vec<u8>,
    writer: WriteHalf,
    next_id: u64,
}

impl BridgeSocketClient {
    async fn connect() -> Result<Self> {
        let stream = connect_socket(&socket_path()).await?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            read_buf: Vec::with_capacity(8192),
            writer,
            next_id: 1,
        })
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn send_request(&mut self, request: &Request) -> Result<()> {
        let mut encoded = serde_json::to_vec(request)?;
        encoded.push(b'\n');
        self.writer.write_all(&encoded).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn send_message(&mut self, content: &str, images: Vec<(String, String)>) -> Result<u64> {
        let id = self.alloc_id();
        self.send_request(&Request::Message {
            id,
            content: content.to_string(),
            images,
            system_reminder: None,
        })
        .await?;
        Ok(id)
    }

    async fn cancel(&mut self) -> Result<u64> {
        let id = self.alloc_id();
        self.send_request(&Request::Cancel { id }).await?;
        Ok(id)
    }

    /// Queue a steering message for injection at the turn's next safe
    /// point — the same soft-interrupt the CLI sends when a message is
    /// submitted mid-turn. Never cancels anything.
    async fn soft_interrupt(
        &mut self,
        content: String,
        images: Vec<(String, String)>,
    ) -> Result<u64> {
        let id = self.alloc_id();
        self.send_request(&Request::SoftInterrupt {
            id,
            content,
            images,
            urgent: false,
        })
        .await?;
        Ok(id)
    }

    /// Drop every queued steering message before the server injects it.
    async fn cancel_soft_interrupts(&mut self) -> Result<u64> {
        let id = self.alloc_id();
        self.send_request(&Request::CancelSoftInterrupts { id })
            .await?;
        Ok(id)
    }

    async fn send_stdin_response(&mut self, request_id: &str, input: &str) -> Result<u64> {
        let id = self.alloc_id();
        self.send_request(&Request::StdinResponse {
            id,
            request_id: request_id.to_string(),
            input: input.to_string(),
        })
        .await?;
        Ok(id)
    }

    async fn subscribe(
        &mut self,
        working_dir: String,
        target_session_id: Option<String>,
    ) -> Result<u64> {
        let id = self.alloc_id();
        self.send_request(&Request::Subscribe {
            id,
            working_dir: Some(working_dir),
            selfdev: Some(false),
            // Keep fresh desktop chats outside automatic swarm sharing
            // without sending a stateful command ahead of Subscribe.
            swarm_enabled: target_session_id.is_none().then_some(false),
            target_session_id,
            client_instance_id: None,
            client_has_local_history: false,
            allow_session_takeover: false,
            terminal_env: crate::terminal_launch::snapshot_client_terminal_env(),
        })
        .await?;
        Ok(id)
    }

    /// Cancellation-safe line reader using `fill_buf` + `consume`.
    async fn read_event(&mut self) -> Result<ServerEvent> {
        const MAX_EVENT_BYTES: usize = 64 * 1024 * 1024;
        loop {
            if let Some(pos) = self.read_buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.read_buf.drain(..=pos).collect();
                let trimmed = String::from_utf8_lossy(&line);
                let trimmed = trimmed.trim();
                if trimmed.is_empty() {
                    continue;
                }
                return Ok(serde_json::from_str(trimmed)?);
            }
            let chunk = self.reader.fill_buf().await?;
            if chunk.is_empty() {
                bail!("Server disconnected");
            }
            if self.read_buf.len() + chunk.len() > MAX_EVENT_BYTES {
                bail!("Server event exceeded the 64MB limit");
            }
            self.read_buf.extend_from_slice(chunk);
            let len = chunk.len();
            self.reader.consume(len);
        }
    }
}

struct GuiStubProvider;

#[async_trait::async_trait]
impl Provider for GuiStubProvider {
    fn name(&self) -> &str {
        "gui-local"
    }

    fn model(&self) -> String {
        "unknown".to_string()
    }

    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        bail!("GuiStubProvider does not run LLM completions")
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(GuiStubProvider)
    }
}

static GUI_TOOL_REGISTRY: OnceCell<Arc<crate::tool::Registry>> = OnceCell::const_new();

async fn gui_tool_registry() -> Arc<crate::tool::Registry> {
    GUI_TOOL_REGISTRY
        .get_or_init(|| async {
            let provider: Arc<dyn Provider> = Arc::new(GuiStubProvider);
            Arc::new(crate::tool::Registry::new(provider).await)
        })
        .await
        .clone()
}

#[derive(Clone, Serialize, Deserialize)]
struct GuiPersistentState {
    #[serde(default)]
    last_working_dir: Option<String>,
    #[serde(default)]
    active_workspace: Option<String>,
    #[serde(default)]
    workspaces: Vec<String>,
    #[serde(default)]
    pinned_workspaces: Vec<String>,
    #[serde(default)]
    collapsed_workspaces: Vec<String>,
    #[serde(default)]
    pinned_chats: Vec<String>,
    #[serde(default)]
    last_session_id: Option<String>,
    /// Most recently active chat id remembered per workspace path so switching
    /// workspaces restores that folder's conversation instead of stranding the
    /// previous workspace's chat on screen.
    #[serde(default)]
    last_chat_by_workspace: BTreeMap<String, String>,
    #[serde(default = "default_gui_theme")]
    theme: Option<String>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    font_size: Option<u32>,
    #[serde(default)]
    sidebar_open: Option<bool>,
}

fn default_gui_theme() -> Option<String> {
    Some("dark".to_string())
}

impl Default for GuiPersistentState {
    fn default() -> Self {
        Self {
            last_working_dir: None,
            active_workspace: None,
            workspaces: Vec::new(),
            pinned_workspaces: Vec::new(),
            collapsed_workspaces: Vec::new(),
            pinned_chats: Vec::new(),
            last_session_id: None,
            last_chat_by_workspace: BTreeMap::new(),
            theme: default_gui_theme(),
            lang: None,
            font_size: None,
            sidebar_open: None,
        }
    }
}

/// A live owned chat the user navigated away from. Its worker task and daemon
/// connection stay alive, so a turn in progress keeps running (and keeps
/// streaming into `state`) while another chat is in front of the user.
/// Switching back adopts the state and channels wholesale instead of
/// reconnecting. Parked chats are keyed by their daemon session id.
struct ParkedChat {
    state: Arc<Mutex<OwnedChat>>,
    prompt_tx: Option<mpsc::Sender<DesktopInput>>,
    input_tx: Option<mpsc::Sender<DesktopCommandAnswer>>,
    cancel_tx: Option<mpsc::Sender<()>>,
    control_tx: Option<mpsc::Sender<OwnedControl>>,
}

/// Maximum number of chats kept live in the background. Beyond this, the
/// oldest idle parked chat is released (its session persists on disk and can
/// be resumed cold) before another one is parked.
const MAX_PARKED_CHATS: usize = 8;

/// A model catalog snapshot from the last successful runtime probe.
#[derive(Clone)]
struct GoodCatalog {
    auth_epoch: u64,
    model: String,
    provider: String,
    effort: String,
    efforts: Option<Vec<String>>,
    models: Vec<String>,
    model_options: Vec<Value>,
}

#[derive(Default)]
struct Bridge {
    connections: provider_connections::ProviderConnections,
    last_auth_epoch: u64,
    owned: Arc<Mutex<OwnedChat>>,
    owned_watch: Option<watch::Sender<Arc<Mutex<OwnedChat>>>>,
    prompt_tx: Option<mpsc::Sender<DesktopInput>>,
    dictation: Option<gui_dictation::GuiDictationSession>,
    input_tx: Option<mpsc::Sender<DesktopCommandAnswer>>,
    cancel_tx: Option<mpsc::Sender<()>>,
    control_tx: Option<mpsc::Sender<OwnedControl>>,
    parked_chats: Vec<ParkedChat>,
    sessions: BTreeMap<String, CompanionSession>,
    stored_ids: HashSet<String>,
    activity: Vec<String>,
    models: Vec<String>,
    model_options: Vec<Value>,
    model: String,
    provider: String,
    effort: String,
    /// Efforts the selected model accepts; `None` until a probe answers (or on an older daemon).
    efforts: Option<Vec<String>>,
    runtime_for: Option<String>,
    runtime_available: bool,
    /// Whether `runtime_available` reflects an actual probe answer for the
    /// current selection. Until one arrives the catalog state is "unknown"
    /// and must be published as such — never as a definitive unavailable.
    runtime_catalog_known: bool,
    /// The last catalog a probe successfully read, with the auth epoch it
    /// belongs to. A failed probe (for example one that times out while the
    /// daemon is busy running a turn) restores this instead of reporting
    /// the model service as unavailable.
    last_good_catalog: Option<GoodCatalog>,
    last_runtime_probe: Option<(Instant, u64)>,
    last_reconnect_attempt: Option<Instant>,
    workflow_requested: bool,
    gui_state: GuiPersistentState,
    /// Delta-encoding state for `status`/`live_status` snapshots,
    /// shared with the 10 Hz live-push task. See `snapshot_delta`.
    snapshot_delta: Arc<Mutex<snapshot_delta::SnapshotDeltaState>>,
}

fn append_reply(reply: &mut String, text: &str) {
    append_bounded(reply, text, MAX_REPLY_BYTES);
}

/// Shortest window the estimated generation rate is divided by. A call can
/// deliver its first chunk in well under a millisecond; without a floor the
/// rate would either read 0.0 (the guard below `compute_tokens_per_sec`) or
/// spike to an arbitrary number. The estimate converges as the window fills.
const MIN_GENERATION_WINDOW: Duration = Duration::from_millis(250);

fn compute_tokens_per_sec(output_tokens: u64, elapsed: Duration) -> f64 {
    let secs = elapsed.as_secs_f64();
    if output_tokens == 0 || secs <= 0.001 {
        return 0.0;
    }
    ((output_tokens as f64 / secs) * 10.0).round() / 10.0
}

fn resolve_context_max(model: &str, provider: &str) -> Option<usize> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    let resolved =
        crate::alphacode_app_core::agent::free_pool_rotation::resolve_free_pool_model_selection(
            trimmed,
        )
        .unwrap_or(trimmed);
    let provider_hint = (!provider.trim().is_empty()).then_some(provider.trim());
    crate::provider::context_limit_for_model_with_provider(resolved, provider_hint).or_else(|| {
        crate::alphacode_provider_metadata::free_pool::free_model_context_limit(resolved)
    })
}

fn compute_session_cost_usd(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> Option<f64> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    let resolved =
        crate::alphacode_app_core::agent::free_pool_rotation::resolve_free_pool_model_selection(
            trimmed,
        )
        .unwrap_or(trimmed);
    let usage = crate::usage_ledger::ModelUsage {
        requests: 1,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
    };
    crate::usage_ledger::estimate_cost_usd(resolved, &usage)
}

impl Bridge {
    async fn snapshot(&mut self, selected: Option<&str>) -> Value {
        let visible: HashSet<String> = crate::session::user_session_presence()
            .into_iter()
            .map(|presence| presence.session_id)
            .collect();
        let registry = crate::registry::ServerRegistry::load()
            .await
            .unwrap_or_default();
        let mut sockets: Vec<_> = registry
            .servers
            .values()
            .map(|server| (server.debug_socket.clone(), server.socket.clone()))
            .collect();
        sockets.push((
            crate::server::debug_socket_path(),
            crate::server::socket_path(),
        ));
        sockets.sort();
        sockets.dedup();
        // Only the primary daemon socket is polled for status. Fanning out to
        // every registered socket (up to 16) on each poll multiplied latency for
        // no benefit to the single active workspace the GUI is showing.
        let sessions =
            futures::future::join_all(sockets.into_iter().take(1).map(|(debug, socket)| {
                tokio::time::timeout(Duration::from_millis(400), server_sessions(debug, socket))
            }));
        let workflow = async {
            if !self.workflow_requested {
                return Value::Null;
            }
            match tokio::time::timeout(
                Duration::from_millis(1200),
                self.desktop_output("workflow", selected, None),
            )
            .await
            {
                Ok(Ok(workflow)) => workflow,
                _ => {
                    json!({"available": false, "todos": [], "swarm": [], "swarm_plan": null, "detail": "Work data is unavailable for this chat. It may be saved, disconnected, or still starting."})
                }
            }
        };
        let (results, selected_reply, workflow) =
            tokio::join!(sessions, self.selected_reply(selected), workflow);
        let previous = std::mem::take(&mut self.sessions);
        let mut connected = 0;
        let unavailable = results
            .iter()
            .filter(|result| !matches!(result, Ok(Ok(_))))
            .count();
        let (
            own,
            owned_busy,
            owned_completed,
            owned_error,
            live_status_detail,
            owned_session_id,
            input_request,
            reply_preview,
            conversation_bytes,
            live_reply,
            live_replies,
            owned_turn_seq,
            owned_snapshot_seq,
            client_prompt_id,
            last_context_tokens,
            tokens_per_sec,
            session_input_tokens,
            session_output_tokens,
            session_cache_read_tokens,
            session_cache_creation_tokens,
            live_thinking,
            live_tools,
            side_pane_images,
            generated_images,
        ) = {
            let owned = self.owned.lock().unwrap_or_else(|error| error.into_inner());
            for sessions in results
                .into_iter()
                .filter_map(|result| result.ok().and_then(Result::ok))
            {
                connected += 1;
                for session in sessions {
                    if visible.contains(&session.id)
                        && owned.session_id.as_ref() != Some(&session.id)
                    {
                        self.sessions.insert(session.id.clone(), session);
                    }
                }
            }
            if unavailable > 0 {
                for (id, mut session) in previous {
                    if visible.contains(&id) && !self.sessions.contains_key(&id) {
                        session.state = "offline".to_string();
                        session.detail =
                            "Reconnecting to this session; its current activity is unknown"
                                .to_string();
                        self.sessions.insert(id, session);
                    }
                }
            }
            let own = CompanionSession {
                id: OWN_CHAT.to_string(),
                title: owned
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| "AlphaCode chat".to_string()),
                state: if owned.error.is_some() || owned.input_request.is_some() {
                    "attention"
                } else if owned.busy {
                    "working"
                } else {
                    "ready"
                }
                .to_string(),
                detail: display_text(
                    owned
                        .error
                        .as_deref()
                        .unwrap_or(if owned.detail.is_empty() {
                            "Start a background chat here. Your terminal can stay closed."
                        } else {
                            &owned.detail
                        }),
                    240,
                ),
                working_dir: owned.working_dir.clone(),
                saved: owned.saved,
                socket: None,
            };
            let live_reply = owned.reply.clone();
            let live_replies = owned.visible_reply_segments();
            let turn_seq = owned.turn_seq;
            let reply_preview =
                display_text_tail_joined(&owned.transcript, &live_reply, MAX_REPLY_BYTES);
            let conversation_bytes = owned
                .transcript
                .len()
                .saturating_add(live_reply.len())
                .min(MAX_REPLY_BYTES);
            (
                own,
                owned.busy,
                !owned.busy && owned.detail == turn_state::RESPONSE_READY,
                owned.error.clone(),
                owned.live_status_detail.clone(),
                owned.session_id.clone(),
                owned.input_request.clone(),
                reply_preview,
                conversation_bytes,
                live_reply,
                live_replies,
                turn_seq,
                OWNED_SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed),
                owned.client_prompt_id.clone(),
                owned.last_context_tokens,
                owned.tokens_per_sec,
                owned.session_input_tokens,
                owned.session_output_tokens,
                owned.session_cache_read_tokens,
                owned.session_cache_creation_tokens,
                owned.live_thinking.clone(),
                owned.live_tools.clone(),
                owned.side_pane_images.clone(),
                owned.generated_images.clone(),
            )
        };

        let mut sessions: Vec<_> = self.sessions.values().cloned().collect();
        sessions.insert(0, own);
        let working = sessions
            .iter()
            .filter(|session| session.state == "working")
            .count();
        let attention = sessions
            .iter()
            .filter(|session| session.state == "attention")
            .count();
        let offline = sessions
            .iter()
            .filter(|session| session.state == "offline")
            .count();
        let dictation_available =
            cfg!(windows) || !crate::config::config().dictation.command.trim().is_empty();
        // Git branch is intentionally NOT resolved here. Spawning `git` on every
        // status poll added latency to the whole GUI. The branch is fetched on
        // demand by the diff/git actions instead.
        let git_branch = String::new();

        // The preview may lose up to three extra bytes at a UTF-8 boundary.
        // A truncated tail cannot stand in for the whole context window.
        let (context_size, context_source) = if last_context_tokens > 0 {
            (last_context_tokens, "observed")
        } else if conversation_bytes == 0 {
            (0, "empty")
        } else if conversation_bytes >= MAX_REPLY_BYTES - 3 {
            (0, "unknown")
        } else {
            (conversation_bytes.div_ceil(4), "estimated")
        };
        let context_max = resolve_context_max(&self.model, &self.provider);
        let session_cost_usd = compute_session_cost_usd(
            &self.model,
            session_input_tokens,
            session_output_tokens,
            session_cache_read_tokens,
            session_cache_creation_tokens,
        );
        let (lifetime_tokens, lifetime_requests) = crate::usage_ledger::totals();

        json!({
            "ok": true,
            "action": "status",
            "sessions": sessions,
            "working": working,
            "attention": attention,
            "offline": offline,
            "connected_servers": connected,
            "reply": reply_preview,
            "live_reply": display_text_tail(&live_reply, MAX_REPLY_BYTES),
            "live_replies": live_replies,
            "owned_turn_seq": owned_turn_seq,
            "owned_snapshot_seq": owned_snapshot_seq,
            "client_prompt_id": client_prompt_id,
            "owned_busy": owned_busy,
            "owned_completed": owned_completed,
            "owned_error": owned_error,
            "live_status_detail": live_status_detail,
            "owned_session_id": owned_session_id,
            "input_request": input_request,
            "selected_session_id": selected,
            "selected_reply": selected_reply,
            "activity": self.activity,
            "dictation_available": dictation_available,
            "workflow": workflow,
            "provider_connection": self.connections.status(),
            "git_branch": git_branch,
            "live_thinking": live_thinking,
            "live_tools": live_tools,
            "side_pane_images": side_pane_images,
            "generated_images": generated_images,
            "tokens_per_sec": tokens_per_sec,
            "context_size": context_size,
            "context_max": context_max,
            "token_metrics": {
                "context_source": context_source,
                "tokens_per_sec": tokens_per_sec,
                "context_size": context_size,
                "context_max": context_max,
                "input_tokens": session_input_tokens,
                "output_tokens": session_output_tokens,
                "cache_read_tokens": session_cache_read_tokens,
                "cache_creation_tokens": session_cache_creation_tokens,
                "session_cost_usd": session_cost_usd,
                "lifetime_tokens": lifetime_tokens,
                "lifetime_requests": lifetime_requests,
            }
        })
    }
}

pub(crate) async fn run_bridge(once: bool) -> Result<()> {
    if once {
        println!("{}", Bridge::default().snapshot(None).await);
        return Ok(());
    }
    start_desktop_stop_hotkey();
    let mut state = Bridge::with_saved_state();
    let notify = Arc::new(Notify::new());
    state
        .owned
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .live_notify = Some(Arc::clone(&notify));
    let (owned_tx, owned_rx) = watch::channel(Arc::clone(&state.owned));
    state.owned_watch = Some(owned_tx);
    state.ensure_owned_chat();
    let live_sessions = Arc::new(Mutex::new(BTreeMap::<String, CompanionSession>::new()));
    let (out_tx, mut out_rx) = mpsc::channel::<Value>(BRIDGE_OUTPUT_QUEUE_CAPACITY);
    let capability_owned = owned_rx.clone();
    let model_owned = owned_rx.clone();
    let live_tx = out_tx.clone();
    let live_snapshot_delta = Arc::clone(&state.snapshot_delta);
    let live_handle = tokio::spawn(async move {
        loop {
            notify.notified().await;
            // Batch small token deltas. This only wakes during active turns and
            // never waits for status, file, or workflow requests.
            // 10 Hz coalesce: at 25 Hz a tool-heavy turn rebuilt and
            // serialized a full snapshot (~190 KiB typical, ~2 MiB
            // worst) 25x/s under the ingestion lock. 100 ms is still
            // well under human perception for streamed text.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let snapshot = owned_rx
                .borrow()
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .live_update();
            // Delta-encode against the last live snapshot sent (full
            // frame on first connect / after a resync / for legacy
            // clients). The 10 Hz coalesce above is unchanged.
            let snapshot = live_snapshot_delta
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .encode_live(snapshot);
            if live_tx.send(snapshot).await.is_err() {
                break;
            }
        }
    });
    let writer_handle = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(response) = out_rx.recv().await {
            if let Ok(mut encoded) = serde_json::to_vec(&response) {
                encoded.push(b'\n');
                if stdout.write_all(&encoded).await.is_err() {
                    break;
                }
                if stdout.flush().await.is_err() {
                    break;
                }
            }
        }
    });

    // Catalog discovery touches the daemon and disk. Keep it off the prompt
    // queue so opening the GUI or switching workspaces cannot delay a send.
    let (capability_tx, mut capability_rx) =
        watch::channel::<Option<(Option<String>, Option<String>)>>(None);
    let capability_output = out_tx.clone();
    let capability_sessions = Arc::clone(&live_sessions);
    let capability_handle = tokio::spawn(async move {
        while capability_rx.changed().await.is_ok() {
            let Some((session_id, request_id)) = capability_rx.borrow_and_update().clone() else {
                continue;
            };
            let context = Bridge {
                owned: Arc::clone(&*capability_owned.borrow()),
                sessions: capability_sessions
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clone(),
                ..Bridge::default()
            };
            let mut response = context.runtime_capabilities(session_id.as_deref()).await;
            response["selected_session_id"] = json!(session_id);
            if let Some(id) = request_id {
                response["request_id"] = json!(id);
            }
            if capability_output.send(response).await.is_err() {
                break;
            }
        }
    });

    // Model discovery can touch slow provider catalogs. Coalesce status probes
    // independently so neither session discovery nor prompt delivery waits on it.
    let (model_tx, mut model_rx) = watch::channel::<Option<(Option<String>, Option<String>)>>(None);
    let model_output = out_tx.clone();
    let model_sessions = Arc::clone(&live_sessions);
    // The worker only needs these three display fields. Keeping the full JSON
    // response here duplicated the potentially large model catalog on every
    // refresh and made each status request traverse that JSON under the lock.
    let model_cache = Arc::new(Mutex::new(None::<(Option<String>, String, String, String)>));
    let model_cache_worker = Arc::clone(&model_cache);
    let model_handle = tokio::spawn(async move {
        let mut context = Bridge::default();
        while model_rx.changed().await.is_ok() {
            let Some((selected, request_id)) = model_rx.borrow_and_update().clone() else {
                continue;
            };
            if !Arc::ptr_eq(&context.owned, &*model_owned.borrow()) {
                context = Bridge::default();
            }
            context.owned = Arc::clone(&*model_owned.borrow());
            context.sessions = model_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            context.refresh_runtime_context(selected.as_deref()).await;
            *model_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                selected.clone(),
                context.model.clone(),
                context.provider.clone(),
                context.effort.clone(),
            ));
            let response = json!({
                "action": "model_catalog", "status_request_id": request_id,
                "selected_session_id": selected,
                "model": context.model, "provider": context.provider,
                "effort": context.effort, "efforts": context.efforts,
                "models": context.models,
                "model_options": context.model_options,
                "model_catalog_available": context.model_catalog_available_value(),
            });
            if model_output.send(response).await.is_err() {
                break;
            }
        }
    });

    let (history_tx, mut history_rx) = watch::channel::<Option<(u32, Option<String>)>>(None);
    let history_output = out_tx.clone();
    let history_handle = tokio::spawn(async move {
        while history_rx.changed().await.is_ok() {
            let Some((limit, request_id)) = history_rx.borrow_and_update().clone() else {
                continue;
            };
            let mut context = Bridge::with_saved_state();
            let request = BridgeRequest {
                action: "sessions".into(),
                limit: Some(limit),
                ..Default::default()
            };
            let mut response = context.handle_bridge_request(request).await;
            if let Some(id) = request_id {
                response["request_id"] = json!(id);
            }
            if history_output.send(response).await.is_err() {
                break;
            }
        }
    });

    // General bridge actions run serially. Bound queued requests so a burst of
    // large payloads cannot grow memory without limit while one action waits
    // on disk or a daemon; the stdin loop naturally backpressures the sender.
    let (work_tx, mut work_rx) =
        mpsc::channel::<(BridgeRequest, Option<String>)>(BRIDGE_WORK_QUEUE_CAPACITY);
    let out_tx_worker = out_tx.clone();
    let live_sessions_worker = Arc::clone(&live_sessions);
    let worker_handle = tokio::spawn(async move {
        while let Some((request, req_id_echo)) = work_rx.recv().await {
            if request.action == "status" {
                model_tx.send_replace(Some((request.session_id.clone(), req_id_echo.clone())));
            }
            if let Some((selected_session_id, model, provider, effort)) = model_cache_worker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                && selected_session_id.as_deref() == request.session_id.as_deref()
            {
                state.model.clone_from(model);
                state.provider.clone_from(provider);
                state.effort.clone_from(effort);
            }
            let refresh_sessions = matches!(
                request.action.as_str(),
                "status" | "resume_chat" | "reconnect"
            );
            let mut response = state.handle_bridge_request(request).await;
            if refresh_sessions {
                let mut live = live_sessions_worker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                live.clone_from(&state.sessions);
            }
            if let Some(req_id) = req_id_echo
                && response.is_object()
                && response.get("request_id").is_none()
            {
                response["request_id"] = json!(req_id);
            }
            if out_tx_worker.send(response).await.is_err() {
                break;
            }
        }
    });

    let mut input = BufReader::new(tokio::io::stdin());
    let mut folder_picker: Option<tokio::task::JoinHandle<()>> = None;
    let stored_transcript_slots = Arc::new(Semaphore::new(STORED_TRANSCRIPT_CONCURRENCY));
    while let Some(line) = read_bridge_line(&mut input).await? {
        let line = match line {
            Ok(line) => line,
            Err(()) => {
                if out_tx
                    .send(json!({
                        "ok": false,
                        "error": format!(
                            "Bridge request exceeds the {} MiB input limit",
                            MAX_BRIDGE_INPUT_LINE_BYTES / (1024 * 1024)
                        )
                    }))
                    .await
                    .is_err()
                {
                    break;
                }
                continue;
            }
        };
        let parsed = serde_json::from_slice::<BridgeRequest>(&line);
        let req_id_echo = parsed
            .as_ref()
            .ok()
            .and_then(|r| r.request_id.clone())
            .filter(|id| !id.trim().is_empty());
        match parsed {
            Ok(request) if request.action == "pick_folder" => {
                if folder_picker
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
                {
                    let _ = out_tx
                        .send(json!({
                            "ok": false,
                            "action": "pick_folder",
                            "request_id": req_id_echo,
                            "error": "The folder picker is already open"
                        }))
                        .await;
                    continue;
                }
                let output = out_tx.clone();
                let initial_dir = request.working_dir.clone();
                folder_picker = Some(tokio::spawn(async move {
                    let mut response = pick_folder(initial_dir).await;
                    if let Some(id) = req_id_echo {
                        response["request_id"] = json!(id);
                    }
                    let _ = output.send(response).await;
                }));
            }
            Ok(request) if request.action == "sessions" => {
                history_tx.send_replace(Some((request.limit.unwrap_or(400), req_id_echo)));
            }
            Ok(request) if request.action == "capabilities" => {
                capability_tx.send_replace(Some((request.session_id, req_id_echo)));
            }
            Ok(request) if request.action == "desktop_emergency_stop" => {
                // This control path bypasses the serial work queue so it can
                // interrupt a desktop action that is currently occupying it.
                crate::alphacode_app_core::tool::desktop::emergency_stop_desktop();
                let mut response = json!({
                    "ok": true,
                    "action": "desktop_emergency_stop",
                    "message": "Desktop control stopped and held input released."
                });
                if let Some(req_id) = req_id_echo {
                    response["request_id"] = json!(req_id);
                }
                if out_tx.send(response).await.is_err() {
                    break;
                }
            }
            Ok(request) if request.action == "desktop_watch_stop" => {
                // Read-only watch can be cancelled without latching the global
                // desktop emergency stop used for actions that send input.
                let watch_id = request
                    .args
                    .as_ref()
                    .and_then(|args| args.get("watch_id"))
                    .and_then(serde_json::Value::as_u64);
                let mut response = if let Some(watch_id) = watch_id.filter(|id| *id != 0) {
                    crate::alphacode_app_core::tool::desktop::stop_desktop_watch(watch_id);
                    json!({
                        "ok": true,
                        "action": "desktop_watch_stop",
                        "message": "Desktop watch stopped."
                    })
                } else {
                    json!({
                        "ok": false,
                        "action": "desktop_watch_stop",
                        "error": "A valid watch ID is required to stop desktop monitoring."
                    })
                };
                if let Some(req_id) = req_id_echo {
                    response["request_id"] = json!(req_id);
                }
                if out_tx.send(response).await.is_err() {
                    break;
                }
            }
            Ok(request)
                if request.action == "transcript"
                    && request
                        .session_id
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|id| {
                            id != OWN_CHAT
                                && is_safe_session_id(id)
                                && !live_sessions
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .contains_key(id)
                                && crate::session::session_exists(id)
                        }) =>
            {
                // Load stored session transcript immediately from disk without
                // waiting behind `resume_chat` connecting to the daemon.
                let id = request
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                let transcript_permit =
                    Arc::clone(&stored_transcript_slots).acquire_owned().await?;
                let out_tx_fast = out_tx.clone();
                tokio::spawn(async move {
                    let _transcript_permit = transcript_permit;
                    let mut response = load_stored_transcript_response(&id).await;
                    if let Some(req_id) = req_id_echo
                        && response.is_object()
                        && response.get("request_id").is_none()
                    {
                        response["request_id"] = json!(req_id);
                    }
                    let _ = out_tx_fast.send(response).await;
                });
            }
            Ok(request) => {
                if work_tx.send((request, req_id_echo)).await.is_err() {
                    break;
                }
            }
            Err(_) => {
                let mut response =
                    json!({"ok": false, "error": "Unknown or unsupported bridge action"});
                if let Some(req_id) = req_id_echo {
                    response["request_id"] = json!(req_id);
                }
                if out_tx.send(response).await.is_err() {
                    break;
                }
            }
        }
    }
    drop(work_tx);
    let _ = worker_handle.await;
    if let Some(task) = folder_picker {
        task.abort();
        let _ = task.await;
    }
    live_handle.abort();
    capability_handle.abort();
    model_handle.abort();
    history_handle.abort();
    let _ = live_handle.await;
    let _ = capability_handle.await;
    let _ = model_handle.await;
    let _ = history_handle.await;
    drop(out_tx);
    let _ = writer_handle.await;
    Ok(())
}

/// Register a narrow Windows system hotkey for stopping desktop input. This
/// uses RegisterHotKey, which receives one declared chord and never observes
/// arbitrary keyboard input.
#[cfg(target_os = "windows")]
fn start_desktop_stop_hotkey() {
    use std::sync::atomic::Ordering;

    const HOTKEY_ID: usize = 0xAC51;
    if DESKTOP_STOP_HOTKEY_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let spawn = std::thread::Builder::new()
        .name("alphacode-desktop-stop-hotkey".to_string())
        .spawn(|| unsafe {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, VK_F12,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

            if RegisterHotKey(
                std::ptr::null_mut(),
                HOTKEY_ID as i32,
                MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                VK_F12 as u32,
            ) == 0
            {
                crate::logging::warn(
                    "Could not register Ctrl+Alt+Shift+F12 desktop emergency stop; the chord may already be in use.",
                );
                return;
            }

            crate::logging::info(
                "Desktop emergency stop hotkey ready: Ctrl+Alt+Shift+F12.",
            );
            let mut message: MSG = std::mem::zeroed();
            loop {
                let result = GetMessageW(&mut message, std::ptr::null_mut(), 0, 0);
                if result <= 0 {
                    break;
                }
                if message.message == WM_HOTKEY && message.wParam == HOTKEY_ID {
                    crate::alphacode_app_core::tool::desktop::emergency_stop_desktop();
                    crate::logging::warn(
                        "Desktop emergency stop activated from Ctrl+Alt+Shift+F12.",
                    );
                }
            }
        });

    if let Err(error) = spawn {
        DESKTOP_STOP_HOTKEY_STARTED.store(false, Ordering::Release);
        crate::logging::warn(&format!(
            "Could not start the desktop emergency stop hotkey listener: {error}"
        ));
    }
}

#[cfg(not(target_os = "windows"))]
fn start_desktop_stop_hotkey() {}

/// Replace free-pool model ids with the product display name.
///
/// The AlphaCloud gateway is an internal implementation detail. A user picked
/// "AlphaCloud"; which upstream concrete id happened to serve the turn — or
/// appears in the picker — is ours to hide, not theirs to reason about. The TUI
/// applies the same mapping through `free_pool_display_name`; this keeps the
/// desktop snapshot consistent so no internal gateway name reaches the GUI.
fn hidden_pool_models_to_display_names(models: Vec<String>) -> Vec<String> {
    let mut seen = Vec::<String>::new();
    for model in models {
        let label = crate::alphacode_provider_metadata::internal_model_display_name(&model)
            .or_else(|| {
                crate::alphacode_app_core::agent::free_pool_rotation::free_pool_display_name(&model)
            })
            .map(str::to_string)
            .unwrap_or(model);
        // Collapsing many pool ids onto one product label would otherwise
        // produce duplicate picker rows.
        if !seen.contains(&label) {
            seen.push(label);
        }
    }
    seen
}

mod workspace_state;
use workspace_state::{
    is_program_install_dir, is_user_home_dir, normalize_existing_dir, save_gui_state,
    user_home_dir_or_install,
};

mod session_operations;
use session_operations::{
    build_stored_transcript_json, is_safe_session_id, load_stored_transcript_response,
    server_sessions,
};

mod workspace_files;
use workspace_files::{lexically_normalize_path, pick_folder};

mod uploads;
#[cfg(test)]
use uploads::{UPLOAD_CHUNK_BYTES, save_upload_chunk};

mod chat_lifecycle;
mod gui_dictation;

mod runtime_context;

mod mcp_admin;

mod configuration;

mod slash_commands;

mod owned_events;
use owned_events::{connect_owned_chat, run_owned_chat};

mod requests;

mod snapshot_delta;

#[cfg(test)]
mod tests;

#[cfg(test)]
use owned_events::apply_owned_server_event;

#[cfg(test)]
pub(crate) use session_operations::session_state;

#[cfg(test)]
pub(crate) use workspace_files::write_file_in_workspace;

#[cfg(test)]
pub(crate) use workspace_files::create_file_in_workspace;

#[cfg(test)]
pub(crate) use workspace_files::create_dir_in_workspace;

#[cfg(test)]
pub(crate) use workspace_files::delete_path_in_workspace;

#[cfg(test)]
pub(crate) use workspace_files::rename_path_in_workspace;

#[cfg(test)]
pub(crate) use workspace_files::shell_exec_in_workspace;

#[cfg(test)]
pub(crate) use workspace_files::validate_git_pathspec;

#[cfg(test)]
use workspace_state::resolve_default_startup_working_dir;
