//! Background compaction for conversation context management
//!
//! When context reaches 80% of the limit, kicks off background summarization.
//! User continues chatting while summary is generated. When ready, seamlessly
//! swaps in the compacted context.
//!
//! The CompactionManager does NOT store its own copy of messages. Instead,
//! callers pass `&[Message]` references when needed. The manager tracks how
//! many messages from the front have been compacted via `compacted_count`.
//!
//! ## Compaction Modes
//!
//! - **Reactive** (default): compact when context hits a fixed threshold (80%).
//! - **Proactive**: compact early based on predicted EWMA token growth rate.
//! - **Semantic**: compact based on embedding-detected topic shifts and
//!   relevance scoring. Falls back to proactive if embeddings are unavailable.

use crate::message::{ContentBlock, Message, Role};
use crate::provider::Provider;
use crate::provider::openai_request::{
    openai_encrypted_content_fallback_summary, openai_encrypted_content_is_sendable,
};
use anyhow::Result;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;
use tokio::task::JoinHandle;

pub use crate::alphacode_compaction_core::{
    CHARS_PER_TOKEN, COMPACTION_THRESHOLD, CRITICAL_THRESHOLD, CompactionAction, CompactionEvent,
    CompactionStats, DEFAULT_TOKEN_BUDGET, EMBED_MAX_CHARS_PER_MSG, EMBEDDING_HISTORY_WINDOW,
    EMERGENCY_IMAGE_MAX_CHARS, EMERGENCY_TOOL_RESULT_MAX_CHARS, MANUAL_COMPACT_MIN_THRESHOLD,
    MIN_TURNS_TO_KEEP, PAYLOAD_IMAGE_CHAR_BUDGET, RECENT_TURNS_TO_KEEP,
    SEMANTIC_EMBED_CACHE_CAPACITY, SUMMARY_HARD_MAX_CHARS, SUMMARY_MAX_CHARS, SUMMARY_PROMPT,
    SYSTEM_OVERHEAD_TOKENS, Summary, TOKEN_HISTORY_WINDOW, build_compaction_prompt,
    build_emergency_summary_text, compact_generated_summary, compacted_char_count,
    compacted_summary_text_block, content_char_count, effective_context_tokens_from_usage,
    emergency_strip_large_images, emergency_truncate_large_payloads,
    estimate_compaction_tokens_from_chars, estimate_compaction_tokens_from_chars_with_overhead,
    is_request_payload_too_large_error, mean_embedding, message_char_count, safe_compaction_cutoff,
    semantic_cache_key, semantic_goal_text, semantic_message_text, strip_large_images_in_contents,
    summary_char_limit, summary_char_limit_for, summary_payload_char_count,
    summary_prompt_with_budget,
};

const HARD_THRESHOLD_PENDING_WAIT_MS: u64 = 15_000;
const HARD_THRESHOLD_PENDING_POLL_MS: u64 = 50;

/// Minimum wall-clock interval between two compaction attempts.
///
/// Prevents back-to-back ("triple") emergency compactions that waste context
/// and tokens without meaningfully reducing usage. The hard-threshold (>=95%)
/// emergency path bypasses this cooldown.
const COMPACTION_COOLDOWN_MS: u64 = 30_000;

/// Minimum messages a proactive-local compaction must fold away when it
/// cannot reach its post-compaction target anyway.
///
/// When the kept recent tail alone exceeds 75% of the trigger, the cutoff
/// search saturates at `active - RECENT_TURNS_TO_KEEP`, which on a
/// just-over-the-line transcript is 1–2 messages. Re-running that every
/// iteration churns the summary and invalidates caches for almost no
/// token saving; deferring until a meaningful batch has accumulated (the
/// payload budgeter still shortens oversized tool results meanwhile)
/// bounds the churn. A small cutoff that *does* reach the target is
/// always allowed.
const PROACTIVE_LOCAL_MIN_CUTOFF_MESSAGES: usize = 4;

/// Minimum batch a proactive-local compaction must fold away when the
/// kept tail alone exceeds the post-compaction target, before the
/// agent-side gate lets it run (see
/// `CompactionManager::proactive_local_defer_for_min_delta`).
///
/// [`PROACTIVE_LOCAL_MIN_CUTOFF_MESSAGES`] alone still lets a hunt whose
/// recent tail is permanently over target re-compact every cooldown
/// (30s) folding only 4–5 messages: the summary is regenerated and the
/// prompt-cache prefix invalidated for a saving that the very next
/// iterations erase. Requiring a meaningful batch — at least this many
/// folded messages, or [`PROACTIVE_LOCAL_MIN_FOLDED_TOKENS`] folded
/// tokens when the batch is smaller but heavier — bounds that churn.
/// Deferring is safe while it lasts: the request projection excerpts
/// oldest successful tool results first to hold the working set, and
/// the hard-threshold path is never gated by this.
const PROACTIVE_LOCAL_MIN_FOLDED_MESSAGES: usize = 12;
const PROACTIVE_LOCAL_MIN_FOLDED_TOKENS: usize = 16_384;

/// Compaction budget used when the provider reports the "unknown model"
/// sentinel instead of a real context window. Large enough that it never causes
/// needless compaction for models with genuinely big windows, small enough that
/// the 85% proactive threshold is still reachable by a real transcript.
pub const UNKNOWN_CONTEXT_BUDGET: usize = 100_000;

/// Result from background compaction task
struct CompactionResult {
    summary_text: String,
    openai_encrypted_content: Option<String>,
    covers_up_to_turn: usize,
    duration_ms: u64,
    summarized_messages: usize,
}

struct CompactionOutcomeLog<'a> {
    trigger: &'a str,
    pre_tokens: u64,
    post_tokens: u64,
    messages_compacted: usize,
    messages_dropped: Option<usize>,
    duration_ms: u64,
    all_messages: &'a [Message],
}

struct HardThresholdWait {
    waited_ms: u64,
    applied: bool,
    timed_out: bool,
}

/// Rolling character-count estimate for the active (non-compacted) message
/// suffix.
///
/// Token estimation needs the size of the live message tail without rescanning
/// the entire history on every call, so this caches that sum next to a dirty
/// flag. The value and the flag must always move together: previously they were
/// two independent `CompactionManager` fields, and a code path that updated one
/// without the other silently corrupted token accounting. Keeping the raw
/// fields private and forcing every mutation through these named operations
/// makes that class of bug unrepresentable.
#[derive(Debug, Clone, Default)]
struct ActiveCharEstimate {
    chars: usize,
    dirty: bool,
}

impl ActiveCharEstimate {
    /// The currently cached character count. Only trustworthy when not dirty;
    /// readers must consult [`Self::is_dirty`] (and any external invariants)
    /// before relying on it.
    fn value(&self) -> usize {
        self.chars
    }

    /// Whether the cached value is stale and must be recomputed from history.
    fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Mark the cached value stale so the next read recomputes from history.
    fn invalidate(&mut self) {
        self.dirty = true;
    }

    /// Record an exact, freshly computed count as the trusted value.
    fn set_exact(&mut self, chars: usize) {
        self.chars = chars;
        self.dirty = false;
    }

    /// Extend a trusted count by a newly appended message's characters.
    ///
    /// Mirrors the append-only fast path: when the prior value was
    /// accurate the running sum stays trusted. When it was already
    /// dirty the sum is meaningless (stale base plus the new message),
    /// so the flag must stay set until a rescan records an exact value
    /// — clearing it here would promote an undercount to trusted and
    /// silently suppress compaction (e.g. seed-by-count, then the
    /// first appended message).
    fn append_exact(&mut self, chars: usize) {
        self.chars = self.chars.saturating_add(chars);
    }

    /// Reset to zero after a restore/clamp. Stays dirty when there may be active
    /// messages whose characters have not been measured yet.
    fn reset_pending(&mut self, maybe_has_active: bool) {
        self.chars = 0;
        self.dirty = maybe_has_active;
    }
}

/// Manages background compaction of conversation context.
///
/// Does NOT own message data. The caller owns the messages and passes
/// references into methods that need them. After compaction, the manager
/// records `compacted_count` — the number of leading messages that have
/// been summarized and should be skipped when building API payloads.
pub struct CompactionManager {
    /// Number of leading messages that have been compacted into the summary.
    /// When building API messages, skip the first `compacted_count` messages.
    compacted_count: usize,

    /// Active summary (if we've compacted before)
    active_summary: Option<Summary>,

    /// Rolling char estimate for the active (non-compacted) message suffix.
    ///
    /// In the common append-only case this is maintained incrementally, so token
    /// estimation does not need to rescan the entire active history every time.
    /// Bundled with its own dirty flag so the value and staleness can never
    /// drift apart (see [`ActiveCharEstimate`]).
    active_chars: ActiveCharEstimate,

    /// Background compaction task handle
    pending_task: Option<JoinHandle<Result<CompactionResult>>>,

    /// User-facing trigger label for the currently running background compaction.
    pending_trigger: Option<String>,

    /// Turn index (relative to uncompacted messages) where pending compaction will cut off
    pending_cutoff: usize,

    /// Total turns seen (for tracking)
    total_turns: usize,

    /// When true, session restore/reseed has just loaded old history and
    /// compaction must stay disabled until a genuinely new message is added.
    suppress_compaction_until_new_message: bool,

    /// Token budget
    token_budget: usize,

    /// Absolute soft-compaction trigger for the active model, when it
    /// carries one. Models whose window is mostly headroom (the automatic
    /// free route: a 2M window with a 256k working-set limit) compact when
    /// usage passes this count instead of waiting for the percentage rule
    /// to fire near the top of the window. `None` keeps the percentage rule.
    compaction_trigger_tokens: Option<usize>,

    /// Measured system prompt + tool-schema tokens for the active request.
    /// `None` uses the conservative shared estimate until the first request is
    /// assembled; the agent refreshes this before each provider call.
    prompt_overhead_tokens: Option<usize>,

    /// Provider-reported input token usage from the latest request.
    /// Used to trigger compaction with real token counts instead of only heuristics.
    observed_input_tokens: Option<u64>,

    /// Whether messages were added after `observed_input_tokens` was
    /// reported. A fresh observation describes the current transcript and
    /// may cap the char estimate; a stale one describes a shorter
    /// transcript, so letting it cap the estimate after a huge tool
    /// result lands suppresses proactive compaction until the provider
    /// rejects the request for exceeding the context limit.
    messages_added_since_observed: bool,

    /// Last compaction event (if any)
    last_compaction: Option<CompactionEvent>,

    /// Wall-clock time of the last completed compaction (for cooldown gating).
    last_compaction_at: Option<Instant>,

    /// The `last_compaction_at` value whose cooldown skip was already
    /// logged, so the per-iteration cooldown gate logs once per cooldown
    /// window instead of once per turn-loop iteration.
    cooldown_skip_logged_for: Option<Instant>,

    // ── Mode & strategy ────────────────────────────────────────────────────
    /// Active compaction mode (set from config at construction)
    mode: crate::config::CompactionMode,

    /// Config snapshot for mode-specific parameters
    compaction_config: crate::config::CompactionConfig,

    // ── Proactive mode state ───────────────────────────────────────────────
    /// Rolling window of observed token counts, one entry per turn snapshot.
    /// Used to compute EWMA growth rate for proactive compaction.
    token_history: VecDeque<u64>,

    /// Total turns elapsed since the last successful compaction.
    /// Used as a cooldown anti-signal.
    turns_since_last_compact: usize,

    // ── Semantic mode state ────────────────────────────────────────────────
    /// Per-turn embedding snapshots for topic-shift detection.
    /// Each entry is the L2-normalized embedding of the last assistant message
    /// of that turn (truncated to EMBED_MAX_CHARS_PER_MSG for speed).
    embedding_history: VecDeque<Vec<f32>>,

    /// Local cache for semantic compaction embeddings keyed by truncated-text hash.
    /// Stores both successful embeddings and failed lookups (`None`) so repeated
    /// semantic scans do not redo the same work.
    semantic_embed_cache: HashMap<u64, (Option<Vec<f32>>, u64)>,

    /// Monotonic recency counter for the semantic embedding cache LRU.
    semantic_embed_cache_counter: u64,
}

impl CompactionManager {
    pub fn new() -> Self {
        let cfg = crate::config::config().compaction.clone();
        let mode = cfg.mode.clone();
        Self {
            compacted_count: 0,
            active_summary: None,
            active_chars: ActiveCharEstimate::default(),
            pending_task: None,
            pending_trigger: None,
            pending_cutoff: 0,
            total_turns: 0,
            suppress_compaction_until_new_message: false,
            token_budget: DEFAULT_TOKEN_BUDGET,
            compaction_trigger_tokens: None,
            prompt_overhead_tokens: None,
            observed_input_tokens: None,
            messages_added_since_observed: false,
            last_compaction: None,
            last_compaction_at: None,
            cooldown_skip_logged_for: None,
            mode,
            compaction_config: cfg,
            token_history: VecDeque::with_capacity(TOKEN_HISTORY_WINDOW + 1),
            turns_since_last_compact: 0,
            embedding_history: VecDeque::with_capacity(EMBEDDING_HISTORY_WINDOW + 1),
            semantic_embed_cache: HashMap::with_capacity(SEMANTIC_EMBED_CACHE_CAPACITY),
            semantic_embed_cache_counter: 0,
        }
    }

    /// Reset all compaction state
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn with_budget(mut self, budget: usize) -> Self {
        self.token_budget = budget;
        self
    }

    /// Update the token budget (e.g., when model changes).
    ///
    /// Providers whose model is missing from the catalog report
    /// [`DEFAULT_CONTEXT_LIMIT`](crate::provider::DEFAULT_CONTEXT_LIMIT) — a
    /// deliberate 2-billion-token "unknown" sentinel so prompt sizing never
    /// fails closed. Using that number as a compaction budget is safe for
    /// estimate arithmetic but silently disables proactive compaction: 85% of
    /// 2e9 can never be reached by a real transcript, so the agent waits for the
    /// provider's own context-limit error instead of compacting ahead of it. Map
    /// the sentinel to a conservative budget so automatic compaction still runs.
    pub fn set_budget(&mut self, budget: usize) {
        let budget = Self::normalize_budget(budget);
        if self.token_budget != budget {
            self.prompt_overhead_tokens = None;
        }
        self.token_budget = budget;
    }

    /// Set (or clear) the model's absolute soft-compaction trigger.
    ///
    /// Paired with [`Self::set_budget`] whenever the active model changes;
    /// [`Self::sync_budget_for_provider`] does both from a provider.
    pub fn set_compaction_trigger_tokens(&mut self, trigger: Option<usize>) {
        self.compaction_trigger_tokens = trigger.filter(|tokens| *tokens > 0);
    }

    /// The active model's absolute soft-compaction trigger, if it has one.
    pub fn compaction_trigger_tokens(&self) -> Option<usize> {
        self.compaction_trigger_tokens
    }

    /// Align budget and compaction trigger with the provider's active model.
    ///
    /// Every budget seeding site used to copy `provider.context_window()`
    /// alone, which is how a per-model trigger would silently go missing on
    /// some paths (session seed, model switch, recovery) while present on
    /// others. One call keeps the pair atomic.
    pub fn sync_budget_for_provider(&mut self, provider: &dyn Provider) {
        self.set_budget(provider.context_window());
        self.set_compaction_trigger_tokens(provider.compaction_trigger_tokens());
    }

    /// Token count at which soft (background) compaction triggers: the
    /// model's absolute trigger when it carries one, never above the
    /// percentage-of-window rule, which stays as the safety net.
    fn soft_threshold_tokens(&self) -> f64 {
        // `COMPACTION_THRESHOLD` is f32; widening 0.85 to f64 yields
        // 0.85000002384185791015625, so a 2_000_000-token budget produced a
        // threshold of 1_700_000.0476 — just above the intended 85% mark, and
        // a transcript of exactly 1_700_000 tokens did not fire. Floor to a
        // whole token count so the threshold is the number the percentage
        // names, not one f32-epsilon above it.
        let percentage = ((COMPACTION_THRESHOLD as f64) * self.token_budget as f64).floor();
        match self.compaction_trigger_tokens {
            Some(trigger) => (trigger as f64).min(percentage),
            None => percentage,
        }
    }

    /// Whether the soft compaction threshold has been reached for the given
    /// history. After a compaction lands, the effective count is recomputed
    /// from the shrunken transcript, so the trigger re-arms on its own — it
    /// cannot loop without new growth past the threshold.
    pub fn soft_compaction_reached_with(&self, all_messages: &[Message]) -> bool {
        self.soft_compaction_threshold_reached_at(self.effective_token_count_with(all_messages))
    }

    /// Check the soft threshold against an already computed effective token
    /// count. Callers that also enforce their own threshold can share a single
    /// transcript estimate instead of scanning or accounting for it twice.
    pub fn soft_compaction_threshold_reached_at(&self, effective_tokens: usize) -> bool {
        effective_tokens as f64 >= self.soft_threshold_tokens()
    }

    /// Characters the request projection must shed for an estimated
    /// request of `estimate` tokens, or 0 when it fits.
    ///
    /// With an absolute compaction trigger the model has a working set
    /// far below its window (a 256k trigger inside a 2M window), and
    /// measuring excess against the window made this projection dead
    /// code at exactly the scale it exists for: proactive compaction
    /// and the trigger both fire at 256k, and a single turn's tool
    /// results could carry the request well past both while the
    /// projection waited for 2M. So with a trigger, excess is measured
    /// against the working set instead: once the estimate passes 90%
    /// of the soft threshold, shed down to 85% of it. The 5-point gap
    /// is hysteresis — shedding only to the trigger line would
    /// re-excerpt on every following iteration as soon as one more
    /// result lands.
    ///
    /// Without a trigger the legacy rule is unchanged: shed only past
    /// the full window, down to budget − 5%.
    ///
    /// Either way the projection is non-mutating: stored history is
    /// untouched, and the request builder excerpts oldest successful
    /// tool results first, failures last (see `request_budget`).
    fn request_excess_chars(&self, estimate: usize) -> usize {
        if self.compaction_trigger_tokens.is_some() {
            let soft = self.soft_threshold_tokens() as usize;
            let threshold = soft.saturating_mul(9) / 10;
            if estimate > threshold && soft > 0 {
                let target = soft.saturating_mul(85) / 100;
                return estimate
                    .saturating_sub(target)
                    .saturating_mul(CHARS_PER_TOKEN);
            }
            return 0;
        }
        if estimate > self.token_budget && self.token_budget > 0 {
            let target = self.token_budget.saturating_sub(self.token_budget / 20);
            (estimate - target).saturating_mul(CHARS_PER_TOKEN)
        } else {
            0
        }
    }

    /// Whether a proactive-local compaction right now would fold too
    /// little to be worth the summary churn, and should wait for a
    /// larger batch.
    ///
    /// Mirrors the cutoff arithmetic in `force_proactive_compact_locally_with`
    /// (kept-tail target = 75% of the lesser of the caller's trigger
    /// limit and the soft threshold) but only ever *defers*: when the
    /// kept recent tail alone exceeds that target, even the maximum
    /// cutoff cannot reach it, so the fold is pure churn unless the
    /// batch being folded is meaningful — at least
    /// [`PROACTIVE_LOCAL_MIN_FOLDED_MESSAGES`] messages or
    /// [`PROACTIVE_LOCAL_MIN_FOLDED_TOKENS`] tokens. A fold that
    /// reaches the target, a batch that already meets the minimum, and
    /// critical (hard-threshold) usage are never deferred; the local
    /// compaction's own minimum-cutoff gate remains as backstop if
    /// this estimate and its exact cutoff ever disagree.
    ///
    /// Cost is bounded by the kept tail (20 messages): the active
    /// total comes from the rolling char cache, so checking this on
    /// every turn-loop iteration does not rescan history.
    pub fn proactive_local_defer_for_min_delta(
        &self,
        all_messages: &[Message],
        trigger_token_limit: usize,
    ) -> bool {
        if self.context_usage_with(all_messages) >= CRITICAL_THRESHOLD {
            return false;
        }
        let active = self.active_messages(all_messages);
        if active.len() <= RECENT_TURNS_TO_KEEP {
            return false;
        }
        let max_cutoff = active.len() - RECENT_TURNS_TO_KEEP;
        if max_cutoff >= PROACTIVE_LOCAL_MIN_FOLDED_MESSAGES {
            return false;
        }
        let trigger_tokens =
            (trigger_token_limit as f64).min(self.soft_threshold_tokens()) as usize;
        let target_tokens = trigger_tokens.saturating_mul(3) / 4;
        if target_tokens == 0 {
            return false;
        }
        let tail_chars: usize = active[max_cutoff..].iter().map(message_char_count).sum();
        let post_tokens_estimate =
            tail_chars / CHARS_PER_TOKEN + self.summary_chars() / CHARS_PER_TOKEN;
        if post_tokens_estimate <= target_tokens {
            return false;
        }
        let folded_chars = self
            .active_message_chars_with(all_messages)
            .saturating_sub(tail_chars);
        folded_chars / CHARS_PER_TOKEN < PROACTIVE_LOCAL_MIN_FOLDED_TOKENS
    }

    /// Collapse the "unknown model" sentinel to a conservative real budget.
    fn normalize_budget(budget: usize) -> usize {
        const UNKNOWN_CONTEXT_SENTINEL: usize = crate::provider::DEFAULT_CONTEXT_LIMIT;
        if budget >= UNKNOWN_CONTEXT_SENTINEL {
            UNKNOWN_CONTEXT_BUDGET
        } else {
            budget
        }
    }

    /// Update the measured prompt + tool overhead used by context estimates.
    pub fn set_prompt_overhead_tokens(&mut self, tokens: usize) {
        self.prompt_overhead_tokens = Some(tokens);
    }

    /// Measured prompt + tool overhead, once a request has supplied it.
    pub fn prompt_overhead_tokens(&self) -> Option<usize> {
        self.prompt_overhead_tokens
    }

    /// Get current token budget
    pub fn token_budget(&self) -> usize {
        self.token_budget
    }

    /// Notify the manager that a message was added.
    ///
    /// Legacy callers that do not provide the message content keep turn counts
    /// correct, but mark the rolling char estimate dirty so the next token
    /// estimate will resync from the provided history slice.
    pub fn notify_message_added(&mut self) {
        self.total_turns += 1;
        self.suppress_compaction_until_new_message = false;
        self.messages_added_since_observed = true;
        self.active_chars.invalidate();
    }

    /// Notify the manager that a message was added and update the rolling char
    /// estimate incrementally.
    pub fn notify_message_added_with(&mut self, message: &Message) {
        self.notify_message_added_blocks(&message.content);
    }

    pub fn notify_message_added_blocks(&mut self, content: &[ContentBlock]) {
        self.total_turns += 1;
        self.suppress_compaction_until_new_message = false;
        self.messages_added_since_observed = true;
        self.active_chars.append_exact(content_char_count(content));
    }

    /// Backward-compatible alias for `notify_message_added`.
    /// Accepts (and ignores) the message — callers that haven't been
    /// updated yet can still call `add_message(msg)`.
    pub fn add_message(&mut self, message: Message) {
        self.notify_message_added_with(&message);
    }

    /// Notify the manager that the message at `index` was removed from
    /// the transcript (e.g. a pinned state message relocated to the
    /// end). When the removed message sat inside the compacted prefix,
    /// `compacted_count` shifts with it — otherwise the active slice
    /// would start one message late and silently drop the first active
    /// message from every later request. Turn counts stay aligned with
    /// the caller's history and the rolling char estimate resyncs from
    /// the next provided slice.
    pub fn notify_message_removed_at(&mut self, index: usize) {
        if index < self.compacted_count {
            self.compacted_count -= 1;
        }
        self.total_turns = self.total_turns.saturating_sub(1);
        self.messages_added_since_observed = true;
        self.active_chars.invalidate();
    }

    /// Notify the manager that an existing message's content was
    /// rewritten in place, so token accounting resyncs instead of
    /// trusting the pre-rewrite estimate.
    pub fn note_transcript_rewritten(&mut self) {
        self.messages_added_since_observed = true;
        self.active_chars.invalidate();
    }

    /// Seed the manager from already-existing history that was restored from
    /// disk or otherwise replayed into memory.
    ///
    /// This updates turn counts but deliberately suppresses compaction until a
    /// genuinely new message is added after the restore. Restoring history must
    /// not itself trigger compaction.
    pub fn seed_restored_messages(&mut self, count: usize) {
        self.messages_added_since_observed = true;
        self.total_turns = count;
        self.suppress_compaction_until_new_message = count > 0;
        self.active_chars.reset_pending(count > 0);
    }

    /// Seed the manager from already-existing history with an exact rolling char
    /// estimate for the active suffix.
    pub fn seed_restored_messages_with(&mut self, all_messages: &[Message]) {
        self.messages_added_since_observed = true;
        self.total_turns = all_messages.len();
        self.suppress_compaction_until_new_message = !all_messages.is_empty();
        self.active_chars
            .set_exact(all_messages.iter().map(message_char_count).sum());
    }

    pub fn seed_restored_stored_messages_with(
        &mut self,
        all_messages: &[crate::session::StoredMessage],
    ) {
        self.messages_added_since_observed = true;
        self.total_turns = all_messages.len();
        self.suppress_compaction_until_new_message = !all_messages.is_empty();
        self.active_chars.set_exact(
            all_messages
                .iter()
                .map(|message| content_char_count(&message.content))
                .sum(),
        );
    }

    /// Restore a previously persisted compacted view.
    pub fn restore_persisted_state(
        &mut self,
        state: &crate::session::StoredCompactionState,
        total_messages: usize,
    ) {
        self.pending_task = None;
        self.pending_trigger = None;
        self.pending_cutoff = 0;
        self.observed_input_tokens = None;
        self.messages_added_since_observed = false;
        self.last_compaction = None;
        self.token_history.clear();
        self.turns_since_last_compact = 0;
        self.embedding_history.clear();
        self.semantic_embed_cache.clear();
        self.semantic_embed_cache_counter = 0;
        self.total_turns = total_messages;
        self.compacted_count = state.compacted_count.min(total_messages);
        self.active_chars
            .reset_pending(total_messages > self.compacted_count);
        self.active_summary = Some(Summary {
            text: state.summary_text.clone(),
            openai_encrypted_content: state.openai_encrypted_content.clone(),
            covers_up_to_turn: state.covers_up_to_turn,
            original_turn_count: state.original_turn_count,
        });
        self.suppress_compaction_until_new_message = total_messages > 0;
    }

    /// Restore persisted compaction state and compute the active-suffix char
    /// estimate from the provided full message list.
    pub fn restore_persisted_state_with(
        &mut self,
        state: &crate::session::StoredCompactionState,
        all_messages: &[Message],
    ) {
        self.restore_persisted_state(state, all_messages.len());
        self.active_chars.set_exact(
            self.active_messages(all_messages)
                .iter()
                .map(message_char_count)
                .sum(),
        );
    }

    pub fn restore_persisted_stored_state_with(
        &mut self,
        state: &crate::session::StoredCompactionState,
        all_messages: &[crate::session::StoredMessage],
    ) {
        self.restore_persisted_state(state, all_messages.len());
        let start = self.compacted_count.min(all_messages.len());
        self.active_chars.set_exact(
            all_messages[start..]
                .iter()
                .map(|message| content_char_count(&message.content))
                .sum(),
        );
    }

    /// Export the currently active compacted view for persistence.
    pub fn persisted_state(&self) -> Option<crate::session::StoredCompactionState> {
        self.active_summary
            .as_ref()
            .map(|summary| crate::session::StoredCompactionState {
                summary_text: summary.text.clone(),
                openai_encrypted_content: summary.openai_encrypted_content.clone(),
                covers_up_to_turn: summary.covers_up_to_turn,
                original_turn_count: summary.original_turn_count,
                compacted_count: self.compacted_count,
            })
    }

    /// Drop provider-native OpenAI compaction state when it can no longer be
    /// replayed within OpenAI's per-string request limit. The compacted prefix
    /// remains compacted, but future requests use a small text fallback instead
    /// of bricking the session with an oversized `encrypted_content` field.
    pub fn discard_oversized_openai_native_compaction(&mut self) -> bool {
        let Some(summary) = self.active_summary.as_mut() else {
            return false;
        };
        let Some(encrypted_content) = summary.openai_encrypted_content.as_ref() else {
            return false;
        };
        if openai_encrypted_content_is_sendable(encrypted_content) {
            return false;
        }

        let encrypted_content_len = encrypted_content.len();
        crate::logging::warn(&format!(
            "[compaction] Discarding oversized OpenAI native compaction payload ({} chars)",
            encrypted_content_len,
        ));
        summary.openai_encrypted_content = None;
        let fallback = openai_encrypted_content_fallback_summary(encrypted_content_len);
        if summary.text.trim().is_empty() {
            summary.text = fallback;
        } else if !summary
            .text
            .contains("OpenAI native compaction state was discarded")
        {
            summary.text.push_str("\n\n");
            summary.text.push_str(&fallback);
        }
        self.observed_input_tokens = None;
        true
    }

    // ── Token snapshot (proactive mode) ────────────────────────────────────

    /// Record the observed token count after a completed turn.
    ///
    /// Called by the agent after `update_compaction_usage_from_stream`.
    /// Pushes the value into the rolling history window used by the proactive
    /// and semantic modes. Also increments the cooldown counter.
    pub fn push_token_snapshot(&mut self, tokens: u64) {
        self.token_history.push_back(tokens);
        if self.token_history.len() > TOKEN_HISTORY_WINDOW {
            self.token_history.pop_front();
        }
        self.turns_since_last_compact += 1;
    }

    /// Record an embedding snapshot for the current turn (semantic mode).
    ///
    /// `text` should be a short representation of the turn's assistant output
    /// (first EMBED_MAX_CHARS_PER_MSG chars). Silently skipped if the
    /// embedding model is unavailable.
    pub fn push_embedding_snapshot(&mut self, text: &str) {
        let snippet: String = text.chars().take(EMBED_MAX_CHARS_PER_MSG).collect();
        if let Some(emb) = self.cached_semantic_embedding(&snippet) {
            self.embedding_history.push_back(emb);
            if self.embedding_history.len() > EMBEDDING_HISTORY_WINDOW {
                self.embedding_history.pop_front();
            }
        }
    }

    // ── Anti-signal guard (shared by proactive + semantic) ──────────────────

    /// Returns `true` when any anti-signal fires and we should NOT compact
    /// proactively right now.
    ///
    /// Anti-signals are universal guards applied before the mode-specific
    /// trigger logic. They prevent wasted work and respect user intent.
    fn anti_signals_block(&self, all_messages: &[Message]) -> bool {
        let effective_tokens = self.effective_token_count_with(all_messages);
        let usage = effective_tokens as f32 / self.token_budget.max(1) as f32;
        self.anti_signals_block_at(effective_tokens, usage)
    }

    /// [`Self::anti_signals_block`] against an already computed effective
    /// token count and usage fraction, so count-only callers share the
    /// exact same gate logic.
    fn anti_signals_block_at(&self, effective_tokens: usize, usage: f32) -> bool {
        let cfg = &self.compaction_config;

        // 1. Already compacting — never double-trigger.
        if self.pending_task.is_some() {
            return true;
        }

        // 2. Context below the proactive floor — too early regardless of trend.
        // A model with an absolute trigger replaces the floor: below its
        // working-set limit there is nothing to compact toward, and its
        // usage fraction of a much larger window would sit under the floor
        // forever.
        let below_floor = match self.compaction_trigger_tokens {
            Some(trigger) => effective_tokens < trigger,
            None => usage < cfg.proactive_floor,
        };
        if below_floor {
            return true;
        }

        // 3. Not enough token history to project from.
        if self.token_history.len() < cfg.min_samples {
            return true;
        }

        // 4. Growth has stalled: last stall_window snapshots show no increase.
        //    If tokens haven't grown, there's no urgency.
        if cfg.stall_window > 0 && self.token_history.len() >= cfg.stall_window {
            let recent: Vec<u64> = self
                .token_history
                .iter()
                .rev()
                .take(cfg.stall_window)
                .cloned()
                .collect();
            let Some((&newest, rest)) = recent.split_first() else {
                return false;
            };
            let oldest = *rest.last().unwrap_or(&newest);
            if newest <= oldest {
                return true;
            }
        }

        // 5. Cooldown: too soon after the last compaction.
        if self.turns_since_last_compact < cfg.min_turns_between_compactions {
            return true;
        }

        false
    }

    // ── Proactive mode trigger ──────────────────────────────────────────────

    /// Returns `true` if the proactive strategy thinks we should compact now.
    ///
    /// Uses an EWMA over the token history to project forward `lookahead_turns`
    /// turns. If the projected token count would exceed the 80% threshold,
    /// it's time to compact before we get there.
    fn should_compact_proactively(&self, all_messages: &[Message]) -> bool {
        if self.anti_signals_block(all_messages) {
            return false;
        }

        let cfg = &self.compaction_config;
        let threshold = self.soft_threshold_tokens();

        // Compute EWMA of per-turn token deltas.
        // We need at least 2 snapshots to get a delta.
        let snapshots: Vec<u64> = self.token_history.iter().cloned().collect();
        if snapshots.len() < 2 {
            return false;
        }

        let alpha = cfg.ewma_alpha as f64;
        let mut ewma_delta: f64 = (snapshots[1] as f64) - (snapshots[0] as f64);
        ewma_delta = ewma_delta.max(0.0);
        for i in 2..snapshots.len() {
            let delta = ((snapshots[i] as f64) - (snapshots[i - 1] as f64)).max(0.0);
            ewma_delta = alpha * delta + (1.0 - alpha) * ewma_delta;
        }
        let Some(current) = snapshots.last().copied().map(|value| value as f64) else {
            return false;
        };
        let projected = current + ewma_delta * cfg.lookahead_turns as f64;

        crate::logging::info(&format!(
            "[compaction/proactive] current={:.0} ewma_delta={:.1}/turn projected@{}turns={:.0} threshold={:.0}",
            current, ewma_delta, cfg.lookahead_turns, projected, threshold
        ));

        projected >= threshold
    }

    // ── Semantic mode trigger ───────────────────────────────────────────────

    /// Returns `true` if the semantic strategy detects a topic shift or
    /// predicts we should compact now.
    ///
    /// Topic-shift detection: compares the mean embedding of the oldest half
    /// of the history window against the newest half. A low cosine similarity
    /// between the two clusters indicates a topic boundary was crossed —
    /// the previous topic is complete and safe to summarize.
    ///
    /// Falls back to proactive logic if embeddings are unavailable.
    fn should_compact_semantic(&self, all_messages: &[Message]) -> bool {
        if self.anti_signals_block(all_messages) {
            return false;
        }

        // Need enough embedding history to split into two halves.
        let history_len = self.embedding_history.len();
        if history_len < 4 {
            // Fall back to proactive trigger.
            return self.should_compact_proactively(all_messages);
        }

        let cfg = &self.compaction_config;
        let half = history_len / 2;

        let old_embeddings: Vec<&Vec<f32>> = self.embedding_history.iter().take(half).collect();
        let new_embeddings: Vec<&Vec<f32>> = self.embedding_history.iter().skip(half).collect();

        let dim = old_embeddings[0].len();

        // Compute mean embedding for each half.
        let mean_old = mean_embedding(&old_embeddings, dim);
        let mean_new = mean_embedding(&new_embeddings, dim);

        let similarity = crate::embedding::cosine_similarity(&mean_old, &mean_new);

        crate::logging::info(&format!(
            "[compaction/semantic] topic similarity (old vs new half) = {:.3} (threshold={:.2})",
            similarity, cfg.topic_shift_threshold
        ));

        if similarity < cfg.topic_shift_threshold {
            crate::logging::info(
                "[compaction/semantic] Topic shift detected — triggering proactive compaction",
            );
            return true;
        }

        // No topic shift — still fall back to proactive growth check.
        self.should_compact_proactively(all_messages)
    }

    /// Build a relevance-scored keep set for semantic compaction.
    ///
    /// Embeds the last `goal_window_turns` messages to represent the current
    /// goal, then scores all active messages by cosine similarity. Returns the
    /// cutoff index: messages before the cutoff will be summarized, messages at
    /// or after are kept verbatim.
    ///
    /// Messages above `relevance_keep_threshold` anywhere in the history are
    /// pulled out of the summarize set. Falls back to the standard recency
    /// cutoff if embeddings fail.
    fn semantic_cutoff(&mut self, active: &[Message]) -> usize {
        let goal_window_turns = self.compaction_config.goal_window_turns;
        let relevance_keep_threshold = self.compaction_config.relevance_keep_threshold;
        let standard_cutoff = active.len().saturating_sub(RECENT_TURNS_TO_KEEP);
        if standard_cutoff == 0 {
            return 0;
        }

        // Build goal text from recent turns.
        let goal_turns = goal_window_turns.min(active.len());
        let goal_text = semantic_goal_text(&active[active.len() - goal_turns..]);

        if goal_text.is_empty() {
            return standard_cutoff;
        }

        // Batch the embedding work (audit H14 / Phase 4.2): the previous code
        // called the embedder synchronously per cache miss — one model round
        // trip per candidate message on the compaction critical path. All
        // uncached texts (goal + candidates) are embedded in one `embed_batch`
        // call instead, and the scoring loop below is a pure cache read.
        let candidate_texts: Vec<(String, Option<u64>)> = active[..standard_cutoff]
            .iter()
            .map(|message| {
                let text = semantic_message_text(message);
                let key = (!text.is_empty()).then(|| semantic_cache_key(&text));
                (text, key)
            })
            .collect();
        let goal_key = semantic_cache_key(&goal_text);
        self.batch_fill_semantic_embeddings(
            std::iter::once((goal_key, goal_text.as_str())).chain(
                candidate_texts
                    .iter()
                    .filter_map(|(text, key)| (*key).map(|key| (key, text.as_str()))),
            ),
            candidate_texts.len() + 1,
        );

        let goal_emb = match self.peek_semantic_embedding_by_key(goal_key) {
            Some(embedding) => embedding,
            None => return standard_cutoff,
        };
        let goal_norm = goal_emb
            .iter()
            .map(|value| value * value)
            .sum::<f32>()
            .sqrt();

        // Score each candidate message (those before standard_cutoff).
        let mut high_relevance_count = 0usize;
        let mut earliest_high_relevance = standard_cutoff;

        for (idx, (_text, key)) in candidate_texts.iter().enumerate() {
            if let Some(embedding) = (*key).and_then(|key| self.peek_semantic_embedding_by_key(key))
            {
                let sim = crate::embedding::cosine_similarity_with_query_norm(
                    goal_emb, goal_norm, embedding,
                );
                if sim >= relevance_keep_threshold {
                    high_relevance_count += 1;
                    earliest_high_relevance = earliest_high_relevance.min(idx);
                }
            }
        }

        if high_relevance_count == 0 {
            return standard_cutoff;
        }

        // Find the latest high-relevance message before standard_cutoff.
        // We can't have gaps in the summarized range (tool call integrity),
        // so we move the cutoff up to just before the earliest high-relevance
        // message in the tail of the compaction range.
        let adjusted_cutoff = earliest_high_relevance;

        // Ensure we actually compact something meaningful.
        if adjusted_cutoff < 2 {
            return standard_cutoff;
        }

        crate::logging::info(&format!(
            "[compaction/semantic] relevance scoring: {} high-relevance msgs kept, cutoff {} -> {}",
            high_relevance_count, standard_cutoff, adjusted_cutoff
        ));

        adjusted_cutoff
    }

    /// Get the active (uncompacted) messages from a full message list.
    /// Skips the first `compacted_count` messages.
    fn active_messages<'a>(&self, all_messages: &'a [Message]) -> &'a [Message] {
        // If session restore/replay leaves the manager with bookkeeping from a
        // longer message vector, never fall back to the full transcript. That
        // makes already-compacted messages active again and can drive repeated
        // emergency compaction loops. Clamp to the end instead: all available
        // messages are covered by the summary until new turns arrive.
        let start = self.compacted_count.min(all_messages.len());
        &all_messages[start..]
    }

    fn clamp_compacted_count_to_messages(
        &mut self,
        all_messages: &[Message],
        reason: &str,
    ) -> bool {
        // Some backward-compatible call paths intentionally poll/apply without
        // caller-owned message history. An empty slice there means "unknown",
        // not necessarily an empty transcript, so do not treat it as an
        // authoritative upper bound.
        if all_messages.is_empty() {
            return false;
        }
        if self.compacted_count <= all_messages.len() {
            return false;
        }

        crate::logging::warn(&format!(
            "[compaction/invariant] compacted_count_exceeded_messages reason={} compacted_count={} messages_len={} total_turns={} has_summary={} summary_chars={} observed_input_tokens={:?}",
            reason,
            self.compacted_count,
            all_messages.len(),
            self.total_turns,
            self.active_summary.is_some(),
            self.summary_chars(),
            self.observed_input_tokens,
        ));
        self.compacted_count = all_messages.len();
        self.active_chars.set_exact(0);
        self.active_chars.invalidate();
        true
    }

    fn log_compaction_state(&self, phase: &str, trigger: &str, all_messages: &[Message]) {
        let active_len = self.active_messages(all_messages).len();
        crate::logging::info(&format!(
            "[compaction/state] phase={} trigger={} messages_len={} active_messages={} compacted_count={} total_turns={} token_budget={} token_estimate={} effective_tokens={} observed_input_tokens={:?} has_summary={} summary_chars={} pending_cutoff={} is_compacting={}",
            phase,
            trigger,
            all_messages.len(),
            active_len,
            self.compacted_count,
            self.total_turns,
            self.token_budget,
            self.token_estimate_with(all_messages),
            self.effective_token_count_with(all_messages),
            self.observed_input_tokens,
            self.active_summary.is_some(),
            self.summary_chars(),
            self.pending_cutoff,
            self.pending_task.is_some(),
        ));
    }

    fn log_compaction_outcome(&self, outcome: CompactionOutcomeLog<'_>) {
        let tokens_saved = outcome.pre_tokens.saturating_sub(outcome.post_tokens);
        let grew = outcome.post_tokens > outcome.pre_tokens;
        let level = if grew { "warn" } else { "info" };
        let line = format!(
            "[compaction/outcome] level={} trigger={} duration_ms={} pre_tokens={} post_tokens={} tokens_saved={} grew={} messages_len={} active_messages={} compacted_count={} total_turns={} messages_compacted={} messages_dropped={} summary_chars={} observed_input_tokens={:?}",
            level,
            outcome.trigger,
            outcome.duration_ms,
            outcome.pre_tokens,
            outcome.post_tokens,
            tokens_saved,
            grew,
            outcome.all_messages.len(),
            self.active_messages(outcome.all_messages).len(),
            self.compacted_count,
            self.total_turns,
            outcome.messages_compacted,
            outcome.messages_dropped.unwrap_or(0),
            self.summary_chars(),
            self.observed_input_tokens,
        );
        if grew {
            crate::logging::warn(&line);
        } else {
            crate::logging::info(&line);
        }
    }

    fn active_message_chars_with(&self, all_messages: &[Message]) -> usize {
        let expected_active_messages = all_messages
            .len()
            .saturating_sub(self.compacted_count.min(all_messages.len()));
        // Recompute from history when the cache is stale, or when the
        // display-side turn estimate disagrees with the real active slice
        // length (the two can diverge across restore/clamp/compaction paths,
        // and trusting a mismatched cache is exactly what corrupts token
        // accounting).
        if self.active_chars.is_dirty() || self.active_messages_count() != expected_active_messages
        {
            all_messages[self.compacted_count.min(all_messages.len())..]
                .iter()
                .map(message_char_count)
                .sum()
        } else {
            self.active_chars.value()
        }
    }

    /// Get current token estimate using the caller's message list
    pub fn token_estimate_with(&self, all_messages: &[Message]) -> usize {
        let message_chars = self.active_message_chars_with(all_messages);
        let summary_chars = self
            .active_summary
            .as_ref()
            .map(summary_payload_char_count)
            .unwrap_or(0);
        let total_chars = summary_chars.saturating_add(message_chars);
        self.estimate_tokens_from_chars(total_chars)
    }

    /// Get current token estimate (backward compat — uses 0 messages, only summary + observed)
    pub fn token_estimate(&self) -> usize {
        let summary_chars = self
            .active_summary
            .as_ref()
            .map(summary_payload_char_count)
            .unwrap_or(0);
        self.estimate_tokens_from_chars(summary_chars)
    }

    fn estimate_tokens_from_chars(&self, total_chars: usize) -> usize {
        self.prompt_overhead_tokens.map_or_else(
            || estimate_compaction_tokens_from_chars(total_chars, self.token_budget),
            |overhead| estimate_compaction_tokens_from_chars_with_overhead(total_chars, overhead),
        )
    }

    /// Store provider-reported input token usage for compaction decisions.
    /// The report describes the transcript as sent, so it re-anchors the
    /// estimate until the next message is added.
    pub fn update_observed_input_tokens(&mut self, tokens: u64) {
        self.observed_input_tokens = Some(tokens);
        self.messages_added_since_observed = false;
    }

    /// Best-effort current token count using the caller's messages.
    ///
    /// Uses `min(estimate, observed)` rather than `max(estimate, observed)`
    /// while the observation is fresh. `max` made a stale/high
    /// provider-reported value act as a floor that kept reported usage
    /// near 100% even after compaction reduced the real char-based
    /// estimate, driving repeated back-to-back compactions. `min` trusts
    /// the smaller number: if the provider genuinely reports fewer tokens
    /// than our estimate we trust the provider; after compaction the
    /// estimate drops and usage falls below threshold so compaction does
    /// not re-fire immediately.
    ///
    /// Hysteresis: once messages are added after the observation, the
    /// observed value describes a *shorter* transcript and must no longer
    /// cap the estimate — otherwise a huge tool result appended after a
    /// small request leaves the trigger reading the stale-low observed
    /// count, proactive compaction never fires, and the turn dies on the
    /// provider's context-limit error instead. From the first add until
    /// the next provider report re-anchors it, the estimate governs. The
    /// anti-thrash property is preserved: compaction clears the
    /// observation entirely, so re-arming after a compaction still
    /// requires the shrunken estimate itself to grow back past the
    /// trigger.
    pub fn effective_token_count_with(&self, all_messages: &[Message]) -> usize {
        self.effective_from_estimate(self.token_estimate_with(all_messages))
    }

    fn effective_from_estimate(&self, estimate: usize) -> usize {
        if self.messages_added_since_observed {
            return estimate;
        }
        let observed = self
            .observed_input_tokens
            .and_then(|tokens| usize::try_from(tokens).ok())
            .filter(|&tokens| tokens <= self.token_budget);
        match (observed, estimate == 0) {
            (Some(o), true) => o,                // no estimate, trust provider
            (Some(o), false) => estimate.min(o), // trust the smaller of the two
            (None, _) => estimate,
        }
    }

    /// Best-effort token count without message data.
    ///
    /// Prefer valid provider usage here: `token_estimate()` omits active
    /// messages, so it cannot cap observed usage without making the tool-output
    /// guard miss a genuinely full context. History-aware compaction uses
    /// `effective_token_count_with`, and compaction clears stale observations.
    pub fn effective_token_count(&self) -> usize {
        self.observed_input_tokens
            .and_then(|tokens| usize::try_from(tokens).ok())
            .filter(|&tokens| tokens <= self.token_budget)
            .unwrap_or_else(|| self.token_estimate())
    }

    /// Get current context usage as percentage (using caller's messages)
    pub fn context_usage_with(&self, all_messages: &[Message]) -> f32 {
        let budget = self.token_budget.max(1);
        self.effective_token_count_with(all_messages) as f32 / budget as f32
    }

    /// Get current context usage (without messages, uses observed tokens only)
    pub fn context_usage(&self) -> f32 {
        let budget = self.token_budget.max(1);
        self.effective_token_count() as f32 / budget as f32
    }

    /// Count-only token estimate from the rolling active-char cache.
    ///
    /// Returns `Some` only when the cache is exact and its tracked active
    /// count matches the caller's history length — the same invariant
    /// [`Self::active_message_chars_with`] trusts — in which case the
    /// value is identical to `token_estimate_with` over that history.
    /// Returns `None` when the cache is dirty or mismatched; callers
    /// must then materialize the history and use the `_with` form.
    /// This lets per-iteration threshold checks avoid re-deriving the
    /// whole provider transcript just to read a token count.
    pub fn token_estimate_cached(&self, total_messages: usize) -> Option<usize> {
        let expected_active =
            total_messages.saturating_sub(self.compacted_count.min(total_messages));
        if self.active_chars.is_dirty() || self.active_messages_count() != expected_active {
            return None;
        }
        let summary_chars = self
            .active_summary
            .as_ref()
            .map(summary_payload_char_count)
            .unwrap_or(0);
        Some(
            self.estimate_tokens_from_chars(
                summary_chars.saturating_add(self.active_chars.value()),
            ),
        )
    }

    /// Count-only form of [`Self::effective_token_count_with`]; see
    /// [`Self::token_estimate_cached`] for when it returns `None`.
    pub fn effective_token_count_cached(&self, total_messages: usize) -> Option<usize> {
        self.token_estimate_cached(total_messages)
            .map(|estimate| self.effective_from_estimate(estimate))
    }

    /// Whether `ensure_context_fits` over a history of `total_messages`
    /// is provably a no-op, decided from counts alone.
    ///
    /// Conservative: any state that could start, apply, or escalate a
    /// compaction (pending task, critical usage, a reached trigger, a
    /// dirty/mismatched char cache) returns `false`, and the caller
    /// materializes the full history and runs the real check. Only the
    /// branches that return without mutating manager state or starting
    /// work — cooldown, suppressed, too few active messages, trigger
    /// not reached, proactive/semantic anti-signals — return `true`.
    pub fn ensure_context_fits_is_noop_cached(&self, total_messages: usize) -> bool {
        if self.pending_task.is_some() {
            return false;
        }
        let Some(effective_tokens) = self.effective_token_count_cached(total_messages) else {
            return false;
        };
        let usage = effective_tokens as f32 / self.token_budget.max(1) as f32;
        if usage >= CRITICAL_THRESHOLD {
            return false;
        }
        if self.is_in_compaction_cooldown() || self.suppress_compaction_until_new_message {
            return true;
        }
        let active_len = total_messages.saturating_sub(self.compacted_count.min(total_messages));
        if active_len <= RECENT_TURNS_TO_KEEP {
            return true;
        }
        use crate::config::CompactionMode;
        match self.mode {
            CompactionMode::Reactive => {
                !self.soft_compaction_threshold_reached_at(effective_tokens)
            }
            CompactionMode::Proactive | CompactionMode::Semantic => {
                self.anti_signals_block_at(effective_tokens, usage)
            }
        }
    }

    /// Check if background compaction is done and apply it. Message appends
    /// already update the rolling estimate, so a no-op poll leaves it warm.
    pub fn check_and_apply_compaction_with(&mut self, all_messages: &[Message]) {
        self.clamp_compacted_count_to_messages(all_messages, "check_and_apply_start");
        let task = match self.pending_task.take() {
            Some(task) => task,
            None => return,
        };

        // Check if done without blocking
        if !task.is_finished() {
            // Not done yet, put it back
            self.pending_task = Some(task);
            return;
        }

        // Get result
        match futures::executor::block_on(task) {
            Ok(Ok(result)) => {
                let trigger = self
                    .pending_trigger
                    .clone()
                    .unwrap_or_else(|| self.mode_trigger_label().to_string());
                self.log_compaction_state("apply_start", &trigger, all_messages);

                // Defense-in-depth: `pending_cutoff` was computed against the
                // active slice as it existed when the background task started. If
                // the active slice has since shrunk (e.g. an interleaving hard
                // compaction advanced `compacted_count`), the produced summary no
                // longer aligns with the current offsets, and applying the stale
                // cutoff would over-advance `compacted_count` and wipe out live
                // messages (observed as "kept 0 recent messages"). A soft
                // compaction must always leave a healthy active tail, so detect
                // the mismatch and discard the stale result instead of applying
                // it. Hard compacts already abort the pending task, so this is a
                // belt-and-suspenders guard.
                let active_len = self.active_messages(all_messages).len();
                let leaves_no_healthy_tail =
                    self.pending_cutoff > active_len.saturating_sub(MIN_TURNS_TO_KEEP);
                if !all_messages.is_empty() && leaves_no_healthy_tail {
                    crate::logging::warn(&format!(
                        "[compaction] Discarding stale background compaction result (pending_cutoff={}, active_len={}, trigger={}) — context changed since it started",
                        self.pending_cutoff, active_len, trigger,
                    ));
                    self.pending_cutoff = 0;
                    self.pending_trigger = None;
                    return;
                }

                let pre_tokens = self.effective_token_count_with(all_messages) as u64;
                let compacted_chars: usize = self
                    .active_messages(all_messages)
                    .iter()
                    .take(self.pending_cutoff)
                    .map(message_char_count)
                    .sum();
                let summary = Summary {
                    text: result.summary_text,
                    openai_encrypted_content: result.openai_encrypted_content,
                    covers_up_to_turn: result.covers_up_to_turn,
                    original_turn_count: self.pending_cutoff,
                };

                // Advance the compacted count — these messages are now summarized
                self.compacted_count = self.compacted_count.saturating_add(self.pending_cutoff);
                if !all_messages.is_empty() {
                    self.compacted_count = self.compacted_count.min(all_messages.len());
                }
                self.active_chars.set_exact(
                    self.active_message_chars_with(all_messages)
                        .saturating_sub(compacted_chars),
                );

                // Store summary
                self.active_summary = Some(summary);
                self.discard_oversized_openai_native_compaction();
                self.observed_input_tokens = None;
                let post_tokens = self.effective_token_count_with(all_messages) as u64;
                self.last_compaction = Some(CompactionEvent {
                    trigger: trigger.clone(),
                    pre_tokens: Some(pre_tokens),
                    post_tokens: Some(post_tokens),
                    tokens_saved: Some(pre_tokens.saturating_sub(post_tokens)),
                    duration_ms: Some(result.duration_ms),
                    messages_dropped: None,
                    messages_compacted: Some(result.summarized_messages),
                    summary_chars: self
                        .active_summary
                        .as_ref()
                        .map(|summary| summary.text.len()),
                    active_messages: Some(self.active_messages_count()),
                });
                crate::logging::info(&format!(
                    "[TIMING] compaction_complete: trigger={}, duration={}ms, pre_tokens={}, post_tokens={}, tokens_saved={}, messages_compacted={}, summary_chars={}, active_messages={}",
                    self.last_compaction
                        .as_ref()
                        .map(|event| event.trigger.as_str())
                        .unwrap_or("unknown"),
                    result.duration_ms,
                    pre_tokens,
                    post_tokens,
                    pre_tokens.saturating_sub(post_tokens),
                    result.summarized_messages,
                    self.active_summary
                        .as_ref()
                        .map(|summary| summary.text.len())
                        .unwrap_or(0),
                    self.active_messages_count(),
                ));
                self.log_compaction_outcome(CompactionOutcomeLog {
                    trigger: &trigger,
                    pre_tokens,
                    post_tokens,
                    messages_compacted: result.summarized_messages,
                    messages_dropped: None,
                    duration_ms: result.duration_ms,
                    all_messages,
                });

                // Reset cooldown counter so proactive/semantic modes don't
                // fire again immediately after a successful compaction.
                self.turns_since_last_compact = 0;
                self.note_compaction_completed();

                self.pending_cutoff = 0;
                self.pending_trigger = None;
            }
            Ok(Err(e)) => {
                crate::logging::error(&format!("[compaction] Failed to generate summary: {}", e));
                self.pending_trigger = None;
                self.pending_cutoff = 0;
            }
            Err(e) => {
                crate::logging::error(&format!("[compaction] Task panicked: {}", e));
                self.pending_trigger = None;
                self.pending_cutoff = 0;
            }
        }
    }

    /// Backward-compatible completion check without caller history.
    pub fn check_and_apply_compaction(&mut self) {
        let had_pending_task = self.pending_task.is_some();
        self.check_and_apply_compaction_with(&[]);
        // This legacy poll has no transcript to reconcile against. Preserve
        // the incremental fast path on ordinary polls, but force a resync if
        // completing a task changed the active prefix without that history.
        if had_pending_task && self.pending_task.is_none() {
            self.active_chars.invalidate();
        }
    }

    /// Take the last compaction event (if any)
    pub fn take_compaction_event(&mut self) -> Option<CompactionEvent> {
        self.last_compaction.take()
    }

    /// Get messages for API call (with summary if compacted).
    /// Takes the full message list from the caller.
    pub fn messages_for_api_with(&mut self, all_messages: &[Message]) -> Vec<Message> {
        self.check_and_apply_compaction_with(all_messages);
        self.discard_oversized_openai_native_compaction();

        let active = self.active_messages(all_messages);
        let mut result =
            Vec::with_capacity(active.len() + usize::from(self.active_summary.is_some()));
        self.append_summary_message(&mut result);

        // Preserve complete information through exact-duplicate reuse
        // before shortening any results in an oversized request.
        let estimate = self.token_estimate_with(all_messages);
        let excess = self.request_excess_chars(estimate);
        request_budget::append_for_request(&mut result, active, excess);
        result
    }

    /// Build an API transcript by consuming its caller-owned snapshot. This
    /// avoids cloning the full active history on the normal request path; only
    /// messages whose tool results are rewritten need new content blocks.
    pub fn messages_for_api_owned_with(&mut self, mut all_messages: Vec<Message>) -> Vec<Message> {
        self.check_and_apply_compaction_with(&all_messages);
        self.discard_oversized_openai_native_compaction();

        let estimate = self.token_estimate_with(&all_messages);
        let start = self.compacted_count.min(all_messages.len());
        all_messages.drain(..start);

        let mut result =
            Vec::with_capacity(all_messages.len() + usize::from(self.active_summary.is_some()));
        self.append_summary_message(&mut result);

        let excess = self.request_excess_chars(estimate);
        request_budget::append_owned_for_request(&mut result, all_messages, excess);
        result
    }

    /// Build an API transcript from an already-sliced active tail:
    /// `tail` holds `all_messages[floor..]` for some `floor` at or below
    /// the current `compacted_count` (see
    /// `Session::take_active_messages_for_provider_untracked`, which
    /// slices before converting/cloning so the compacted prefix is never
    /// rebuilt per iteration).
    ///
    /// Unlike [`Self::messages_for_api_owned_with`] this does not poll
    /// for a completed background compaction — applying one needs the
    /// full history to reconcile offsets — so callers must apply any
    /// pending compaction first. A `floor` below `compacted_count` is
    /// fine (the extra covered messages are drained here); a `floor`
    /// above it would silently drop uncovered messages and is a caller
    /// bug.
    pub fn messages_for_api_owned_tail_with(
        &mut self,
        mut tail: Vec<Message>,
        floor: usize,
    ) -> Vec<Message> {
        debug_assert!(
            floor <= self.compacted_count,
            "tail floor {floor} is above compacted_count {}: uncovered messages would be dropped",
            self.compacted_count
        );
        self.discard_oversized_openai_native_compaction();

        let drain = self.compacted_count.saturating_sub(floor).min(tail.len());
        tail.drain(..drain);

        let summary_chars = self
            .active_summary
            .as_ref()
            .map(summary_payload_char_count)
            .unwrap_or(0);
        // After the drain, `tail` is exactly the active suffix, which
        // is what the rolling cache counts. Trust it under the same
        // invariant `active_message_chars_with` uses (not dirty, and
        // the tracked active count matches this tail) instead of
        // rescanning — and re-serializing every tool input in — the
        // whole tail on every turn-loop iteration. The estimate value
        // is identical in the exact case; only a dirty or mismatched
        // cache pays the rescan, which then re-warms the cache when
        // the count invariant holds so the next iteration is cheap.
        let message_chars =
            if !self.active_chars.is_dirty() && self.active_messages_count() == tail.len() {
                self.active_chars.value()
            } else {
                let scanned: usize = tail.iter().map(message_char_count).sum();
                if self.active_messages_count() == tail.len() {
                    self.active_chars.set_exact(scanned);
                }
                scanned
            };
        let estimate = self.estimate_tokens_from_chars(summary_chars.saturating_add(message_chars));

        let mut result =
            Vec::with_capacity(tail.len() + usize::from(self.active_summary.is_some()));
        self.append_summary_message(&mut result);

        let excess = self.request_excess_chars(estimate);
        request_budget::append_owned_for_request(&mut result, tail, excess);
        result
    }

    fn append_summary_message(&self, result: &mut Vec<Message>) {
        let Some(summary) = &self.active_summary else {
            return;
        };
        let mut content = Vec::with_capacity(2);
        if let Some(encrypted_content) = summary.openai_encrypted_content.as_ref() {
            content.push(ContentBlock::OpenAICompaction {
                encrypted_content: encrypted_content.clone(),
            });
        }
        if summary.openai_encrypted_content.is_none() || !summary.text.trim().is_empty() {
            content.push(ContentBlock::Text {
                text: compacted_summary_text_block(&summary.text),
                cache_control: None,
            });
        }

        result.push(Message {
            role: Role::User,
            content,
            timestamp: None,
            tool_duration_ms: None,
        });
    }

    /// Check if compaction is in progress
    pub fn is_compacting(&self) -> bool {
        self.pending_task.is_some()
    }

    /// Whether the cooldown since the last completed compaction has elapsed.
    ///
    /// Returns `false` (i.e. still cooling down) when a compaction finished
    /// within [`COMPACTION_COOLDOWN_MS`]. Used to prevent back-to-back
    /// emergency compactions. The hard-threshold emergency path bypasses this.
    pub fn is_in_compaction_cooldown(&self) -> bool {
        match self.last_compaction_at {
            None => false,
            Some(at) => at.elapsed() < std::time::Duration::from_millis(COMPACTION_COOLDOWN_MS),
        }
    }

    /// Record that a compaction just completed, starting the cooldown window.
    pub(super) fn note_compaction_completed(&mut self) {
        self.last_compaction_at = Some(Instant::now());
    }

    /// Whether the cooldown-skip line still needs logging for the current
    /// cooldown window; marks it logged. One line per window, not one
    /// per turn-loop iteration.
    pub(super) fn take_cooldown_skip_log(&mut self) -> bool {
        if self.cooldown_skip_logged_for == self.last_compaction_at {
            return false;
        }
        self.cooldown_skip_logged_for = self.last_compaction_at;
        true
    }

    /// Get the active compaction mode
    pub fn mode(&self) -> crate::config::CompactionMode {
        self.mode.clone()
    }

    /// Change the active compaction mode for this session at runtime.
    pub fn set_mode(&mut self, mode: crate::config::CompactionMode) {
        self.mode = mode.clone();
        self.compaction_config.mode = mode;
    }

    fn mode_trigger_label(&self) -> &'static str {
        self.mode.as_str()
    }

    /// Get the number of compacted (summarized) messages
    pub fn compacted_count(&self) -> usize {
        self.compacted_count
    }

    /// Get the character count of the active summary (0 if none)
    pub fn summary_chars(&self) -> usize {
        self.active_summary
            .as_ref()
            .map(summary_payload_char_count)
            .unwrap_or(0)
    }

    /// Get the current number of active, un-compacted messages.
    pub fn active_messages_count(&self) -> usize {
        self.total_turns.saturating_sub(self.compacted_count)
    }

    /// Get stats about current state (without message data)
    pub fn stats(&self) -> CompactionStats {
        CompactionStats {
            total_turns: self.total_turns,
            active_messages: 0, // unknown without messages
            has_summary: self.active_summary.is_some(),
            is_compacting: self.is_compacting(),
            token_estimate: self.token_estimate(),
            effective_tokens: self.effective_token_count(),
            observed_input_tokens: self.observed_input_tokens,
            context_usage: self.context_usage(),
        }
    }

    /// Get stats with full message data
    pub fn stats_with(&self, all_messages: &[Message]) -> CompactionStats {
        let active = self.active_messages(all_messages);
        CompactionStats {
            total_turns: self.total_turns,
            active_messages: active.len(),
            has_summary: self.active_summary.is_some(),
            is_compacting: self.is_compacting(),
            token_estimate: self.token_estimate_with(all_messages),
            effective_tokens: self.effective_token_count_with(all_messages),
            observed_input_tokens: self.observed_input_tokens,
            context_usage: self.context_usage_with(all_messages),
        }
    }

    /// Read-only cache lookup: no counter bump on recency, no insert, no
    /// embed call. Used by the scoring loops after a batch fill.
    fn peek_semantic_embedding_by_key(&self, key: u64) -> Option<&[f32]> {
        self.semantic_embed_cache
            .get(&key)
            .and_then(|(embedding, _recency)| embedding.as_deref())
    }

    /// Embed every uncached text in `texts` with a single `embed_batch` call.
    ///
    /// Failures are deliberately *not* per-text cached here (unlike
    /// [`Self::cached_semantic_embedding`]): a failed batch leaves the cache
    /// untouched, so callers see misses only, and the compaction path falls
    /// back to the standard recency cutoff — the same overall fallback this
    /// module already uses when embeddings are unavailable, without retrying
    /// the embedder once per message.
    fn batch_fill_semantic_embeddings<'a>(
        &mut self,
        texts: impl IntoIterator<Item = (u64, &'a str)>,
        text_count: usize,
    ) {
        let mut missing: Vec<(u64, String)> = Vec::new();
        let mut seen = std::collections::HashSet::with_capacity(text_count);
        for (key, text) in texts {
            if self.semantic_embed_cache.contains_key(&key) || !seen.insert(key) {
                continue;
            }
            missing.push((key, text.to_owned()));
        }
        if missing.is_empty() {
            return;
        }

        let embedding_results: Option<Vec<Vec<f32>>> =
            crate::embedding::get_embedder().ok().and_then(|embedder| {
                let refs: Vec<&str> = missing.iter().map(|(_, text)| text.as_str()).collect();
                embedder.embed_batch(&refs).ok()
            });

        if let Some(embeddings) = embedding_results {
            for ((key, _), embedding) in missing.into_iter().zip(embeddings.into_iter()) {
                self.insert_semantic_embedding_cache(key, Some(embedding));
            }
        }
    }

    fn cached_semantic_embedding(&mut self, text: &str) -> Option<Vec<f32>> {
        let key = semantic_cache_key(text);

        if let Some((cached, recency)) = self.semantic_embed_cache.get_mut(&key) {
            let counter = self.semantic_embed_cache_counter;
            self.semantic_embed_cache_counter = counter.wrapping_add(1);
            *recency = counter;
            return cached.clone();
        }

        let embedding = crate::embedding::embed(text).ok();
        self.insert_semantic_embedding_cache(key, embedding.clone());
        embedding
    }

    fn insert_semantic_embedding_cache(&mut self, key: u64, embedding: Option<Vec<f32>>) {
        if self.semantic_embed_cache.len() >= SEMANTIC_EMBED_CACHE_CAPACITY {
            let oldest_key = self
                .semantic_embed_cache
                .iter()
                .min_by_key(|(_, (_, recency))| *recency)
                .map(|(&key, _)| key);
            if let Some(oldest_key) = oldest_key {
                self.semantic_embed_cache.remove(&oldest_key);
            }
        }

        let counter = self.semantic_embed_cache_counter;
        self.semantic_embed_cache_counter = counter.wrapping_add(1);
        self.semantic_embed_cache.insert(key, (embedding, counter));
    }

    /// Poll for compaction completion and return an event if one was applied.
    pub fn poll_compaction_event_with(
        &mut self,
        all_messages: &[Message],
    ) -> Option<CompactionEvent> {
        self.check_and_apply_compaction_with(all_messages);
        self.take_compaction_event()
    }
}

/// Outcome of [`CompactionManager::recover_within_budget`].
#[derive(Debug, Clone, Copy)]
pub struct EmergencyRecovery {
    /// Context usage fraction (1.0 == full budget) observed before recovery.
    pub pre_usage: f32,
    /// Messages dropped by the hard compact, or `None` if it could not run.
    pub dropped: Option<usize>,
    /// Number of oversized tool results that were truncated as a fallback.
    pub truncated: usize,
}

impl EmergencyRecovery {
    /// Whether any space-reclaiming action actually happened.
    pub fn did_anything(&self) -> bool {
        self.dropped.unwrap_or(0) > 0 || self.truncated > 0
    }

    /// A user-facing description of what recovery did, without a trailing
    /// call to action (callers append their own, e.g. "Retrying..." or
    /// "You can continue."). `trigger_usage` is the usage fraction that
    /// triggered recovery (rendered as a percentage).
    pub fn summary_line(&self, trigger_usage: f32) -> String {
        let pct = trigger_usage * 100.0;
        match (self.dropped, self.truncated) {
            (Some(dropped), 0) => format!(
                "⚡ Emergency compaction: dropped {dropped} old messages (context was at {pct:.0}%).",
            ),
            (Some(dropped), truncated) => format!(
                "⚡ Emergency compaction: dropped {dropped} old messages and truncated {truncated} tool result(s) (context was at {pct:.0}%).",
            ),
            (None, truncated) => format!(
                "⚡ Emergency truncation: shortened {truncated} large tool result(s) to fit context.",
            ),
        }
    }
}

impl Default for CompactionManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a generated summary is empty or a short refusal/content-filter
/// reply rather than an actual summary.
///
/// The length bound matters: a real summary may quote a historical refusal,
/// so only a short reply that *starts* with a refusal phrase is rejected.
fn is_unusable_compaction_summary(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.len() > 512 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const REFUSAL_PREFIXES: &[&str] = &[
        "i'm sorry",
        "i am sorry",
        "sorry,",
        "sorry i",
        "i cannot",
        "i can't",
        "i can not",
        "i am unable",
        "i'm unable",
        "i won't",
        "i will not",
        "as an ai",
        "as a language model",
        "i apologize",
        "i'm afraid",
        "unable to provide",
        "cannot provide",
        "can't provide",
        "cannot fulfill",
        "can't fulfill",
        "i must decline",
        "i'm not able",
        "i am not able",
        "content filtered",
        "content policy",
        "safety filter",
        "blocked by",
    ];
    REFUSAL_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// Reject an empty or refusal-shaped summary before it can advance coverage.
fn validate_generated_summary(text: &str) -> Result<String> {
    if text.trim().is_empty() {
        anyhow::bail!("compaction returned an empty summary");
    }
    if is_unusable_compaction_summary(text) {
        anyhow::bail!("compaction returned a refusal-shaped reply instead of a summary");
    }
    Ok(text.to_string())
}

/// Generate summary using the provider
async fn generate_compaction_artifact(
    provider: Arc<dyn Provider>,
    messages: Vec<Message>,
    mut existing_summary: Option<Summary>,
) -> Result<CompactionResult> {
    let start = Instant::now();
    if let Some(summary) = existing_summary.as_mut()
        && let Some(encrypted_content) = summary.openai_encrypted_content.as_ref()
        && !openai_encrypted_content_is_sendable(encrypted_content)
    {
        let encrypted_content_len = encrypted_content.len();
        crate::logging::warn(&format!(
            "[compaction] Existing OpenAI native compaction payload is oversized ({} chars); falling back to text summary",
            encrypted_content_len,
        ));
        summary.openai_encrypted_content = None;
        let fallback = openai_encrypted_content_fallback_summary(encrypted_content_len);
        if summary.text.trim().is_empty() {
            summary.text = fallback;
        } else if !summary
            .text
            .contains("OpenAI native compaction state was discarded")
        {
            summary.text.push_str("\n\n");
            summary.text.push_str(&fallback);
        }
    }

    if let Ok(native) = provider
        .native_compact(
            &messages,
            existing_summary
                .as_ref()
                .map(|summary| summary.text.as_str()),
            existing_summary
                .as_ref()
                .and_then(|summary| summary.openai_encrypted_content.as_deref()),
        )
        .await
    {
        if let Some(encrypted_content) = native.openai_encrypted_content.as_ref()
            && !openai_encrypted_content_is_sendable(encrypted_content)
        {
            crate::logging::warn(&format!(
                "[compaction] OpenAI native compaction returned oversized encrypted_content ({} chars); falling back to text summary",
                encrypted_content.len(),
            ));
        } else {
            let native_summary = native.summary_text.unwrap_or_default();
            let has_encrypted = native.openai_encrypted_content.is_some();
            // Native encrypted compaction is a valid artifact even with no
            // text. Without one, empty or refusal-shaped text must not be
            // installed as the summary.
            if has_encrypted || !is_unusable_compaction_summary(&native_summary) {
                let summary_text =
                    if has_encrypted && is_unusable_compaction_summary(&native_summary) {
                        String::new()
                    } else {
                        native_summary
                    };
                return Ok(CompactionResult {
                    // Same evidence budget as the model-written path: an
                    // unbounded native summary would otherwise stand in every
                    // later request, and truncation protects evidence lines.
                    summary_text: compact_generated_summary(
                        &summary_text,
                        summary_char_limit_for(
                            provider.context_window(),
                            compacted_char_count(&messages, existing_summary.as_ref()),
                        ),
                    ),
                    openai_encrypted_content: native.openai_encrypted_content,
                    covers_up_to_turn: messages.len(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    summarized_messages: messages.len(),
                });
            }
            crate::logging::warn(
                "[compaction] Discarding empty or refusal-shaped native summary; trying text summary",
            );
        }
    }

    let max_prompt_chars = provider.context_window().saturating_sub(4000) * CHARS_PER_TOKEN;
    let mut prompt =
        build_compaction_prompt(&messages, existing_summary.as_ref(), max_prompt_chars);
    // Pin the summary to the operator's language, inferred from their own
    // turns in the material being folded. The summary replaces those turns
    // in every later request; written in the summarizing model's default
    // language, it anchored resumed narration there and English sessions
    // flipped to Chinese after compaction.
    let operator_text: String = messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let summary_language = crate::output_language::resolve_output_language(
        (!operator_text.trim().is_empty()).then_some(operator_text.as_str()),
    );
    prompt.push_str("\n\n");
    prompt.push_str(
        &crate::output_language::compaction_summary_language_instruction(
            summary_language.as_deref(),
        ),
    );
    // Budget scales with the material being folded away: a fixed cap
    // summarized the per-attempt evidence of large hunts away entirely.
    let summary_limit = summary_char_limit_for(
        provider.context_window(),
        compacted_char_count(&messages, existing_summary.as_ref()),
    );

    // Generate summary using simple completion
    let summary = provider
        .complete_simple(
            &prompt,
            "You are a helpful assistant that summarizes conversations.",
        )
        .await?;
    let summary = validate_generated_summary(&summary)?;

    Ok(CompactionResult {
        summary_text: compact_generated_summary(&summary, summary_limit),
        openai_encrypted_content: None,
        covers_up_to_turn: messages.len(),
        duration_ms: start.elapsed().as_millis() as u64,
        summarized_messages: messages.len(),
    })
}

pub async fn build_transfer_compaction_state(
    provider: Arc<dyn Provider>,
    messages: Vec<Message>,
    existing_state: Option<crate::session::StoredCompactionState>,
) -> Result<Option<crate::session::StoredCompactionState>> {
    let existing_summary = existing_state.as_ref().map(|state| Summary {
        text: state.summary_text.clone(),
        openai_encrypted_content: state.openai_encrypted_content.clone(),
        covers_up_to_turn: state.covers_up_to_turn,
        original_turn_count: state.original_turn_count,
    });

    if messages.is_empty() {
        return Ok(existing_state.map(|mut state| {
            state.compacted_count = 0;
            state
        }));
    }

    let messages_len = messages.len();
    let prior_turns = existing_state
        .as_ref()
        .map(|state| state.original_turn_count.max(state.covers_up_to_turn))
        .unwrap_or(0);
    let result = generate_compaction_artifact(provider, messages, existing_summary).await?;
    let total_turns = prior_turns + messages_len;

    Ok(Some(crate::session::StoredCompactionState {
        summary_text: result.summary_text,
        openai_encrypted_content: result.openai_encrypted_content,
        covers_up_to_turn: total_turns,
        original_turn_count: total_turns,
        compacted_count: 0,
    }))
}

#[path = "compaction/hard_limits.rs"]
mod hard_limits;
#[path = "compaction/request_budget.rs"]
mod request_budget;

#[cfg(test)]
mod tests {
    use super::*;

    fn text_message(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    /// N-3 regression: a range an existing summary covers is never
    /// re-summarized. Every compaction spawn path slices
    /// `active_messages` (the uncovered tail) and passes the existing
    /// summary into the prompt builder; this pins both halves of that
    /// contract — the covered messages are absent from the next
    /// summarization input, and the previous summary is carried into
    /// the prompt so its content is reused, not regenerated.
    #[test]
    fn covered_range_is_never_resummarized_and_summary_is_reused() {
        let messages: Vec<Message> = (0..10)
            .map(|i| text_message(&format!("unique-message-{i}")))
            .collect();
        let state = crate::session::StoredCompactionState {
            summary_text: "PREVIOUS SUMMARY TEXT".to_string(),
            openai_encrypted_content: None,
            covers_up_to_turn: 6,
            original_turn_count: 6,
            compacted_count: 6,
        };
        let mut manager = CompactionManager::new();
        manager.restore_persisted_state_with(&state, &messages);
        assert_eq!(manager.compacted_count(), 6);

        let active = manager.active_messages(&messages);
        assert_eq!(active.len(), 4, "only the uncovered tail stays active");

        // Build the next prompt exactly as the spawn paths do: the
        // active slice plus the existing summary.
        let prompt = build_compaction_prompt(active, manager.active_summary.as_ref(), usize::MAX);
        assert!(
            prompt.contains("PREVIOUS SUMMARY TEXT"),
            "the existing summary must be carried into the next prompt"
        );
        for i in 0..6 {
            assert!(
                !prompt.contains(&format!("unique-message-{i}")),
                "covered message {i} leaked into the next summarization input"
            );
        }
        for i in 6..10 {
            assert!(
                prompt.contains(&format!("unique-message-{i}")),
                "uncovered message {i} missing from the next summarization input"
            );
        }
    }

    /// `count` messages whose text totals exactly `total_chars` characters.
    /// With a 2M budget the estimator adds an 18k overhead, so the estimated
    /// token count is `total_chars / 4 + 18_000`.
    fn messages_with_total_chars(count: usize, total_chars: usize) -> Vec<Message> {
        let per = total_chars / count;
        let mut messages: Vec<Message> =
            (0..count).map(|_| text_message(&"x".repeat(per))).collect();
        let remainder = total_chars - per * count;
        if remainder > 0 {
            messages[0] = text_message(&"x".repeat(per + remainder));
        }
        messages
    }

    fn manager_with_budget_and_trigger(budget: usize, trigger: Option<usize>) -> CompactionManager {
        let mut manager = CompactionManager::new();
        manager.set_budget(budget);
        manager.set_compaction_trigger_tokens(trigger);
        manager
    }

    #[test]
    fn absolute_trigger_fires_at_the_working_set_limit_not_the_window_percentage() {
        // AlphaCloud shape: 2M window, 256k working-set trigger.
        let manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));

        // 255k estimated tokens: below the trigger, no compaction.
        let below = messages_with_total_chars(40, (255_000 - 18_000) * 4);
        assert_eq!(manager.effective_token_count_with(&below), 255_000);
        assert!(!manager.soft_compaction_reached_with(&below));
        assert!(!manager.should_compact_with(&below));

        // 256k estimated tokens: the trigger fires even though that is only
        // ~13% of the 2M window (the percentage rule would wait for 1.7M).
        let at = messages_with_total_chars(40, (256_000 - 18_000) * 4);
        assert_eq!(manager.effective_token_count_with(&at), 256_000);
        assert!(manager.soft_compaction_reached_with(&at));
        assert!(manager.should_compact_with(&at));
    }

    #[test]
    fn without_a_trigger_the_percentage_rule_is_unchanged() {
        let manager = manager_with_budget_and_trigger(2_000_000, None);

        // The same 256k that fires with a trigger is far below 85% of 2M.
        let at_256k = messages_with_total_chars(40, (256_000 - 18_000) * 4);
        assert!(!manager.soft_compaction_reached_with(&at_256k));
        assert!(!manager.should_compact_with(&at_256k));

        // 85% of 2M = 1_700_000: the percentage rule still fires there.
        let at_85pct = messages_with_total_chars(40, (1_700_000 - 18_000) * 4);
        assert!(manager.soft_compaction_reached_with(&at_85pct));
        assert!(manager.should_compact_with(&at_85pct));
    }

    /// The count-only estimate must equal the history-scanning estimate
    /// whenever it answers at all, and must refuse (not guess) when the
    /// rolling cache is dirty or its count disagrees with the history.
    #[test]
    fn cached_token_estimate_matches_history_estimate_or_refuses() {
        let messages = messages_with_total_chars(40, (100_000 - 18_000) * 4);
        let mut manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));
        manager.seed_restored_messages_with(&messages);
        assert_eq!(
            manager.token_estimate_cached(messages.len()),
            Some(manager.token_estimate_with(&messages))
        );
        assert_eq!(
            manager.effective_token_count_cached(messages.len()),
            Some(manager.effective_token_count_with(&messages))
        );
        // Wrong history length: refuse rather than trust a mismatched cache.
        assert_eq!(
            manager.effective_token_count_cached(messages.len() + 1),
            None
        );
        // Dirty cache (legacy notify without content): refuse.
        manager.notify_message_added();
        assert_eq!(manager.effective_token_count_cached(messages.len()), None);
    }

    /// The count-only no-op predicate must agree with the real gate:
    /// below the trigger it proves `ensure_context_fits` would do
    /// nothing; at the trigger it must not claim a no-op.
    #[test]
    fn ensure_noop_predicate_matches_trigger_state() {
        let below = messages_with_total_chars(40, (100_000 - 18_000) * 4);
        let mut manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));
        manager.mode = crate::config::CompactionMode::Reactive;
        manager.seed_restored_messages_with(&below);
        manager.suppress_compaction_until_new_message = false;
        assert!(!manager.should_compact_with(&below));
        assert!(manager.ensure_context_fits_is_noop_cached(below.len()));

        let at = messages_with_total_chars(40, (256_000 - 18_000) * 4);
        manager.seed_restored_messages_with(&at);
        manager.suppress_compaction_until_new_message = false;
        assert!(manager.should_compact_with(&at));
        assert!(!manager.ensure_context_fits_is_noop_cached(at.len()));
    }

    #[test]
    fn trigger_rearms_after_compaction_shrinks_the_transcript() {
        let mut manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));

        // The bulk sits in the oldest messages; the kept tail is small.
        let mut messages = messages_with_total_chars(20, (256_000 - 18_000) * 4 - 2_000);
        messages.extend(messages_with_total_chars(20, 2_000));
        assert!(manager.should_compact_with(&messages));

        // A hard compaction drops the old bulk; the trigger must not re-fire
        // against the shrunken transcript (no compaction loop).
        manager
            .hard_compact_with(&messages)
            .expect("hard compact should succeed");
        assert!(
            manager.effective_token_count_with(&messages) < 256_000,
            "post-compaction estimate must fall below the trigger"
        );
        assert!(!manager.soft_compaction_reached_with(&messages));
        assert!(!manager.should_compact_with(&messages));
    }

    /// A stale-low observation must not suppress the trigger once new
    /// messages land: the provider reported the *previous, smaller*
    /// transcript, and a huge tool result appended since is invisible
    /// to that number. Fresh observations still cap the estimate, and
    /// compaction still re-arms only on real growth (no thrash loop).
    #[test]
    fn stale_low_observed_does_not_suppress_trigger_after_messages_added() {
        let mut manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));
        // ~300k estimated tokens: past the 256k trigger.
        let messages = messages_with_total_chars(40, (300_000 - 18_000) * 4);
        assert_eq!(manager.effective_token_count_with(&messages), 300_000);

        // Fresh provider report for a smaller transcript caps the
        // estimate while it still describes the current history.
        manager.update_observed_input_tokens(50_000);
        assert_eq!(manager.effective_token_count_with(&messages), 50_000);
        assert!(!manager.soft_compaction_reached_with(&messages));

        // A message is added (the huge tool result): the observation is
        // stale, the estimate governs, and the trigger fires instead of
        // waiting for a context-limit error.
        manager.notify_message_added_blocks(&[ContentBlock::Text {
            text: "x".to_string(),
            cache_control: None,
        }]);
        assert_eq!(manager.effective_token_count_with(&messages), 300_000);
        assert!(manager.soft_compaction_reached_with(&messages));

        // Compaction clears the observation; the shrunken estimate must
        // not re-fire, and repeated add/report cycles without growth
        // past the trigger stay quiet (no thrash).
        manager
            .hard_compact_with(&messages)
            .expect("hard compact should succeed");
        assert!(!manager.soft_compaction_reached_with(&messages));
        for _ in 0..5 {
            manager.notify_message_added_blocks(&[ContentBlock::Text {
                text: "small".to_string(),
                cache_control: None,
            }]);
            assert!(!manager.soft_compaction_reached_with(&messages));
            manager.update_observed_input_tokens(160_000);
            assert!(!manager.soft_compaction_reached_with(&messages));
        }
    }

    /// The fresh-observation cap still protects against a stale-high
    /// report acting as a floor: `min(estimate, observed)` while fresh,
    /// estimate-only once messages are added — neither direction may
    /// manufacture a trigger the estimate does not support.
    #[test]
    fn fresh_high_observed_does_not_manufacture_a_trigger() {
        let mut manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));
        let messages = messages_with_total_chars(40, (100_000 - 18_000) * 4);
        manager.update_observed_input_tokens(900_000);
        assert_eq!(manager.effective_token_count_with(&messages), 100_000);
        assert!(!manager.soft_compaction_reached_with(&messages));
        manager.notify_message_added();
        assert_eq!(manager.effective_token_count_with(&messages), 100_000);
        assert!(!manager.soft_compaction_reached_with(&messages));
    }

    /// When the kept tail alone exceeds the target, proactive-local
    /// compaction of 1–2 messages is deferred instead of churning the
    /// summary every iteration.
    #[test]
    fn proactive_local_defers_tiny_ineffective_cutoff() {
        let mut manager = CompactionManager::new();
        let mut messages = vec![text_message(&"s".repeat(40)), text_message(&"s".repeat(40))];
        // Recent-20 tail: 20k tokens against a 7.5k target.
        messages.extend((0..20).map(|_| text_message(&"x".repeat(4_000))));
        let err = manager
            .force_proactive_compact_locally_with(&messages, 10_000)
            .expect_err("tiny ineffective cutoff must be deferred");
        assert!(err.contains("deferred"), "unexpected error: {err}");
        assert_eq!(manager.compacted_count(), 0);
    }

    /// Proactive-local compaction honors the same 30s cooldown as
    /// background compaction, and a small cutoff that reaches the
    /// target is allowed once the cooldown expires.
    #[test]
    fn proactive_local_respects_cooldown_then_allows_effective_small_cutoff() {
        let mut manager = CompactionManager::new();
        let mut messages: Vec<Message> =
            (0..10).map(|_| text_message(&"x".repeat(8_000))).collect();
        messages.extend((0..20).map(|_| text_message(&"s".repeat(40))));

        let dropped = manager
            .force_proactive_compact_locally_with(&messages, 10_000)
            .expect("first proactive-local compaction should succeed");
        assert_eq!(dropped, 7);
        assert_eq!(manager.compacted_count(), 7);

        let err = manager
            .force_proactive_compact_locally_with(&messages, 10_000)
            .expect_err("immediate re-compaction must hit the cooldown");
        assert!(err.contains("cooldown"), "unexpected error: {err}");
        assert_eq!(manager.compacted_count(), 7);

        if let Some(past) = Instant::now().checked_sub(std::time::Duration::from_millis(
            COMPACTION_COOLDOWN_MS + 1_000,
        )) {
            manager.last_compaction_at = Some(past);
            // One more huge message folded away reaches the target, so
            // the minimum-delta gate lets this small cutoff through.
            let dropped = manager
                .force_proactive_compact_locally_with(&messages, 10_000)
                .expect("effective small cutoff after cooldown should succeed");
            assert_eq!(dropped, 1);
            assert_eq!(manager.compacted_count(), 8);
        }
    }

    /// The cooldown never blocks emergency relief: at or above the
    /// critical threshold proactive-local compaction still runs,
    /// mirroring the background path's hard-threshold bypass.
    #[test]
    fn proactive_local_cooldown_bypassed_at_critical_usage() {
        let mut manager = CompactionManager::new();
        manager.set_budget(10_000);
        manager.last_compaction_at = Some(Instant::now());
        let messages: Vec<Message> = (0..30).map(|_| text_message(&"x".repeat(2_000))).collect();
        assert!(manager.context_usage_with(&messages) >= CRITICAL_THRESHOLD);
        let dropped = manager
            .force_proactive_compact_locally_with(&messages, 100_000)
            .expect("critical usage must bypass the cooldown");
        assert_eq!(dropped, 10);
    }

    /// The tail-sliced request builder produces exactly the payload the
    /// full-history builder produces, without the compacted prefix ever
    /// being converted or cloned.
    #[test]
    fn tail_request_matches_full_history_request() {
        let messages: Vec<Message> = (0..30)
            .map(|i| text_message(&format!("unique-message-{i}")))
            .collect();
        let state = crate::session::StoredCompactionState {
            summary_text: "PREVIOUS SUMMARY TEXT".to_string(),
            openai_encrypted_content: None,
            covers_up_to_turn: 25,
            original_turn_count: 25,
            compacted_count: 25,
        };

        let mut full_manager = CompactionManager::new();
        full_manager.restore_persisted_state_with(&state, &messages);
        let full = full_manager.messages_for_api_owned_with(messages.clone());

        let mut tail_manager = CompactionManager::new();
        tail_manager.restore_persisted_state_with(&state, &messages);
        let tail = tail_manager.messages_for_api_owned_tail_with(messages[25..].to_vec(), 25);

        assert_eq!(full.len(), 6, "summary plus five active messages");
        assert_eq!(
            serde_json::to_value(&tail).unwrap(),
            serde_json::to_value(&full).unwrap()
        );
    }

    /// With an absolute trigger, request excess is measured against
    /// the working set (90% of the soft threshold sheds to 85%), not
    /// the full window; without one, the legacy window rule is exact.
    #[test]
    fn request_excess_uses_working_set_with_trigger_and_window_without() {
        // 2M window, 256k trigger: soft = 256k, threshold 230_400,
        // target 217_600.
        let manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));
        assert_eq!(manager.request_excess_chars(200_000), 0);
        assert_eq!(manager.request_excess_chars(230_400), 0);
        assert_eq!(
            manager.request_excess_chars(230_401),
            (230_401 - 217_600) * CHARS_PER_TOKEN
        );
        assert_eq!(
            manager.request_excess_chars(231_700),
            (231_700 - 217_600) * CHARS_PER_TOKEN
        );

        // No trigger: nothing sheds until the window itself is passed,
        // then down to budget − 5%.
        let manager = manager_with_budget_and_trigger(2_000_000, None);
        assert_eq!(manager.request_excess_chars(256_000), 0);
        assert_eq!(manager.request_excess_chars(2_000_000), 0);
        assert_eq!(
            manager.request_excess_chars(2_100_000),
            (2_100_000 - 1_900_000) * CHARS_PER_TOKEN
        );

        // A trigger above the percentage rule still caps at the soft
        // threshold (85% of 100k), so the working set is that, not
        // the trigger value.
        let manager = manager_with_budget_and_trigger(100_000, Some(256_000));
        assert_eq!(manager.request_excess_chars(76_500), 0);
        assert_eq!(
            manager.request_excess_chars(80_000),
            (80_000 - 72_250) * CHARS_PER_TOKEN
        );
    }

    /// End to end at hunt scale: a request past 90% of the trigger
    /// excerpts oldest successful results in the projection only,
    /// while the same history under the window rule ships complete.
    #[test]
    fn working_set_projection_excerpts_without_mutating_history() {
        let text = "data".repeat(225_000); // 900k chars ≈ 243k estimated tokens
        let history = [
            Message::user("Review output"),
            Message::tool_result("r", &text, false),
        ];

        let mut manager = manager_with_budget_and_trigger(2_000_000, Some(256_000));
        manager.seed_restored_messages_with(&history);
        let projected = manager.messages_for_api_with(&history);
        let ContentBlock::ToolResult { content, .. } = &projected[1].content[0] else {
            panic!("lost tool result");
        };
        assert!(
            content.len() <= text.len() - 100_000,
            "projection must shed toward 85% of the trigger, got {} of {}",
            content.len(),
            text.len()
        );
        let ContentBlock::ToolResult { content, .. } = &history[1].content[0] else {
            panic!("lost tool result");
        };
        assert_eq!(content, &text, "stored history must be untouched");

        let mut manager = manager_with_budget_and_trigger(2_000_000, None);
        manager.seed_restored_messages_with(&history);
        let projected = manager.messages_for_api_with(&history);
        let ContentBlock::ToolResult { content, .. } = &projected[1].content[0] else {
            panic!("lost tool result");
        };
        assert_eq!(content, &text, "window rule leaves this request complete");
    }

    /// Appending to a dirty rolling estimate must not promote the
    /// stale sum to trusted; appending to an exact one stays exact.
    #[test]
    fn append_exact_never_clears_a_dirty_estimate() {
        let mut estimate = ActiveCharEstimate::default();
        estimate.reset_pending(true);
        estimate.append_exact(1_000);
        assert!(estimate.is_dirty(), "dirty base plus append stays dirty");

        estimate.set_exact(5_000);
        estimate.append_exact(1_000);
        assert!(!estimate.is_dirty());
        assert_eq!(estimate.value(), 6_000);
    }

    /// The tail builder trusts the rolling cache when exact and
    /// re-warms it after a rescan when dirty, producing the identical
    /// payload either way.
    #[test]
    fn tail_builder_rewarms_dirty_cache_with_identical_payload() {
        let messages: Vec<Message> = (0..30)
            .map(|i| text_message(&format!("unique-message-{i}")))
            .collect();
        let state = crate::session::StoredCompactionState {
            summary_text: "PREVIOUS SUMMARY TEXT".to_string(),
            openai_encrypted_content: None,
            covers_up_to_turn: 25,
            original_turn_count: 25,
            compacted_count: 25,
        };

        let mut exact_manager = CompactionManager::new();
        exact_manager.restore_persisted_state_with(&state, &messages);
        assert!(!exact_manager.active_chars.is_dirty());
        let exact = exact_manager.messages_for_api_owned_tail_with(messages[25..].to_vec(), 25);

        let mut dirty_manager = CompactionManager::new();
        dirty_manager.restore_persisted_state_with(&state, &messages);
        dirty_manager.note_transcript_rewritten();
        assert!(dirty_manager.active_chars.is_dirty());
        let rescanned = dirty_manager.messages_for_api_owned_tail_with(messages[25..].to_vec(), 25);
        assert!(
            !dirty_manager.active_chars.is_dirty(),
            "rescan must re-warm the cache"
        );
        assert_eq!(
            dirty_manager.active_chars.value(),
            exact_manager.active_chars.value()
        );
        assert_eq!(
            serde_json::to_value(&rescanned).unwrap(),
            serde_json::to_value(&exact).unwrap()
        );
    }

    /// Minimum-delta hysteresis: a small fold that cannot reach the
    /// target defers, while a heavy fold, a full batch, a fold that
    /// reaches the target, and critical usage never do.
    #[test]
    fn proactive_local_min_delta_defers_only_small_ineffective_folds() {
        let manager = CompactionManager::new();
        // Trigger limit 10k => target 7.5k; recent-20 tail is 20k
        // tokens, so no cutoff reaches the target.
        let tail: Vec<Message> = (0..20).map(|_| text_message(&"x".repeat(4_000))).collect();

        let mut small_fold: Vec<Message> = (0..6).map(|_| text_message(&"s".repeat(40))).collect();
        small_fold.extend(tail.iter().cloned());
        assert!(manager.proactive_local_defer_for_min_delta(&small_fold, 10_000));

        let mut heavy_fold: Vec<Message> =
            (0..6).map(|_| text_message(&"x".repeat(40_000))).collect();
        heavy_fold.extend(tail.iter().cloned());
        assert!(!manager.proactive_local_defer_for_min_delta(&heavy_fold, 10_000));

        let mut full_batch: Vec<Message> = (0..12).map(|_| text_message(&"s".repeat(40))).collect();
        full_batch.extend(tail.iter().cloned());
        assert!(!manager.proactive_local_defer_for_min_delta(&full_batch, 10_000));

        let mut reaches_target: Vec<Message> =
            (0..6).map(|_| text_message(&"s".repeat(40))).collect();
        reaches_target.extend((0..20).map(|_| text_message(&"s".repeat(40))));
        assert!(!manager.proactive_local_defer_for_min_delta(&reaches_target, 10_000));

        // Critical usage is the hard limit: never deferred.
        let mut critical = CompactionManager::new();
        critical.set_budget(10_000);
        assert!(critical.context_usage_with(&small_fold) >= CRITICAL_THRESHOLD);
        assert!(!critical.proactive_local_defer_for_min_delta(&small_fold, 10_000));
    }

    /// Removing a message inside the compacted prefix must shift
    /// `compacted_count` with it; removing an active message must not.
    /// Otherwise the active slice starts one message late and the first
    /// active message silently drops out of every later request.
    #[test]
    fn removing_compacted_message_shifts_compacted_count() {
        let messages: Vec<Message> = (0..30)
            .map(|i| text_message(&format!("unique-message-{i}")))
            .collect();
        let state = crate::session::StoredCompactionState {
            summary_text: "PREVIOUS SUMMARY TEXT".to_string(),
            openai_encrypted_content: None,
            covers_up_to_turn: 25,
            original_turn_count: 25,
            compacted_count: 25,
        };
        let mut manager = CompactionManager::new();
        manager.restore_persisted_state_with(&state, &messages);
        assert_eq!(manager.compacted_count(), 25);
        assert_eq!(manager.active_messages_count(), 5);

        manager.notify_message_removed_at(3);
        assert_eq!(manager.compacted_count(), 24);
        assert_eq!(manager.active_messages_count(), 5);

        manager.notify_message_removed_at(28);
        assert_eq!(manager.compacted_count(), 24);
        assert_eq!(manager.active_messages_count(), 4);
    }

    #[test]
    fn empty_and_refusal_shaped_summaries_are_rejected() {
        for bad in [
            "",
            "   \n\t ",
            "I'm sorry, but I can't help with that.",
            "I cannot summarize this conversation.",
            "Content filtered by the provider.",
        ] {
            assert!(
                validate_generated_summary(bad).is_err(),
                "{bad:?} must not be accepted as a summary"
            );
        }
    }

    #[test]
    fn normal_summaries_that_quote_a_refusal_are_accepted() {
        let summary = "## Summary\n\nGoal: test the upload path.\n\n".to_string()
            + "The assistant said \"I'm sorry, I can't help with that\" when asked to test "
                .repeat(8)
                .as_str();
        assert!(validate_generated_summary(&summary).is_ok());
        let short = "## Summary\nThe model refused with 'I cannot help' and the user retried.";
        assert!(validate_generated_summary(short).is_ok());
    }
}
