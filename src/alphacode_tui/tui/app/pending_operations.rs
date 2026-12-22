//! Pending operations.
use super::*;

#[derive(Debug, Clone)]
pub(super) struct PendingRemoteMessage {
    pub(super) content: String,
    pub(super) images: Vec<(String, String)>,
    pub(super) is_system: bool,
    pub(super) system_reminder: Option<String>,
    pub(super) auto_retry: bool,
    pub(super) retry_attempts: u8,
    pub(super) retry_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub(super) struct PendingSplitPrompt {
    pub(super) content: String,
    pub(super) images: Vec<(String, String)>,
}

pub(super) struct PendingLocalTransfer {
    pub(super) receiver: mpsc::Receiver<anyhow::Result<PreparedTransferSession>>,
}

/// A reasoning trace anchored in the transcript during the current turn
/// (`current` display mode). `wrapped_lines_at_anchor` snapshots the
/// transcript's total wrapped-line count when the trace anchored; once the
/// transcript grows a viewport past that point the trace is provably above
/// the tail-following viewport and can be removed with zero visible motion.
#[derive(Debug, Clone, Copy)]
pub(super) struct TurnReasoningTrace {
    pub(super) display_index: usize,
    pub(super) wrapped_lines_at_anchor: usize,
}

#[derive(Debug, Clone)]
pub(super) struct LocalRewindUndoSnapshot {
    pub(super) messages: Vec<StoredMessage>,
    pub(super) provider_session_id: Option<String>,
    pub(super) session_provider_session_id: Option<String>,
    pub(super) visible_message_count: usize,
    /// Todo state captured at the rewind point, restored by `/rewind undo`
    /// alongside the messages. Forward rewind rollback of todo state lives
    /// in the agent's per-turn snapshot history (server/remote path); the
    /// local path has no per-turn history, so it captures at rewind time.
    pub(super) todo_state: Option<crate::todo::SessionTodoState>,
}

#[derive(Debug, Clone)]
pub(super) struct PendingRemoteRewindNotice {
    pub(super) undo: bool,
    pub(super) message_index: Option<usize>,
    pub(super) changed_messages: usize,
}

pub(super) struct PendingSessionPickerLoad {
    pub(super) receiver: mpsc::Receiver<
        anyhow::Result<(
            Vec<super::super::session_picker::ServerGroup>,
            Vec<super::super::session_picker::SessionInfo>,
        )>,
    >,
}

pub(super) struct PendingModelPickerLoad {
    pub(super) request_id: u64,
    pub(super) signature: ModelPickerCacheSignature,
    pub(super) picker_started: Instant,
    pub(super) agent_picker: Option<PendingAgentModelPicker>,
    pub(super) receiver: mpsc::Receiver<anyhow::Result<ModelPickerRoutesResult>>,
}

pub(super) struct PendingAgentModelPicker {
    pub(super) target: crate::alphacode_tui::tui::AgentModelTarget,
    pub(super) configured: Option<String>,
    pub(super) inherit_summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelPickerCacheSignature {
    pub(super) is_remote: bool,
    pub(super) provider_name: String,
    pub(super) current_model: String,
    pub(super) config_default_model: Option<String>,
    pub(super) config_default_provider: Option<String>,
    pub(super) reasoning_effort: Option<String>,
    pub(super) available_efforts: Vec<String>,
    pub(super) simplified_model_picker: bool,
    pub(super) catalog_revision: u64,
    pub(super) remote_provider_name: Option<String>,
    pub(super) remote_available_len: usize,
    pub(super) remote_available_first: Option<String>,
    pub(super) remote_available_last: Option<String>,
    pub(super) remote_routes_len: usize,
    pub(super) remote_routes_first: Option<String>,
    pub(super) remote_routes_last: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct ModelPickerCache {
    pub(super) created_at: std::time::Instant,
    pub(super) signature: ModelPickerCacheSignature,
    pub(super) entries: Vec<super::super::PickerEntry>,
    pub(super) route_count: usize,
    pub(super) model_count: usize,
}

pub(super) struct ModelPickerRoutesResult {
    pub(super) routes: Vec<crate::provider::ModelRoute>,
    pub(super) routes_ms: u128,
    /// Picker entries already built from `routes` on the background loader
    /// thread, so installing a completed load does not repeat the grouping,
    /// sorting, and preference-store reads on the UI thread. `None` only if
    /// a loader ever delivers routes without building entries.
    pub(super) built: Option<BuiltModelPicker>,
}

/// Output of the pure model-picker entry build (see
/// `inline_interactive::model_picker::build_model_picker_entries`). Carries
/// everything the install step needs so it never has to rescan the routes.
pub(super) struct BuiltModelPicker {
    pub(super) entries: Vec<super::super::PickerEntry>,
    /// Routes after picker-boundary filtering, returned to the caller (the
    /// remote path stores them back as its route catalog).
    pub(super) routes: Vec<crate::provider::ModelRoute>,
    pub(super) model_count: usize,
    pub(super) available_entries: usize,
    pub(super) per_provider: String,
    pub(super) grouping_ms: u128,
    pub(super) timestamp_ms: u128,
    pub(super) entries_ms: u128,
}

#[derive(Debug, Clone)]
pub(super) struct PreparedTransferSession {
    pub(super) session_id: String,
    pub(super) session_name: String,
}

#[derive(Debug, Clone)]
pub(super) struct PendingProviderFailover {
    pub(super) prompt: crate::provider::ProviderFailoverPrompt,
    pub(super) deadline: Instant,
}

/// An interactive "switch to the next best model/method and resend" offer shown
/// after a provider turn error (auth failure, broken API key, rate limit, etc.).
///
/// Unlike [`PendingProviderFailover`], this is a manual, keypress-activated
/// affordance and can switch between *auth methods on the same provider* (e.g.
/// fall back from a broken `claude-api` key to a working `claude-oauth` login),
/// which is exactly the case automatic cross-provider failover cannot handle.
#[derive(Debug, Clone)]
pub(super) struct PendingFallbackOffer {
    /// The route selection to apply when the user accepts the offer.
    pub(super) selection: crate::provider::RouteSelection,
    /// Short human label for the target (e.g. "claude-sonnet-4 via OAuth").
    pub(super) target_label: String,
    /// Short label for what just failed (e.g. "Claude via API key").
    pub(super) from_label: String,
    /// Remote sessions only: the failed turn's payload, captured before error
    /// cleanup clears it, so accepting the offer can resend it on the new
    /// route. Local sessions resend via `pending_turn` instead.
    pub(super) remote_resend: Option<FallbackResendPayload>,
}

/// An armed one-key resume for a terminally failed local turn (v1.1.36 P-2).
///
/// The failed turn's transcript — prompt, completed tool outputs, and any
/// preserved partial response — is already persisted in the session, so the
/// resume is an in-place continuation of that same session rather than a
/// resend of the prompt. The session id is recorded so a stale arm can never
/// resume a different session than the one that failed.
#[derive(Debug, Clone)]
pub(super) struct FailedTurnResume {
    pub(super) session_id: String,
}

/// The failed remote turn's payload, held by a [`PendingFallbackOffer`] so a
/// one-keypress accept can resend it after the route switch completes.
#[derive(Debug, Clone)]
pub(super) struct FallbackResendPayload {
    /// Expanded message content that was sent to the server.
    pub(super) content: String,
    /// Inline image attachments that accompanied the message.
    pub(super) images: Vec<(String, String)>,
    /// Whether the failed send was a system continuation (poke/reminder).
    pub(super) is_system: bool,
    /// Whether the failed send was flagged for automatic retries.
    pub(super) auto_retry: bool,
    /// Hidden system reminder that accompanied the message, if any.
    pub(super) system_reminder: Option<String>,
    /// The raw prompt the user typed, when known. Used to de-duplicate the
    /// input box (the error path restores the prompt there) on accept.
    pub(super) raw_input: Option<String>,
    pub(super) pastes: input::PasteBuffer,
}

/// An interactive "let a alphacode agent merge the diverged update for you" offer.
///
/// Surfaced when an update fails because the local checkout and upstream have
/// diverged (a fast-forward pull is impossible). Accepting it spawns a fresh
/// alphacode session, pre-loaded with a prompt to reconcile the branches, instead of
/// silently giving up and continuing on the old version.
#[derive(Debug, Clone)]
pub(super) struct PendingMergeOffer {
    /// Repository whose local/upstream branches diverged, if known. Used as the
    /// spawned agent's working directory and named in its prompt.
    pub(super) repo_dir: Option<std::path::PathBuf>,
    /// The raw update-failure detail, shown to the user and the merge agent.
    pub(super) detail: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) enum SessionPickerMode {
    #[default]
    Resume,
    CatchUp,
    /// Opt-in active sessions manager: the picker scoped to live (open)
    /// sessions, showing which are still working vs ready for input.
    ActiveSessions,
    /// First-run onboarding action picker.
    Onboarding,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) struct PendingCatchupResume {
    pub target_session_id: String,
    pub source_session_id: Option<String>,
    pub queue_position: Option<(usize, usize)>,
    pub show_brief: bool,
}

#[derive(Clone, Debug)]
pub(in crate::alphacode_tui::tui) struct RemoteResumeActivity {
    pub session_id: String,
    pub observed_at: Instant,
    pub current_tool_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) enum PendingReloadReconnectStatus {
    AwaitingHistory { session_id: Option<String> },
}
