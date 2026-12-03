//! Interaction state.
use super::*;

#[derive(Clone, Default)]
pub struct CopyBadgeUiState {
    pub alt_active: bool,
    pub shift_active: bool,
    pub alt_pulse_until: Option<Instant>,
    pub shift_pulse_until: Option<Instant>,
    pub key_active: Option<(char, Instant)>,
    pub copied_feedback: Option<CopyBadgeFeedback>,
    pub expand_feedback_until: Option<Instant>,
    pub expand_feedback_line: Option<usize>,
}

#[derive(Clone)]
pub struct CopyBadgeFeedback {
    pub key: char,
    pub success: bool,
    pub expires_at: Instant,
}

impl CopyBadgeUiState {
    pub(super) fn pulse_active(expires_at: Option<Instant>, now: Instant) -> bool {
        expires_at.is_some_and(|expires_at| expires_at > now)
    }
}

impl CopyBadgeUiState {
    pub(crate) fn alt_is_active(&self, now: Instant) -> bool {
        self.alt_active || Self::pulse_active(self.alt_pulse_until, now)
    }
}

impl CopyBadgeUiState {
    pub(crate) fn shift_is_active(&self, now: Instant) -> bool {
        self.alt_is_active(now)
            && (self.shift_active || Self::pulse_active(self.shift_pulse_until, now))
    }
}

impl CopyBadgeUiState {
    pub(crate) fn key_is_active(&self, key: char, now: Instant) -> bool {
        self.shift_is_active(now)
            && self
                .key_active
                .as_ref()
                .map(|(active_key, expires_at)| {
                    active_key.eq_ignore_ascii_case(&key) && *expires_at > now
                })
                .unwrap_or(false)
    }
}

impl CopyBadgeUiState {
    pub(crate) fn feedback_for_key(&self, key: char, now: Instant) -> Option<bool> {
        self.copied_feedback.as_ref().and_then(|feedback| {
            if feedback.key.eq_ignore_ascii_case(&key) && feedback.expires_at > now {
                Some(feedback.success)
            } else {
                None
            }
        })
    }
}

impl CopyBadgeUiState {
    pub(crate) fn expand_feedback_is_active(&self, now: Instant) -> bool {
        self.expand_feedback_until
            .is_some_and(|expires_at| expires_at > now)
    }
}

/// Result from running the TUI
#[derive(Debug, Default)]
pub struct RunResult {
    /// Session ID to reload (hot-reload, no rebuild)
    pub reload_session: Option<String>,
    /// Session ID to rebuild (full git pull + cargo build + tests)
    pub rebuild_session: Option<String>,
    /// Session ID to update (download from GitHub releases and reload)
    pub update_session: Option<String>,
    /// Session ID to restart (exec into current binary, no build)
    pub restart_session: Option<String>,
    /// Exit code to use (for canary wrapper communication)
    pub exit_code: Option<i32>,
    /// The session ID that was active (for resume hints on exit)
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SendAction {
    Submit,
    Interleave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) enum ImproveMode {
    ImproveRun,
    ImprovePlan,
    RefactorRun,
    RefactorPlan,
}

impl ImproveMode {
    pub(in crate::alphacode_tui::tui) fn status_label(self) -> &'static str {
        match self {
            Self::ImproveRun => "active improvement loop",
            Self::ImprovePlan => "improvement plan-only",
            Self::RefactorRun => "active refactor loop",
            Self::RefactorPlan => "refactor plan-only",
        }
    }
}

impl ImproveMode {
    pub(in crate::alphacode_tui::tui) fn is_improve(self) -> bool {
        matches!(self, Self::ImproveRun | Self::ImprovePlan)
    }
}

impl ImproveMode {
    pub(in crate::alphacode_tui::tui) fn is_refactor(self) -> bool {
        matches!(self, Self::RefactorRun | Self::RefactorPlan)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) enum MouseScrollTarget {
    Chat,
    SidePane,
    HelpOverlay,
    ChangelogOverlay,
    ModelStatusOverlay,
    /// The right-hand preview pane of the /resume session picker overlay.
    SessionPickerPreview,
}

#[derive(Debug, Clone, Default)]
pub(in crate::alphacode_tui::tui) struct CompactedHistoryLazyState {
    pub total_messages: usize,
    pub visible_messages: usize,
    pub remaining_messages: usize,
    /// Number of user prompts hidden before the first visible message. Used to
    /// keep prompt numbers absolute when older history is truncated.
    pub hidden_user_prompts: usize,
    pub pending_request_visible: Option<usize>,
}

/// Pending viewport anchor used to keep the chat stable when older compacted
/// history is loaded in. Older messages are prepended above the current view,
/// which would otherwise teleport the reader to the new absolute top. We instead
/// remember the reader's distance from the bottom (which is invariant under a
/// top-side prepend) and let the next render resolve it into an absolute offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) struct HistoryScrollAnchor {
    /// Wrapped lines between the top of the viewport and the bottom of the
    /// transcript at the moment the load was requested. Invariant across the
    /// prepend, so `new_total - lines_from_bottom` reproduces the same view.
    pub lines_from_bottom: usize,
    /// Total wrapped line count of the frame this anchor was captured from. Used
    /// to detect when a frame with the newly-loaded content has rendered (its
    /// total differs), so the anchor can be reconciled into `scroll_offset`.
    pub base_total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui) struct OvernightAutoPokeFingerprint {
    pub run_id: String,
    pub status: String,
    pub last_activity_at: String,
    pub events_len: usize,
    pub task_total: usize,
    pub task_completed: usize,
    pub task_active: usize,
    pub task_blocked: usize,
    pub task_validated: usize,
    pub session_message_count: usize,
    pub review_notes_mtime: Option<u64>,
    pub validation_files: usize,
}

#[derive(Debug, Clone)]
pub(in crate::alphacode_tui::tui) struct OvernightAutoPokeState {
    pub run_id: String,
    pub last_fingerprint: OvernightAutoPokeFingerprint,
    pub stalled_turns: u8,
    pub error_turns: u8,
    pub total_pokes_sent: u16,
    pub diagnostic_sent: bool,
    pub morning_report_poked: bool,
    pub final_wrap_poked: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CommandCandidatesCache {
    pub(super) candidates: Vec<(String, &'static str)>,
}

/// Memoized result of [`App::command_suggestions`] for one exact input buffer.
///
/// The suggestion list is read up to eight times per rendered frame (input
/// box, hint line, shell-mode routing, key handling, debug capture). Each
/// uncached call re-ranks ~120 registered commands plus skills, allocating a
/// lowercased `String` per candidate, and some prefixes (`/goals show `) hit
/// the disk. Caching on the exact input plus the small amount of state that
/// can change the answer collapses that to one computation per distinct
/// input.
#[derive(Clone, Debug)]
pub(super) struct CommandSuggestionsCache {
    /// Exact (untrimmed) input buffer the suggestions were computed from.
    pub(super) input: String,
    /// Guard state that changes the answer independently of `input`, so a
    /// stale entry can never outlive a prompt/picker transition.
    pub(super) signature: CommandSuggestionsSignature,
    /// Frame epoch the entry was built in. The suggestion list also depends on
    /// mutable session data (rewind target count, model catalogs, skills,
    /// goals on disk) that is impractical to enumerate in a signature, so the
    /// memo is deliberately scoped to a single frame: it collapses the ~8
    /// reads per frame into one computation and never survives into the next.
    pub(super) epoch: u64,
    pub(super) suggestions: Vec<(String, &'static str)>,
}

pub(super) enum DismissedComposerSuggestion {
    Command(String),
    Mention(crate::alphacode_tui::tui::app::path_suggest::MentionToken),
}

/// Non-input state that [`App::command_suggestions`] branches on before it
/// ever consults the input buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CommandSuggestionsSignature {
    pub(super) pending_login: bool,
    pub(super) pending_account_input: bool,
    pub(super) pending_ssh_remote_name: bool,
    /// `Some(kind)` while an inline picker preview is open, which suppresses
    /// the textual suggestion list for the matching command.
    pub(super) inline_preview_kind: Option<crate::alphacode_tui::tui::PickerKind>,
}

/// In-memory recency/frequency memory for slash commands.
///
/// [`App::rank_suggestions`] uses it as a tiebreak so the command palette
/// surfaces the commands a user actually runs instead of falling back to
/// length/alphabetical order. Only the first token of an executed input line
/// is recorded, so `/rewind 3` credits `/rewind`. State is per-session:
/// nothing is persisted, so rankings start empty on every launch.
#[derive(Clone, Debug, Default)]
pub(super) struct CommandUsageTracker {
    pub(super) next_seq: u64,
    pub(super) usage: HashMap<String, CommandUsage>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct CommandUsage {
    pub(super) uses: u32,
    pub(super) last_seq: u64,
}

impl CommandUsageTracker {
    /// Record one executed input line so its first token is favoured later.
    pub(super) fn record_line(&mut self, trimmed: &str) {
        let Some(name) = trimmed.split_whitespace().next() else {
            return;
        };
        if !name.starts_with('/') {
            return;
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        let entry = self.usage.entry(name.to_string()).or_insert(CommandUsage {
            uses: 0,
            last_seq: 0,
        });
        entry.uses = entry.uses.saturating_add(1);
        entry.last_seq = self.next_seq;
        if self.usage.len() > Self::MAX_TRACKED
            && let Some(oldest) = self
                .usage
                .iter()
                .min_by_key(|(_, usage)| usage.last_seq)
                .map(|(name, _)| name.clone())
        {
            self.usage.remove(&oldest);
        }
    }
}

impl CommandUsageTracker {
    /// Ranking weight for a candidate. `None` means "never used" and sorts
    /// last; otherwise the more recent use wins and the use count breaks ties
    /// (the pair is compared together, newest wins first).
    pub(super) fn rank(&self, candidate: &str) -> Option<(u64, u32)> {
        let name = candidate.split_whitespace().next()?;
        self.usage
            .get(name)
            .map(|usage| (usage.last_seq, usage.uses))
    }
}
