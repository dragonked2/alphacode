use super::DisplayMessageRoleExt;
use super::keybind::{
    CenteredToggleKeys, ModelSwitchKeys, OptionalBinding, ScrollKeys, WorkspaceNavigationKeys,
};
use super::markdown::IncrementalMarkdownRenderer;
use super::stream_buffer::StreamBuffer;
use crate::alphacode_tui::bus::{Bus, BusEvent, LoginCompleted, ToolEvent, ToolStatus};
use crate::alphacode_tui::compaction::CompactionEvent;
use crate::alphacode_tui::config::config;
use crate::alphacode_tui::id;
use crate::alphacode_tui::mcp::McpManager;
use crate::alphacode_tui::message::{
    ContentBlock, Message, Role, StreamEvent, TOOL_OUTPUT_MISSING_TEXT, ToolCall, ToolDefinition,
};
use crate::alphacode_tui::provider::Provider;
use crate::alphacode_tui::runtime_memory_log::RuntimeMemoryLogController;
use crate::alphacode_tui::session::{Session, StoredMessage};
use crate::alphacode_tui::skill::SkillRegistry;
use crate::alphacode_tui::tool::selfdev::ReloadContext;
use crate::alphacode_tui::tool::{Registry, ToolContext};
use crate::alphacode_tui::tui::terminal_events::TerminalEventStream as EventStream;
use crate::alphacode_tui_messages::DisplayMessage;
use anyhow::Result;
use auth::PendingLogin;
use crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use debug::DebugTrace;
use futures::StreamExt;
use helpers::*;
use ratatui::DefaultTerminal;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppRuntimeMode {
    /// Normal product TUI. The client renders state owned by the alphacode server.
    RemoteClient,
    /// Deterministic playback of recorded session/server events. Never calls live providers.
    Replay,
    /// Local in-process harness used by unit tests and transitional UI fixtures only.
    TestHarness,
}

mod auth;
mod auth_account_picker_saved_accounts;
mod catchup;
mod commands;
mod commands_add;
mod commands_colors;
mod commands_copy;
mod commands_dispatch;
mod commands_extensibility;
mod commands_improve;
mod commands_overnight;
mod commands_plan;
mod commands_remote;
mod commands_review;
mod commands_security;
mod commands_theme;
mod conversation_state;
mod copy_selection;
mod debug;
mod dictation;
mod draft_store;
pub(crate) use draft_store::clear_stored_draft_for_session;
mod event_wrappers;
mod handterm_native_scroll;
pub(crate) mod helpers;
mod hotkey_feedback;
pub(crate) mod idle_animation_repaint;
mod idle_heap_release;
mod inline_interactive;
mod input;
mod input_help;
mod local;
mod misc_ui;
mod model_context;
mod navigation;
mod observe;
pub(crate) mod onboarding_flow;
mod onboarding_flow_control;
mod onboarding_repair;
mod onboarding_sim;
mod path_suggest;
mod productivity;
mod prompt_history;
mod remote;
mod remote_notifications;
mod replay;
pub(crate) mod run_shell;
mod runtime_memory;
mod shortcut_hints;
mod split_view;
mod state_ui;
mod state_ui_input_helpers;
pub(crate) use state_ui_input_helpers::{
    registered_command_entries, registered_gui_command_entries,
};
mod state_ui_maintenance;
mod state_ui_messages;
mod state_ui_runtime;
mod state_ui_storage;
mod subscribe_nudge;
mod support;
mod swarm_hint;
pub(super) mod terminal_liveness;
mod terminal_setup_command;
mod todos_view;
mod transcript_search;
mod tui_lifecycle;
mod tui_lifecycle_runtime;
mod tui_state;
mod turn;
mod turn_memory;
mod turn_notify;
mod turn_recovery;
mod turn_resume;
mod ui_prefs;

pub(crate) use self::state_ui_storage::compact_display_messages_for_storage;

pub(crate) fn extract_input_shell_command(input: &str) -> Option<&str> {
    self::input::extract_input_shell_command(input)
}

pub(crate) const COMMAND_SUGGESTION_VISIBLE_LIMIT: usize = 8;

fn active_runtime_provider_key() -> Option<String> {
    std::env::var("ALPHACODE_RUNTIME_PROVIDER")
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
}

const MEMORY_INJECTION_SUPPRESSION_SECS: u64 = 90;

/// Current processing status
#[derive(Clone, Default, Debug)]
pub enum ProcessingStatus {
    #[default]
    Idle,
    /// Sending request to API (with optional connection phase detail)
    Sending,
    /// Connection phase update from transport layer
    Connecting(crate::message::ConnectionPhase),
    /// Model is reasoning/thinking (real-time duration tracking)
    Thinking(Instant),
    /// Receiving streaming response
    Streaming,
    /// Waiting for network connectivity before retrying an interrupted request
    WaitingForNetwork { listener: String },
    /// Executing a tool
    RunningTool(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteStartupPhase {
    StartingServer,
    Connecting,
    LoadingSession,
    WaitingForReload,
    Reconnecting { attempt: u32 },
}

impl RemoteStartupPhase {
    pub(crate) fn header_label(&self) -> String {
        match self {
            Self::StartingServer => "starting server…".to_string(),
            Self::Connecting => "connecting to server…".to_string(),
            Self::LoadingSession => "loading session…".to_string(),
            Self::WaitingForReload => "waiting for reload…".to_string(),
            Self::Reconnecting { attempt } => format!("reconnecting ({attempt})…"),
        }
    }

    pub(crate) fn header_label_with_elapsed(&self, elapsed: Duration) -> String {
        let base = self.header_label();
        if elapsed < Duration::from_secs(1) {
            return base;
        }

        let elapsed_str = if elapsed.as_secs() < 60 {
            format!("{}s", elapsed.as_secs())
        } else {
            format!("{}m {}s", elapsed.as_secs() / 60, elapsed.as_secs() % 60)
        };

        format!("{base} {elapsed_str}")
    }
}

pub(super) fn reload_persisted_background_tasks_note(session_id: &str) -> String {
    crate::tool::selfdev::persisted_background_tasks_note(session_id)
}

impl CommandUsageTracker {
    /// Upper bound on distinct remembered tokens. Tokens that never match a
    /// palette candidate cannot affect ranking, so eviction is invisible in
    /// practice; the cap only stops a pathological session from growing the
    /// map without bound.
    const MAX_TRACKED: usize = 128;
}

/// Accumulated session cost and cached per-model pricing.
///
/// Grouped out of [`App`]. `total_cost` accrues across the session; the cached
/// price fields memoize the active model's pricing so they are re-resolved only
/// when `cached_price_model` no longer matches the current model.
#[derive(Clone, Debug, Default)]
struct CostState {
    // Total cost in USD (for API-key providers)
    total_cost: f32,
    // Cached pricing (input $/1M tokens, output $/1M tokens)
    cached_prompt_price: Option<f32>,
    cached_completion_price: Option<f32>,
    // Cached cache-read pricing ($/1M tokens), when known for the active model.
    cached_cache_read_price: Option<f32>,
    // Model the cached_*_price values were resolved for, so we re-resolve on switch.
    cached_price_model: Option<String>,
}

/// Inert provider used by runtime modes whose output is supplied by another source.
///
/// Remote clients render server events. Replay renders recorded events. Neither mode may call a
/// live provider from the TUI process.
struct InertRuntimeProvider {
    runtime_mode: AppRuntimeMode,
}

impl InertRuntimeProvider {
    fn new(runtime_mode: AppRuntimeMode) -> Self {
        Self { runtime_mode }
    }

    fn provider_label(&self) -> &'static str {
        match self.runtime_mode {
            AppRuntimeMode::RemoteClient => "remote",
            AppRuntimeMode::Replay => "replay",
            AppRuntimeMode::TestHarness => "test-harness",
        }
    }
}

#[async_trait::async_trait]
impl Provider for InertRuntimeProvider {
    fn name(&self) -> &str {
        self.provider_label()
    }
    fn model(&self) -> String {
        "unknown".to_string()
    }

    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _session_id: Option<&str>,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<StreamEvent>> + Send>>> {
        Err(anyhow::anyhow!(
            "{} runtime does not allow live provider completion from the TUI",
            self.provider_label()
        ))
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(InertRuntimeProvider::new(self.runtime_mode))
    }
}

impl App {
    const AUTO_RETRY_BASE_DELAY_SECS: u64 = 2;
    // Transient disconnects are common during long reasoning and streaming
    // turns. Keep retries bounded, but do not abandon a saved task after only
    // three scheduler ticks.
    const AUTO_RETRY_MAX_ATTEMPTS: u8 = 8;

    /// Budget for completion-confidence gate nudges per auto-poke cycle.
    /// Observed live: a session that stopped updating its todos was re-nudged
    /// with the same hidden continuation every ~5 seconds indefinitely, one
    /// full API call per nudge. The counter resets whenever a nudge actually
    /// changes the stored todos (progress) or auto-poke is re-armed.
    const TODO_COMPLETION_GATE_MAX_ATTEMPTS: u8 = 5;
    /// Maximum consecutive pokes without todo progress before giving up.
    /// Prevents infinite loops when the agent says "done" but doesn't
    /// actually complete any todo; progress (an open todo disappearing from
    /// the plan between pokes) resets the count so steadily-shrinking work
    /// is never abandoned mid-flight.
    // A long task may need several continuation turns before a todo changes
    // (for example while inspecting a large repository). The budget is still
    // finite and resets whenever progress is observed.
    const MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS: u8 = 8;
    /// Consecutive guardrail/refusal-stopped turns tolerated before automatic
    /// continuation paths (auto-poke, overnight poke) are stopped. Guardrail
    /// refusals are deterministic for the same request, so re-poking the same
    /// session just burns one refused API call per poke forever (observed
    /// live: refusal + auto-poke alternating every ~7s until interrupted).
    const GUARDRAIL_STOP_MAX_CONSECUTIVE: u8 = 2;
    /// Circuit breaker for credential failures: once this many consecutive
    /// turn errors classify as credential/auth failures, every automatic
    /// resend path (auto-retry, auto-poke, overnight poke, queued follow-ups)
    /// is stopped until auth changes or a turn succeeds. Telemetry showed
    /// runaway sessions logging thousands of 401s at one failed turn per
    /// retry (18k in one session) because retry loops kept resending against
    /// a dead credential.
    const CREDENTIAL_FAILURE_BREAKER_THRESHOLD: u32 = 3;
    const INPUT_UNDO_LIMIT: usize = 128;
    /// Total composer text the undo history may retain.
    ///
    /// `INPUT_UNDO_LIMIT` bounds the *number* of snapshots, but every snapshot
    /// is a full copy of the composer, so a count limit alone does not bound
    /// memory. A single large paste followed by 128 keystrokes would retain 128
    /// copies of that paste: at the 3 MB submit cap that is ~384 MB of undo
    /// history for a single draft, retained for as long as the composer is open.
    ///
    /// Evicting oldest-first under a byte budget keeps ordinary typing (where
    /// snapshots are tens of bytes) at the full 128 levels of history, and caps
    /// the pathological case at a bounded, still-usable amount.
    const INPUT_UNDO_MAX_BYTES: usize = 8 * 1024 * 1024;
    const CLIENT_FOCUS_RECORD_DEBOUNCE: Duration = Duration::from_secs(2);
    const KV_CACHE_OPTIMAL_OK_PCT: u8 = 85;
    const KV_CACHE_MIN_MISSED_TOKENS: u64 = 1_024;
    const KV_CACHE_MAX_MISS_SAMPLES: usize = 12;
}

// The cache-relevant projection lives in `alphacode-message-types` (re-exported
// through `crate::message`) so this local path and the server event path in
// `alphacode-app-core::agent::kv_cache_request_event` hash messages identically.
// If the two projections drift, remote sessions report false
// `harness:_prefix_changed` KV-cache misses.
use crate::alphacode_tui::message::cache_relevant_message_signature;

#[cfg(test)]
mod tests;

#[path = "app/pending_operations.rs"]
mod pending_operations;
use pending_operations::FailedTurnResume;
use pending_operations::FallbackResendPayload;
use pending_operations::LocalRewindUndoSnapshot;
use pending_operations::ModelPickerCache;
use pending_operations::ModelPickerCacheSignature;
use pending_operations::ModelPickerRoutesResult;
pub(super) use pending_operations::PendingCatchupResume;
use pending_operations::PendingFallbackOffer;
use pending_operations::PendingLocalTransfer;
use pending_operations::PendingMergeOffer;
use pending_operations::PendingModelPickerLoad;
use pending_operations::PendingProviderFailover;
pub(super) use pending_operations::PendingReloadReconnectStatus;
use pending_operations::PendingRemoteMessage;
use pending_operations::PendingRemoteRewindNotice;
use pending_operations::PendingSessionPickerLoad;
use pending_operations::PendingSplitPrompt;
use pending_operations::PreparedTransferSession;
pub(super) use pending_operations::RemoteResumeActivity;
pub(super) use pending_operations::SessionPickerMode;
use pending_operations::TurnReasoningTrace;

#[path = "app/cache_types.rs"]
mod cache_types;
use cache_types::ColdCacheWarningTrigger;
use cache_types::KvCacheBaseline;
use cache_types::KvCacheMissReason;
use cache_types::KvCacheMissSample;
pub(in crate::alphacode_tui::tui::app) use cache_types::KvCacheRequestSignature;
use cache_types::KvCacheState;
use cache_types::PendingKvCacheRequest;

#[path = "app/interaction_state.rs"]
mod interaction_state;
use interaction_state::CommandCandidatesCache;
use interaction_state::CommandSuggestionsCache;
use interaction_state::CommandSuggestionsSignature;
use interaction_state::CommandUsageTracker;
pub(super) use interaction_state::CompactedHistoryLazyState;
pub use interaction_state::CopyBadgeFeedback;
pub use interaction_state::CopyBadgeUiState;
use interaction_state::DismissedComposerSuggestion;
pub(super) use interaction_state::HistoryScrollAnchor;
pub(super) use interaction_state::ImproveMode;
pub(super) use interaction_state::MouseScrollTarget;
pub(super) use interaction_state::OvernightAutoPokeFingerprint;
pub(super) use interaction_state::OvernightAutoPokeState;
pub use interaction_state::RunResult;
use interaction_state::SendAction;

#[path = "app/stream_state.rs"]
mod stream_state;
use stream_state::StreamingProgress;
use stream_state::TokenAccounting;

#[path = "app/state.rs"]
mod state;
pub use state::App;

#[path = "app/cache_tracking.rs"]
mod cache_tracking;
