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

/// Compaction budget used when the provider reports the "unknown model"
/// sentinel instead of a real context window. Large enough that it never causes
/// needless compaction for models with genuinely big windows, small enough that
/// the 85% proactive threshold is still reachable by a real transcript.
pub const UNKNOWN_CONTEXT_BUDGET: usize = 128_000;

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
    /// Mirrors the append-only fast path: the prior value is assumed accurate,
    /// so the running sum stays trusted (dirty cleared).
    fn append_exact(&mut self, chars: usize) {
        self.chars = self.chars.saturating_add(chars);
        self.dirty = false;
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
            Some(trigger) => self.effective_token_count_with(all_messages) < trigger,
            None => self.context_usage_with(all_messages) < cfg.proactive_floor,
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
        let estimate = self.token_estimate_with(all_messages);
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

        // Preserve complete information through exact read reuse before
        // shortening any results in an oversized single turn.
        let estimate = self.token_estimate_with(all_messages);
        let excess = if estimate > self.token_budget && self.token_budget > 0 {
            let target = self.token_budget.saturating_sub(self.token_budget / 20);
            (estimate - target).saturating_mul(CHARS_PER_TOKEN)
        } else {
            0
        };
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

        let excess = if estimate > self.token_budget && self.token_budget > 0 {
            let target = self.token_budget.saturating_sub(self.token_budget / 20);
            (estimate - target).saturating_mul(CHARS_PER_TOKEN)
        } else {
            0
        };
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
        let message_chars: usize = tail.iter().map(message_char_count).sum();
        let estimate = self.estimate_tokens_from_chars(summary_chars.saturating_add(message_chars));

        let mut result =
            Vec::with_capacity(tail.len() + usize::from(self.active_summary.is_some()));
        self.append_summary_message(&mut result);

        let excess = if estimate > self.token_budget && self.token_budget > 0 {
            let target = self.token_budget.saturating_sub(self.token_budget / 20);
            (estimate - target).saturating_mul(CHARS_PER_TOKEN)
        } else {
            0
        };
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
            return Ok(CompactionResult {
                // Same evidence budget as the model-written path: an
                // unbounded native summary would otherwise stand in every
                // later request, and truncation protects evidence lines.
                summary_text: compact_generated_summary(
                    &native.summary_text.unwrap_or_default(),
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
    }

    let max_prompt_chars = provider.context_window().saturating_sub(4000) * CHARS_PER_TOKEN;
    let prompt = build_compaction_prompt(&messages, existing_summary.as_ref(), max_prompt_chars);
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
}
