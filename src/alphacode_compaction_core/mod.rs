use crate::alphacode_message_types::{ContentBlock, Message, Role};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// Default token budget (200k tokens - matches Claude's actual context limit)
pub const DEFAULT_TOKEN_BUDGET: usize = 100_000;

/// Trigger compaction at this percentage of budget
pub const COMPACTION_THRESHOLD: f32 = 0.85;

/// If context is above this threshold when compaction starts, do a synchronous
/// hard-compact (drop old messages) so the API call doesn't fail.
pub const CRITICAL_THRESHOLD: f32 = 0.95;

/// Minimum threshold for manual compaction (can compact at any time above this)
pub const MANUAL_COMPACT_MIN_THRESHOLD: f32 = 0.10;

/// Keep this many recent turns verbatim (not summarized). Increased from 15
/// to 20 to preserve more context during compaction, reducing information loss
/// and improving accuracy on multi-step tasks.
pub const RECENT_TURNS_TO_KEEP: usize = 20;

/// Absolute minimum turns to keep during emergency compaction
pub const MIN_TURNS_TO_KEEP: usize = 2;

/// Max chars for a single tool result during emergency truncation. Increased
/// from 8000 to 10000 to preserve more tool output context during compaction.
pub const EMERGENCY_TOOL_RESULT_MAX_CHARS: usize = 10_000;

/// Max chars to keep for an inline image payload during emergency recovery.
/// Images are usually base64 screenshots; at hard-threshold time the useful
/// state should be represented by nearby tool text/summary, not by replaying a
/// huge raw image in the recent tail.
pub const EMERGENCY_IMAGE_MAX_CHARS: usize = 1024;

/// Approximate maximum request body size (in base64 characters) we aim to keep
/// the transcript under when recovering from a provider "request too large" /
/// 413 payload error. Anthropic rejects requests whose serialized body exceeds
/// roughly 32 MB; this distinct failure mode is driven almost entirely by inline
/// base64 images, which the normal token-budget accounting deliberately
/// undercounts (see `IMAGE_TOKEN_COST`). We target a conservative budget well
/// under the hard provider cap so a single retry reliably fits.
pub const PAYLOAD_IMAGE_CHAR_BUDGET: usize = 12 * 1024 * 1024;

/// Approximate chars per token for estimation
pub const CHARS_PER_TOKEN: usize = 4;

/// Approximate token cost charged for a single inline image.
///
/// Image content blocks carry base64-encoded payloads that are often hundreds
/// of kilobytes. Counting that raw base64 length as message text (len / 4)
/// massively overestimates the real context cost: providers tokenize images by
/// resolution, not by transport-encoded byte length, and a typical screenshot
/// costs on the order of ~1-2k tokens regardless of base64 size. Using the raw
/// length caused the token estimate to balloon far above the real
/// provider-observed input, spuriously tripping the compaction threshold and
/// driving repeated back-to-back ("triple") compactions that could not bring
/// the estimate down because the images stayed in the recent kept turns.
///
/// We charge a flat, slightly conservative per-image token budget instead.
pub const IMAGE_TOKEN_COST: usize = 1_600;

/// Fixed token overhead for system prompt + tool definitions.
/// These are not counted in message content but do count toward the context limit.
/// Estimated conservatively for the system/project guidance and 50+ tool schemas.
pub const SYSTEM_OVERHEAD_TOKENS: usize = 18_000;

/// Rolling window size for token history (proactive/semantic modes)
pub const TOKEN_HISTORY_WINDOW: usize = 20;

/// Maximum characters to embed per message (first N chars capture semantic content)
pub const EMBED_MAX_CHARS_PER_MSG: usize = 512;

/// Rolling window of per-turn embeddings used for topic-shift detection
pub const EMBEDDING_HISTORY_WINDOW: usize = 10;

/// Per-manager semantic embedding cache capacity.
pub const SEMANTIC_EMBED_CACHE_CAPACITY: usize = 256;

/// Cosine similarity threshold for detecting topic shifts (lower = more sensitive)
pub const TOPIC_SHIFT_THRESHOLD: f32 = 0.3;

/// Minimum messages between topic-shift detections (prevents noise)
pub const TOPIC_SHIFT_MIN_MESSAGES: usize = 3;

/// Importance score thresholds for message retention
pub const IMPORTANCE_CRITICAL: f32 = 0.8;
pub const IMPORTANCE_HIGH: f32 = 0.6;
pub const IMPORTANCE_MEDIUM: f32 = 0.4;
pub const IMPORTANCE_LOW: f32 = 0.2;

/// Maximum ratio of important messages to keep during compaction
pub const IMPORTANT_MESSAGE_KEEP_RATIO: f32 = 0.3;

/// Adaptive threshold adjustment factor based on task complexity
pub const ADAPTIVE_THRESHOLD_STEP: f32 = 0.05;

/// Maximum adaptive threshold upper bound
pub const ADAPTIVE_THRESHOLD_MAX: f32 = 0.95;

/// Minimum adaptive threshold lower bound
pub const ADAPTIVE_THRESHOLD_MIN: f32 = 0.70;

/// Rolling window for tracking compaction quality metrics
pub const QUALITY_METRICS_WINDOW: usize = 10;

/// Base cap for a model-generated compaction summary. The summary is
/// injected into every later request, so an unbounded verbose summary keeps
/// costing tokens for the rest of the session and crowds out live work
/// context. This is the cap for ordinary compactions; a compaction that
/// folds away a very large transcript earns a larger evidence budget via
/// [`summary_char_limit_for`], because a fixed 1,800 chars cannot carry the
/// per-attempt evidence of a 200k-token hunt — it summarized the evidence
/// away and the resumed session re-probed dead ends.
pub const SUMMARY_MAX_CHARS: usize = 1_800;

/// Absolute ceiling for an evidence-bearing summary, however large the
/// compacted transcript was (~4k tokens of standing context).
pub const SUMMARY_HARD_MAX_CHARS: usize = 16_000;

/// Retention divisor for the evidence budget: the summary may keep roughly
/// 1 char per this many compacted chars (a 96% reduction) before the hard
/// ceiling applies.
pub const SUMMARY_RETENTION_DIVISOR: usize = 25;

/// Lower bound for [`summary_char_limit`] so even small context windows keep
/// the objective and next action.
const SUMMARY_MIN_CHARS: usize = 800;

/// Character allowance for a generated summary at a given context window:
/// roughly 1% of the window in equivalent chars, clamped to a compact bound.
pub fn summary_char_limit(context_window_tokens: usize) -> usize {
    (context_window_tokens.saturating_mul(CHARS_PER_TOKEN) / 100)
        .clamp(SUMMARY_MIN_CHARS, SUMMARY_MAX_CHARS)
}

/// Summary budget relative to what is being compacted.
///
/// The fixed base cap made large compactions near-useless: ~231k tokens
/// retained in the tail while the folded history collapsed into a
/// ~3k-char prose summary with no per-attempt evidence. The budget now
/// scales with the compacted material (1/[`SUMMARY_RETENTION_DIVISOR`]
/// retained, so the reduction stays meaningful), bounded by 5% of the
/// context window and [`SUMMARY_HARD_MAX_CHARS`], and never more than a
/// quarter of the compacted size — compaction must always shrink.
pub fn summary_char_limit_for(context_window_tokens: usize, compacted_chars: usize) -> usize {
    let base = summary_char_limit(context_window_tokens);
    let relative = compacted_chars / SUMMARY_RETENTION_DIVISOR;
    let window_cap = (context_window_tokens.saturating_mul(CHARS_PER_TOKEN) / 20)
        .clamp(SUMMARY_MAX_CHARS, SUMMARY_HARD_MAX_CHARS);
    let mut limit = base.max(relative).min(window_cap);
    if compacted_chars > 0 {
        limit = limit.min((compacted_chars / 4).max(SUMMARY_MIN_CHARS));
    }
    limit.max(SUMMARY_MIN_CHARS)
}

/// Fill the `{summary_char_budget}` placeholder in a summary prompt
/// template with the concrete character budget for this compaction, so the
/// model is told the same limit the result will be truncated to.
pub fn summary_prompt_with_budget(template: &str, limit_chars: usize) -> String {
    template.replace("{summary_char_budget}", &limit_chars.to_string())
}

pub const SUMMARY_PROMPT: &str = r#"Summarize this conversation for continuing the work. Write the summary in the same language the operator writes in, including headings and bullets; never switch language in the summary, even if quoted material is in another language. Use terse Markdown bullets; no preamble, closing remarks, code, tool-call logs, or intermediate reasoning. Raw errors are banned except one exact first error line for the current blocker or last failed check — that line verbatim, nothing around it. Omit empty sections and never repeat a fact across sections. Hard limit: {summary_char_budget} characters. Spend the budget on the evidence ledger first, then findings/blocked, then prose sections; cut prose before cutting evidence.

Sections:
- **Context:** current work and why (one sentence)
- **Persistent objective:** original user goal and measurable success criteria; never replace it with a narrower subtask
- **User preferences:** user-stated constraints/requirements VERBATIM
- **Evidence ledger:** one line per surface/attempt, exactly `surface-or-endpoint | attempt | result (status/evidence) | reopen: <condition or never>`. Preserve every distinct attempt outcome, including negative results; merge only exact repeats, with a count. Never collapse different endpoints, parameters, or auth states into one line.
- **Findings:** every CONFIRMED or CANDIDATE finding with id/title and its evidence pointer. Never drop, downgrade, or mark a finding resolved without evidence in the transcript.
- **Blocked:** one line per blocked item, exactly `item | blocker | reopen: <condition>`. Never omit a blocked item or its reopen condition.
- **What we did:** outcomes only; reference file paths once with what changed, never file content
- **Current state:** what works, is broken, or is unverified; exact next step. For coding work include branch, changed files, and the last test/check command with its proven outcome (passed/failed/not recorded — never assume green)
- **Key decisions:** chosen approach + WHY
- **Files modified:** compact path list only (one line, each path once)
- **Lessons learned:** reusable gotchas or workarounds only
- **Active tasks:** unfinished work and blockers

If a [hunt-state-pin] message is present, it already carries scope, coverage, findings, and blocked state deterministically: do not repeat those sections from the pin; the evidence ledger covers only attempts/evidence not already in the pin. If a [working-state-pin] message is present, it already carries goal, todos, branch, changed files and last verification deterministically: do not repeat those from the pin either. Carry every decision's rationale (WHY) and focus on what is needed to CONTINUE, not to relive the work."#;

/// Enhanced summary prompt for topic-aware compaction with multiple topics
pub const TOPIC_AWARE_SUMMARY_PROMPT: &str = r#"Summarize this conversation by distinct topics, most relevant first. Write the summary in the same language the operator writes in, including headings and bullets; never switch language in the summary, even if quoted material is in another language. Use terse Markdown bullets; no preamble, closing remarks, code, or tool-call logs. Raw errors are banned except one exact first error line for the current blocker or last failed check, verbatim. Omit empty sections. Hard limit: {summary_char_budget} characters. Spend the budget on evidence first; cut prose before cutting evidence.

For each topic:
**Topic: [Name]**
- Goal, key decisions + WHY, files touched (paths only, once), current status
- Evidence ledger lines, exactly `surface-or-endpoint | attempt | result (status/evidence) | reopen: <condition or never>`: every distinct attempt outcome including negatives; merge only exact repeats, with a count

Then add only if applicable:
- **Persistent objective:** original user goal and measurable success criteria, distinct from any subtopic
- **Findings:** every CONFIRMED or CANDIDATE finding with id/title and evidence pointer; never drop or downgrade one
- **Blocked:** `item | blocker | reopen: <condition>` per blocked item; never omit a blocked item or its reopen condition
- **Cross-cutting concerns:** decisions or patterns spanning topics
- **User preferences:** user-stated constraints/requirements VERBATIM
- **Unfinished work:** open tasks and blockers needed to CONTINUE

If a [hunt-state-pin] message is present, do not repeat its scope/coverage/findings/blocked sections; ledger only attempts/evidence not already in the pin. If a [working-state-pin] message is present, do not repeat its goal/todos/branch/changed-files/last-verification either. For coding work keep branch, changed files, and last test/check outcome (proven, never assumed). Group by topic, not chronology. Preserve ALL user-stated constraints verbatim and keep decision rationale (WHY)."#;

/// A completed summary covering turns up to a certain point
#[derive(Debug, Clone)]
pub struct Summary {
    pub text: String,
    pub openai_encrypted_content: Option<String>,
    pub covers_up_to_turn: usize,
    pub original_turn_count: usize,
}

/// Event emitted when compaction is applied
#[derive(Debug, Clone)]
pub struct CompactionEvent {
    pub trigger: String,
    pub pre_tokens: Option<u64>,
    pub post_tokens: Option<u64>,
    pub tokens_saved: Option<u64>,
    pub duration_ms: Option<u64>,
    pub messages_dropped: Option<usize>,
    pub messages_compacted: Option<usize>,
    pub summary_chars: Option<usize>,
    pub active_messages: Option<usize>,
}

/// What happened when ensure_context_fits was called
#[derive(Debug, Clone, PartialEq)]
pub enum CompactionAction {
    /// Nothing needed, context is fine.
    None,
    /// Background summarization started.
    BackgroundStarted { trigger: String },
    /// Emergency hard compact performed. Contains number of messages dropped.
    HardCompacted(usize),
}

/// Stats about compaction state
#[derive(Debug, Clone)]
pub struct CompactionStats {
    pub total_turns: usize,
    pub active_messages: usize,
    pub has_summary: bool,
    pub is_compacting: bool,
    pub token_estimate: usize,
    pub effective_tokens: usize,
    pub observed_input_tokens: Option<u64>,
    pub context_usage: f32,
}

/// Detected topic shift in conversation flow
#[derive(Debug, Clone)]
pub struct TopicShift {
    /// Index where the topic shift occurred
    pub message_index: usize,
    /// Similarity score before the shift (higher = more similar to previous)
    pub pre_shift_similarity: f32,
    /// Similarity score after the shift (lower = more different from previous)
    pub post_shift_similarity: f32,
    /// Magnitude of the shift (difference between pre and post)
    pub shift_magnitude: f32,
    /// Whether this shift is significant enough to warrant separate summarization
    pub is_significant: bool,
}

/// Importance score for a message
#[derive(Debug, Clone)]
pub struct ImportanceScore {
    /// Overall importance score (0.0 - 1.0)
    pub score: f32,
    /// Whether this message contains user decisions
    pub has_decisions: bool,
    /// Whether this message contains errors or debugging
    pub has_errors: bool,
    /// Whether this message contains tool results
    pub has_tool_results: bool,
    /// Whether this message is a user preference/constraint
    pub has_preferences: bool,
    /// Reason for the score
    pub reason: String,
}

/// Quality metrics for compaction
#[derive(Debug, Clone)]
pub struct CompactionQuality {
    /// Estimated information loss ratio (0.0 - 1.0, lower is better)
    pub information_loss: f32,
    /// Ratio of important content preserved
    pub important_content_preserved: f32,
    /// Number of topic shifts detected
    pub topic_shifts_detected: usize,
    /// Average importance score of kept messages
    pub avg_importance_kept: f32,
    /// Average importance score of dropped messages
    pub avg_importance_dropped: f32,
    /// Whether the summary quality is acceptable
    pub summary_quality_acceptable: bool,
    /// Recommended action based on quality analysis
    pub recommended_action: QualityAction,
}

/// Recommended action based on quality analysis
#[derive(Debug, Clone, PartialEq)]
pub enum QualityAction {
    /// Compaction quality is acceptable
    Acceptable,
    /// Keep more messages due to high importance content
    KeepMoreMessages,
    /// Use topic-aware summarization due to topic shifts
    UseTopicAwareSummarization,
    /// Skip compaction due to critical content
    SkipCompaction,
}

/// Adaptive compaction thresholds based on context usage patterns
#[derive(Debug, Clone)]
pub struct AdaptiveThresholds {
    /// Current compaction threshold (adjusted based on usage patterns)
    pub compaction_threshold: f32,
    /// Current critical threshold
    pub critical_threshold: f32,
    /// Recent context usage history as a ring buffer (O(1) push, no shifting)
    pub usage_history: Vec<f32>,
    /// Write position in the ring buffer
    usage_write_pos: usize,
    /// Whether we're in a complex task (more conservative compaction)
    pub is_complex_task: bool,
    /// Task complexity score (0.0 - 1.0)
    pub task_complexity: f32,
    /// Number of compactions in current session
    pub compaction_count: usize,
}

impl AdaptiveThresholds {
    /// Create new adaptive thresholds with defaults
    pub fn new() -> Self {
        Self {
            compaction_threshold: COMPACTION_THRESHOLD,
            critical_threshold: CRITICAL_THRESHOLD,
            usage_history: Vec::with_capacity(TOKEN_HISTORY_WINDOW),
            usage_write_pos: 0,
            is_complex_task: false,
            task_complexity: 0.5,
            compaction_count: 0,
        }
    }

    /// Update thresholds based on context usage pattern
    pub fn update(&mut self, context_usage: f32) {
        // Ring buffer insert: O(1), no shifting
        if self.usage_history.len() < TOKEN_HISTORY_WINDOW {
            self.usage_history.push(context_usage);
        } else {
            self.usage_history[self.usage_write_pos % TOKEN_HISTORY_WINDOW] = context_usage;
        }
        self.usage_write_pos = self.usage_write_pos.wrapping_add(1);

        let len = self.usage_history.len();
        // Detect rapid context growth (indicates complex task)
        if len >= 3 {
            let last = len - 1;
            // Use direct indexing instead of slice operations for clarity
            let growth_rate = self.usage_history[last] - self.usage_history[last - 2];
            self.is_complex_task = growth_rate > 0.2;
            self.task_complexity = (growth_rate * 2.0).min(1.0);
        }

        // Adjust thresholds based on task complexity
        let adjustment = if self.is_complex_task {
            // Be more conservative with complex tasks
            -ADAPTIVE_THRESHOLD_STEP * self.task_complexity
        } else {
            // Normal tasks can be more aggressive
            ADAPTIVE_THRESHOLD_STEP * 0.5
        };

        self.compaction_threshold = (COMPACTION_THRESHOLD + adjustment)
            .clamp(ADAPTIVE_THRESHOLD_MIN, ADAPTIVE_THRESHOLD_MAX);

        self.critical_threshold =
            (self.compaction_threshold + 0.10).clamp(ADAPTIVE_THRESHOLD_MIN, 0.98);
    }

    /// Record a compaction event
    pub fn record_compaction(&mut self) {
        self.compaction_count += 1;
    }

    /// Get recommended recent turns to keep based on task complexity
    pub fn recommended_recent_turns(&self) -> usize {
        if self.is_complex_task {
            // Keep more turns for complex tasks
            (RECENT_TURNS_TO_KEEP as f32 * 1.5) as usize
        } else {
            RECENT_TURNS_TO_KEEP
        }
    }
}

impl Default for AdaptiveThresholds {
    fn default() -> Self {
        Self::new()
    }
}

/// Topic detector for identifying conversation topic shifts
#[derive(Debug, Clone)]
pub struct TopicDetector {
    /// Rolling window of message semantic hashes
    pub recent_hashes: Vec<u64>,
    /// Detected topic shifts
    pub topic_shifts: Vec<TopicShift>,
    /// Current topic index
    pub current_topic: usize,
}

impl TopicDetector {
    pub fn new() -> Self {
        Self {
            recent_hashes: Vec::new(),
            topic_shifts: Vec::new(),
            current_topic: 0,
        }
    }

    /// Add a new message hash and detect topic shifts
    pub fn add_message(&mut self, semantic_hash: u64) -> bool {
        self.recent_hashes.push(semantic_hash);
        if self.recent_hashes.len() > EMBEDDING_HISTORY_WINDOW {
            self.recent_hashes.remove(0);
        }

        // Need at least a few messages to detect shifts
        if self.recent_hashes.len() < TOPIC_SHIFT_MIN_MESSAGES {
            return false;
        }

        // Calculate similarity between recent and older messages
        let recent_avg = self.average_recent_hash();
        let older_avg = self.average_older_hash();

        // Simple hash-based similarity (not perfect but lightweight)
        let similarity = hash_similarity(recent_avg, older_avg);

        // Detect significant shift
        if similarity < TOPIC_SHIFT_THRESHOLD {
            let shift = TopicShift {
                message_index: self.recent_hashes.len(),
                pre_shift_similarity: similarity,
                post_shift_similarity: similarity,
                shift_magnitude: 1.0 - similarity,
                is_significant: true,
            };
            self.topic_shifts.push(shift);
            self.current_topic += 1;
            return true;
        }

        false
    }

    /// Get all detected significant topic shifts
    pub fn get_topic_shifts(&self) -> &[TopicShift] {
        &self.topic_shifts
    }

    /// Check if there are significant topic shifts
    pub fn has_topic_shifts(&self) -> bool {
        self.topic_shifts.iter().any(|s| s.is_significant)
    }

    /// Get the number of distinct topics detected
    pub fn topic_count(&self) -> usize {
        self.current_topic + 1
    }

    fn average_recent_hash(&self) -> u64 {
        if self.recent_hashes.is_empty() {
            return 0;
        }
        let recent = &self.recent_hashes[self.recent_hashes.len().saturating_sub(3)..];
        (recent.iter().copied().map(u128::from).sum::<u128>() / recent.len() as u128) as u64
    }

    fn average_older_hash(&self) -> u64 {
        if self.recent_hashes.len() < TOPIC_SHIFT_MIN_MESSAGES {
            return 0;
        }
        let older = &self.recent_hashes[..self.recent_hashes.len() - 3];
        if older.is_empty() {
            return 0;
        }
        (older.iter().copied().map(u128::from).sum::<u128>() / older.len() as u128) as u64
    }
}

impl Default for TopicDetector {
    fn default() -> Self {
        Self::new()
    }
}

/// Importance scorer for messages
#[derive(Debug, Clone)]
pub struct ImportanceScorer;

impl ImportanceScorer {
    /// Score a message's importance (0.0 - 1.0)
    pub fn score_message(msg: &Message) -> ImportanceScore {
        let mut score: f32 = 0.0;
        let mut has_decisions = false;
        let mut has_errors = false;
        let mut has_tool_results = false;
        let mut has_preferences = false;
        let mut reasons = Vec::new();

        for block in &msg.content {
            match block {
                ContentBlock::Text { text, .. } => {
                    let lower = text.to_lowercase();

                    // User messages are generally more important
                    if msg.role == Role::User {
                        score += 0.1;
                    }

                    // Check for user preferences and constraints
                    if lower.contains("must ")
                        || lower.contains("should ")
                        || lower.contains("need to ")
                        || lower.contains("required")
                        || lower.contains("constraint")
                        || lower.contains("preference")
                    {
                        score += 0.3;
                        has_preferences = true;
                        reasons.push("user preference/constraint".to_string());
                    }

                    // Check for decision markers
                    if lower.contains("decided ")
                        || lower.contains("choosing ")
                        || lower.contains("going with ")
                        || lower.contains("let's ")
                        || lower.contains("i'll ")
                        || lower.contains("we need to ")
                    {
                        score += 0.25;
                        has_decisions = true;
                        reasons.push("decision".to_string());
                    }

                    // Check for debugging/error context
                    if lower.contains("error")
                        || lower.contains("bug")
                        || lower.contains("fix")
                        || lower.contains("workaround")
                        || lower.contains("hack")
                    {
                        score += 0.2;
                        has_errors = true;
                        reasons.push("error/debugging context".to_string());
                    }
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    // File operations are important
                    if name == "write" || name == "edit" || name == "multiedit" {
                        score += 0.15;
                        if let Some(path) = input.get("file_path").and_then(|v| v.as_str()) {
                            reasons.push(format!("file modification: {}", path));
                        }
                    }
                    // Search/explore operations are less important
                    if name == "grep" || name == "glob" || name == "read" {
                        score += 0.05;
                    }
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => {
                    has_tool_results = true;
                    // Error results are important
                    if is_error.unwrap_or(false) {
                        score += 0.2;
                        has_errors = true;
                        reasons.push("error result".to_string());
                    } else {
                        score += 0.1;
                    }
                    // Short results are often more important than long ones
                    if content.len() < 200 {
                        score += 0.05;
                    }
                }
                _ => {}
            }
        }

        ImportanceScore {
            score: score.min(1.0),
            has_decisions,
            has_errors,
            has_tool_results,
            has_preferences,
            reason: if reasons.is_empty() {
                "no significant indicators".to_string()
            } else {
                reasons.join("; ")
            },
        }
    }

    /// Score all messages and return sorted by importance
    pub fn score_all_messages(messages: &[Message]) -> Vec<(usize, ImportanceScore)> {
        messages
            .iter()
            .enumerate()
            .map(|(idx, msg)| (idx, Self::score_message(msg)))
            .collect()
    }

    /// Get indices of messages that should be kept based on importance
    pub fn get_important_indices(messages: &[Message], keep_ratio: f32) -> HashSet<usize> {
        let scored = Self::score_all_messages(messages);
        let mut sorted = scored;
        sorted.sort_by(|a, b| {
            b.1.score
                .partial_cmp(&a.1.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let keep_count = (messages.len() as f32 * keep_ratio) as usize;
        let mut indices = HashSet::new();

        for (idx, _) in sorted.iter().take(keep_count) {
            indices.insert(*idx);
        }

        indices
    }
}

/// Compaction quality analyzer
#[derive(Debug, Clone)]
pub struct QualityAnalyzer;

impl QualityAnalyzer {
    /// Analyze the quality of a proposed compaction
    pub fn analyze_quality(
        messages: &[Message],
        kept_indices: &HashSet<usize>,
        topic_shifts: &[TopicShift],
    ) -> CompactionQuality {
        let total = messages.len() as f32;
        let kept = kept_indices.len() as f32;
        let dropped = total - kept;

        // Calculate importance scores
        let all_scores: Vec<f32> = messages
            .iter()
            .map(|msg| ImportanceScorer::score_message(msg).score)
            .collect();

        let kept_avg = if kept_indices.is_empty() {
            0.0
        } else {
            let kept_sum: f32 = kept_indices.iter().map(|&idx| all_scores[idx]).sum();
            kept_sum / kept_indices.len() as f32
        };

        let dropped_avg = if dropped == 0.0 {
            0.0
        } else {
            let dropped_sum: f32 = all_scores
                .iter()
                .enumerate()
                .filter(|(idx, _)| !kept_indices.contains(idx))
                .map(|(_, &score)| score)
                .sum();
            dropped_sum / dropped
        };

        // Estimate information loss
        let information_loss = 1.0 - (kept_avg / total.max(1.0));

        // Important content preservation
        let high_importance_count =
            all_scores.iter().filter(|&&s| s >= IMPORTANCE_HIGH).count() as f32;
        let high_importance_kept = kept_indices
            .iter()
            .filter(|&&idx| all_scores[idx] >= IMPORTANCE_HIGH)
            .count() as f32;

        let important_content_preserved = if high_importance_count == 0.0 {
            1.0
        } else {
            high_importance_kept / high_importance_count
        };

        // Determine recommended action
        let recommended_action = if important_content_preserved < 0.5 {
            QualityAction::KeepMoreMessages
        } else if topic_shifts.iter().any(|s| s.is_significant) {
            QualityAction::UseTopicAwareSummarization
        } else if dropped_avg > IMPORTANCE_MEDIUM && important_content_preserved < 0.7 {
            QualityAction::KeepMoreMessages
        } else {
            QualityAction::Acceptable
        };

        CompactionQuality {
            information_loss,
            important_content_preserved,
            topic_shifts_detected: topic_shifts.iter().filter(|s| s.is_significant).count(),
            avg_importance_kept: kept_avg,
            avg_importance_dropped: dropped_avg,
            summary_quality_acceptable: important_content_preserved >= 0.7,
            recommended_action,
        }
    }

    /// Check if compaction should be skipped based on quality analysis
    pub fn should_skip_compaction(quality: &CompactionQuality) -> bool {
        quality.recommended_action == QualityAction::SkipCompaction
            || quality.important_content_preserved < 0.3
    }
}

/// Calculate similarity between two hashes (0.0 - 1.0, 1.0 = identical)
fn hash_similarity(a: u64, b: u64) -> f32 {
    let xor = a ^ b;
    let bits = xor.count_ones() as f32;
    1.0 - (bits / 64.0)
}

/// Normalize model summary prose before it is injected into future requests.
///
/// Collapses blank-line runs, trims trailing whitespace, and drops exact
/// duplicate non-empty lines (models often repeat facts across sections).
fn normalize_summary_lines(summary: &str) -> String {
    let mut seen = HashSet::new();
    let mut out = String::with_capacity(summary.len());
    let mut pending_blank = false;
    let mut skipped_duplicate = false;
    for raw in summary.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            pending_blank = !out.is_empty();
            continue;
        }
        if !seen.insert(line.trim().to_string()) {
            skipped_duplicate = true;
            continue;
        }
        if pending_blank && !out.ends_with("\n\n") && !skipped_duplicate {
            out.push('\n');
        }
        out.push_str(line);
        out.push('\n');
        pending_blank = false;
        skipped_duplicate = false;
    }
    while out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Whether a summary line carries evidence that truncation must not drop:
/// evidence-ledger, findings, and blocked/reopen lines. Section-aware: a
/// line under an Evidence/Findings/Blocked heading is protected, as is any
/// line carrying the ledger's `reopen:` field or a CONFIRMED/CANDIDATE
/// marker wherever it appears.
fn summary_line_is_protected(line: &str, in_protected_section: bool) -> bool {
    if in_protected_section {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    lower.starts_with("**user objective")
        || lower.contains("reopen:")
        || line.contains("CONFIRMED")
        || line.contains("CANDIDATE")
        || lower.contains("**blocked")
        || lower.contains("**findings")
        || lower.contains("**evidence")
}

fn summary_section_is_protected(line: &str) -> Option<bool> {
    let lower = line.trim().to_ascii_lowercase();
    if lower.starts_with("**evidence")
        || lower.starts_with("**findings")
        || lower.starts_with("**blocked")
        || lower.starts_with("## user objective")
        || lower.starts_with("## evidence")
        || lower.starts_with("## findings")
        || lower.starts_with("## blocked")
    {
        return Some(true);
    }
    if lower.starts_with("**") || lower.starts_with("## ") {
        return Some(false);
    }
    None
}

/// Normalize and hard-cap a generated compaction summary.
///
/// The summary is a standing context message for the rest of the session, so
/// verbose model output costs tokens on every later request. Long summaries
/// keep line-aligned head and tail sections (objective at the top, active
/// tasks/next step at the bottom) with an explicit omission marker — but
/// evidence-ledger, findings, and blocked/reopen lines are protected: they
/// are kept ahead of prose, because truncating them away is what made a
/// resumed session re-probe dead ends and lose confirmed findings. Only
/// when protected lines alone exceed their share are the latest of them
/// dropped, and the marker says so.
pub fn compact_generated_summary(summary: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let normalized = normalize_summary_lines(summary);
    if normalized.len() <= max_chars {
        return normalized;
    }

    const MARKER: &str = "[summary middle omitted]";
    const PROTECTED_MARKER: &str = "[summary middle omitted; some evidence lines dropped]";
    let lines: Vec<&str> = normalized.lines().collect();

    // Classify protected lines with section tracking.
    let mut protected = vec![false; lines.len()];
    let mut in_protected = false;
    for (index, line) in lines.iter().enumerate() {
        if let Some(section) = summary_section_is_protected(line) {
            in_protected = section;
        }
        protected[index] = summary_line_is_protected(line, in_protected);
    }
    let any_protected = protected.iter().any(|flag| *flag);
    let marker = if any_protected {
        PROTECTED_MARKER
    } else {
        MARKER
    };
    let Some(available) = max_chars.checked_sub(marker.len() + 2) else {
        return truncate_str_boundary(&normalized, max_chars).to_owned();
    };

    // Budget split: protected evidence first (up to 3/5), then head, then
    // tail. Unused protected budget flows to head/tail.
    let protected_budget = if any_protected { available * 3 / 5 } else { 0 };
    let mut kept = vec![false; lines.len()];
    let mut spent = 0usize;
    for (index, line) in lines.iter().enumerate() {
        if !protected[index] {
            continue;
        }
        let cost = line.len() + 1;
        if spent + cost > protected_budget {
            continue;
        }
        kept[index] = true;
        spent += cost;
    }
    let prose_budget = available - spent;
    let head_budget = prose_budget / 3;
    let tail_budget = prose_budget - head_budget;

    let mut head_spent = 0usize;
    for (index, line) in lines.iter().enumerate() {
        if kept[index] {
            continue;
        }
        let cost = line.len() + 1;
        if head_spent + cost > head_budget {
            break;
        }
        kept[index] = true;
        head_spent += cost;
    }
    let mut tail_spent = 0usize;
    for (index, line) in lines.iter().enumerate().rev() {
        if kept[index] {
            continue;
        }
        let cost = line.len() + 1;
        if tail_spent + cost > tail_budget {
            break;
        }
        kept[index] = true;
        tail_spent += cost;
    }

    // Render in original order with one marker at the first omission gap.
    let mut out = String::new();
    let mut marker_written = false;
    for (index, line) in lines.iter().enumerate() {
        if kept[index] {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        } else if !marker_written && !out.is_empty() {
            out.push('\n');
            out.push_str(marker);
            marker_written = true;
        }
    }
    if out.is_empty() {
        // Every line individually exceeded its share (one huge line):
        // keep a bounded head slice rather than nothing.
        return truncate_str_boundary(&normalized, max_chars).to_owned();
    }
    if !marker_written {
        out.push('\n');
        out.push_str(marker);
    }
    truncate_str_boundary(&out, max_chars).to_owned()
}

pub fn compacted_summary_text_block(summary: &str) -> String {
    // The reminder rides with every summary injection: the summary replaces
    // the operator's own turns, so without it the summary's language anchors
    // subsequent narration and the session flips language mid-work.
    format!(
        "## Previous Conversation Summary\n\n{}\n\n---\n\nContinue in the same language          the operator writes in, including narration and status updates. Do not switch          language because of this summary.\n\n",
        summary
    )
}

pub fn build_compaction_prompt(
    messages: &[Message],
    existing_summary: Option<&Summary>,
    max_prompt_chars: usize,
) -> String {
    build_compaction_prompt_with_context(messages, existing_summary, max_prompt_chars, None, None)
}

/// Chars of material a compaction folds away: the messages plus any prior
/// summary being re-folded. This is the size the summary budget scales
/// against ([`summary_char_limit_for`]).
pub fn compacted_char_count(messages: &[Message], existing_summary: Option<&Summary>) -> usize {
    messages
        .iter()
        .map(message_char_count)
        .sum::<usize>()
        .saturating_add(
            existing_summary
                .map(|summary| summary.text.len())
                .unwrap_or(0),
        )
}

/// Build compaction prompt with topic-aware summarization support
pub fn build_compaction_prompt_with_context(
    messages: &[Message],
    existing_summary: Option<&Summary>,
    max_prompt_chars: usize,
    topic_shifts: Option<&[TopicShift]>,
    adaptive_thresholds: Option<&AdaptiveThresholds>,
) -> String {
    let use_topic_aware = topic_shifts
        .map(|shifts| shifts.iter().any(|s| s.is_significant))
        .unwrap_or(false);

    // The model is told the same character budget the result will be
    // truncated to, scaled to the material being folded away. The prompt
    // ceiling approximates the context window in chars when the caller did
    // not pass a real window.
    let summary_limit = summary_char_limit_for(
        max_prompt_chars / CHARS_PER_TOKEN,
        compacted_char_count(messages, existing_summary),
    );
    let prompt_template = summary_prompt_with_budget(
        if use_topic_aware {
            TOPIC_AWARE_SUMMARY_PROMPT
        } else {
            SUMMARY_PROMPT
        },
        summary_limit,
    );
    let prompt_template = prompt_template.as_str();

    // The budget includes instructions, separators and the omission marker.
    // Keep both the original objective and the latest corrections/results.
    const SEPARATOR: &str = "\n\n---\n\n";
    const OMITTED: &str = "\n\n[Middle of conversation omitted to fit context]\n\n";
    let overhead = prompt_template.len() + SEPARATOR.len();
    if max_prompt_chars < overhead {
        // Tiny budgets still have a strict byte ceiling; never return an
        // unbounded template merely because no transcript space remains.
        return truncate_str_boundary(prompt_template, max_prompt_chars).to_owned();
    }
    let budget = max_prompt_chars - overhead;
    if budget == 0 {
        return format!("{SEPARATOR}{prompt_template}");
    }
    let mut conversation_text = TranscriptWindow::new(budget);
    write_conversation(messages, existing_summary, &mut conversation_text);

    // Add topic markers if topic-aware summarization is enabled
    if let Some(shifts) = topic_shifts
        && use_topic_aware
    {
        conversation_text.push_str("\n\n## Topic Boundaries Detected\n\n");
        for (i, shift) in shifts.iter().enumerate() {
            if shift.is_significant {
                conversation_text.push_str(&format!(
                    "- Topic {} starts at message {}\n",
                    i + 1,
                    shift.message_index
                ));
            }
        }
        conversation_text.push('\n');
    }

    // Add adaptive threshold info for the model
    if let Some(thresholds) = adaptive_thresholds
        && thresholds.is_complex_task
    {
        conversation_text.push_str(&format!(
            "\n\n## Task Complexity: {:.0}% (complex task - preserve more detail)\n\n",
            thresholds.task_complexity * 100.0
        ));
    }

    let marker = conversation_text.direction_marker(messages, OMITTED);
    let conversation_text = conversation_text.finish(marker.as_deref().unwrap_or(OMITTED));
    format!("{conversation_text}{SEPARATOR}{prompt_template}")
}

fn user_excerpt_text(block: &ContentBlock) -> Option<&str> {
    let ContentBlock::Text { text, .. } = block else {
        return None;
    };
    let text = text.trim();
    if text.is_empty()
        || text.starts_with("[automated ")
        || text.starts_with("[System reminder:")
        || text.starts_with("<system-reminder>")
    {
        return None;
    }
    Some(text)
}

/// Keep the opening and a rolling suffix. Batch trims so short writes don't
/// move the whole suffix for every message. A single huge block is sliced
/// before copying, even when the rest of the conversation is small.
struct TranscriptWindow {
    text: String,
    budget: usize,
    omitted: bool,
}

impl TranscriptWindow {
    fn new(budget: usize) -> Self {
        Self {
            text: String::new(),
            budget,
            omitted: false,
        }
    }

    fn push(&mut self, ch: char) {
        self.push_str(ch.encode_utf8(&mut [0; 4]));
    }

    fn push_str(&mut self, chunk: &str) {
        let budget = self.budget;
        if self.text.len().saturating_add(chunk.len()) <= budget.saturating_mul(3) {
            self.text.push_str(chunk);
            return;
        }
        self.omitted = true;
        let head = truncate_str_boundary(&self.text, budget).len();
        if chunk.len() >= budget {
            let needs_prefix = self.text.len() < budget;
            self.text.truncate(head);
            if needs_prefix {
                self.text
                    .push_str(truncate_str_boundary(chunk, budget - head));
            }
            self.text.push_str(tail_str_boundary(chunk, budget));
        } else {
            let start = self.text.len() - tail_str_boundary(&self.text, budget).len();
            self.text.replace_range(head..start, "");
            self.text.push_str(chunk);
        }
    }

    /// Tool output may fill the entire suffix after the last user correction.
    /// Spend at most a quarter of the transcript allowance on a missing excerpt.
    fn direction_marker(&self, messages: &[Message], marker: &str) -> Option<String> {
        if self.budget < 512 || (!self.omitted && self.text.len() <= self.budget) {
            return None;
        }
        let direction = messages
            .iter()
            .rev()
            .filter(|msg| msg.role == Role::User)
            .flat_map(|msg| msg.content.iter().rev())
            .find_map(user_excerpt_text)?;
        let available = self.budget - marker.len();
        let head = truncate_str_boundary(&self.text, available / 3);
        let tail = tail_str_boundary(&self.text, available - head.len());
        if head.contains(direction) || tail.contains(direction) {
            return None;
        }
        const LABEL: &str = "User excerpt from omitted context (historical):\n";
        let mut excerpt = Self::new((self.budget / 4).min(1024) - LABEL.len() - 2);
        excerpt.push_str(direction);
        let text = excerpt.finish(" ... ");
        Some(format!("{marker}{LABEL}{text}\n\n"))
    }

    fn finish(self, marker: &str) -> String {
        if !self.omitted && self.text.len() <= self.budget {
            return self.text;
        }
        let Some(available) = self.budget.checked_sub(marker.len()) else {
            return tail_str_boundary(&self.text, self.budget).to_owned();
        };
        let head = truncate_str_boundary(&self.text, available / 3);
        let tail = tail_str_boundary(&self.text, available - head.len());
        format!("{head}{marker}{tail}")
    }
}

#[derive(Default)]
struct JsonPreview<const LIMIT: usize> {
    bytes: Vec<u8>,
    total: usize,
}
impl<const LIMIT: usize> std::io::Write for JsonPreview<LIMIT> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let take = buf.len().min(LIMIT - self.bytes.len());
        self.bytes.extend_from_slice(&buf[..take]);
        self.total = self.total.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Match the compact JSON wire length without allocating a serialized body.
/// A zero-sized preview retains no bytes, even for a multi-megabyte patch.
pub fn tool_input_bytes(input: &serde_json::Value) -> usize {
    let mut counter = JsonPreview::<0>::default();
    if serde_json::to_writer(&mut counter, input).is_err() {
        return counter.total.max(1);
    }
    counter.total
}

/// Render a tool-call input for the summarization prompt, bounded.
///
/// Inputs carry whole file bodies (`write`), large patch payloads
/// (`apply_patch`) and long command strings. Embedding them verbatim made the
/// summarizer's own prompt dominate the transcript it was supposed to compress,
/// which is both a token cost on every compaction and a risk of overflowing the
/// summary request itself. The summary only needs *what* was done, not the
/// bytes: keep a generous head so the intent is readable and drop the rest with
/// an explicit marker.
pub fn bounded_tool_input(input: &serde_json::Value) -> String {
    const LIMIT: usize = 320;
    let mut preview = JsonPreview::<LIMIT>::default();
    if serde_json::to_writer(&mut preview, input).is_err() {
        return "[input unavailable]".to_owned();
    }
    if let Err(err) = std::str::from_utf8(&preview.bytes) {
        preview.bytes.truncate(err.valid_up_to());
    }
    let prefix = String::from_utf8(preview.bytes).unwrap_or_default();
    if preview.total <= LIMIT {
        return prefix;
    }
    format!("{prefix}... (truncated from {} bytes)", preview.total)
}

pub fn build_compaction_conversation_text(
    messages: &[Message],
    existing_summary: Option<&Summary>,
) -> String {
    let mut window = TranscriptWindow::new(usize::MAX);
    write_conversation(messages, existing_summary, &mut window);
    window.text
}

fn write_conversation(
    messages: &[Message],
    existing_summary: Option<&Summary>,
    conversation_text: &mut TranscriptWindow,
) {
    if let Some(summary) = existing_summary {
        conversation_text.push_str("## Previous Summary\n\n");
        conversation_text.push_str(&summary.text);
        conversation_text.push_str("\n\n## New Conversation\n\n");
    }

    for msg in messages {
        let role_str = match msg.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Unknown => "Unknown",
        };
        conversation_text.push_str("**");
        conversation_text.push_str(role_str);
        conversation_text.push_str(":**\n");
        for block in &msg.content {
            match block {
                ContentBlock::Text { text, .. } => {
                    conversation_text.push_str(text);
                    conversation_text.push('\n');
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    // For file operations, extract the path for better context
                    let summary = if name == "write" || name == "edit" || name == "read" {
                        let keys: &[&str] = if name == "edit" {
                            &[
                                "file_path",
                                "path",
                                "file",
                                "filename",
                                "file_name",
                                "filePath",
                            ]
                        } else {
                            &["file_path"]
                        };
                        if let Some(path) = keys.iter().find_map(|key| input.get(*key)?.as_str()) {
                            format!("[Tool: {} -> {}]", name, truncate_str_boundary(path, 1024))
                        } else {
                            format!("[Tool: {} - {}]", name, bounded_tool_input(input))
                        }
                    } else {
                        format!("[Tool: {} - {}]", name, bounded_tool_input(input))
                    };
                    conversation_text.push_str(&summary);
                    conversation_text.push('\n');
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => {
                    // A command's final lines often carry the only failure or
                    // validation result. Preserve them in the summary as well.
                    let truncated = emergency_truncated_tool_result(content, 500);
                    let label = if *is_error == Some(true) {
                        "Tool error"
                    } else {
                        "Result"
                    };
                    conversation_text.push_str(&format!("[{label}: {truncated}]\n"));
                }
                ContentBlock::Reasoning { .. }
                | ContentBlock::ReasoningTrace { .. }
                | ContentBlock::AnthropicThinking { .. }
                | ContentBlock::OpenAIReasoning { .. } => {}
                ContentBlock::Image { .. } => conversation_text.push_str("[Image]\n"),
                ContentBlock::OpenAICompaction { .. } => {
                    conversation_text.push_str("[OpenAI native compaction]\n")
                }
                ContentBlock::Unknown => {}
            }
        }
        conversation_text.push('\n');
    }
}

pub fn truncate_str_boundary(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

pub fn mean_embedding(embeddings: &[&Vec<f32>], dim: usize) -> Vec<f32> {
    let mut mean = vec![0f32; dim];
    for emb in embeddings {
        for (i, v) in emb.iter().enumerate() {
            if i < dim {
                mean[i] += v;
            }
        }
    }
    let n = embeddings.len().max(1) as f32;
    for v in &mut mean {
        *v /= n;
    }
    let norm: f32 = mean.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in &mut mean {
            *v /= norm;
        }
    }
    mean
}

/// Find a safe compaction cutoff that does not leave kept tool results without
/// their corresponding tool calls.
///
/// Optimized: single backward scan tracks which tool_use IDs have been seen,
/// avoiding the initial forward scan and repeated hash set operations.
pub fn safe_compaction_cutoff(messages: &[Message], initial_cutoff: usize) -> usize {
    let cutoff = initial_cutoff.min(messages.len());
    if cutoff == 0 {
        return 0;
    }

    // Single backward scan: collect tool_use IDs from the dropped suffix,
    // then walk backward from the cutoff to find the minimum kept point
    // that satisfies all orphaned tool_results.
    let mut needed_tool_ids: HashSet<&str> = HashSet::new();
    let mut available_tool_ids: HashSet<&str> = HashSet::new();

    // Phase 1: Find orphaned tool_results in the dropped portion (after cutoff).
    // These are tool_results whose matching tool_use is NOT in the dropped portion.
    for msg in &messages[cutoff..] {
        for block in &msg.content {
            match block {
                ContentBlock::ToolUse { id, .. } => {
                    available_tool_ids.insert(id);
                }
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    // Only track if the matching tool_use isn't already found in dropped
                    if !available_tool_ids.contains(tool_use_id.as_str()) {
                        needed_tool_ids.insert(tool_use_id);
                    }
                }
                _ => {}
            }
        }
    }

    if needed_tool_ids.is_empty() {
        return cutoff;
    }

    // Phase 2: Walk backward from cutoff, collecting tool_use IDs that
    // satisfy orphaned tool_results. Once all are satisfied, return.
    for (idx, msg) in messages[..cutoff].iter().enumerate().rev() {
        for block in &msg.content {
            if let ContentBlock::ToolUse { id, .. } = block {
                needed_tool_ids.remove(id.as_str());
            }
        }
        if needed_tool_ids.is_empty() {
            return idx;
        }
    }

    // If we couldn't find every matching tool call, don't compact at all.
    0
}

pub fn message_char_count(msg: &Message) -> usize {
    content_char_count(&msg.content)
}

pub fn content_char_count(content: &[ContentBlock]) -> usize {
    content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text, .. } => text.len(),
            ContentBlock::Reasoning { text } => text.len(),
            // History-only: never replayed to any provider (see the
            // `ReasoningTrace` variant docs), so it costs no prompt tokens
            // on later turns. Charging for it inflated the context
            // estimate and tripped compaction early. Native replay blocks
            // (`Reasoning`, signed/encrypted reasoning below) stay counted.
            ContentBlock::ReasoningTrace { .. } => 0,
            ContentBlock::AnthropicThinking {
                thinking,
                signature,
            } => thinking.len() + signature.len(),
            ContentBlock::OpenAIReasoning {
                id,
                summary,
                encrypted_content,
                status,
            } => {
                id.len()
                    + summary.iter().map(String::len).sum::<usize>()
                    + encrypted_content.as_ref().map(String::len).unwrap_or(0)
                    + status.as_ref().map(String::len).unwrap_or(0)
            }
            ContentBlock::ToolUse { input, .. } => tool_input_bytes(input).saturating_add(50),
            ContentBlock::ToolResult { content, .. } => content.len() + 20,
            // Charge a flat token cost for images instead of the raw base64
            // payload length. See IMAGE_TOKEN_COST: counting base64 length here
            // overestimates context by ~100x and triggers spurious repeated
            // compactions.
            ContentBlock::Image { .. } => IMAGE_TOKEN_COST * CHARS_PER_TOKEN,
            ContentBlock::OpenAICompaction { encrypted_content } => encrypted_content.len(),
            ContentBlock::Unknown => 0,
        })
        .sum()
}

pub fn summary_payload_char_count(summary: &Summary) -> usize {
    summary
        .openai_encrypted_content
        .as_ref()
        .map(|value| value.len())
        .unwrap_or_else(|| summary.text.len())
}

pub fn estimate_compaction_tokens(
    summary: Option<&Summary>,
    active_message_chars: usize,
    token_budget: usize,
) -> usize {
    let summary_chars = summary.map(summary_payload_char_count).unwrap_or(0);
    estimate_compaction_tokens_from_chars(summary_chars + active_message_chars, token_budget)
}

/// Best-effort context size (tokens) from a provider usage report.
///
/// Providers disagree on what `input_tokens` means:
/// - **Split accounting** (Anthropic-style): `input_tokens` is only the
///   *uncached* remainder; cache reads/writes are separate counters, so the
///   real context size is `input + cache_read + cache_creation`.
/// - **Subset accounting** (OpenAI-style): `input_tokens` (`prompt_tokens`)
///   already includes cached tokens; `cached_tokens` is a subset and must NOT
///   be added again.
///
/// This is the single source of truth for that heuristic. Both the sidebar
/// context figure and the compaction manager's observed-token feed must use it
/// so the two never disagree (issue #441). When in doubt, avoid over-counting
/// unless there is strong evidence of split accounting.
pub fn effective_context_tokens_from_usage(
    provider_name: &str,
    input_tokens: u64,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
) -> u64 {
    if input_tokens == 0 {
        return 0;
    }
    let cache_read = cache_read_input_tokens.unwrap_or(0);
    let cache_creation = cache_creation_input_tokens.unwrap_or(0);
    let provider_name = provider_name.to_lowercase();

    let split_cache_accounting = provider_name.contains("anthropic")
        || provider_name.contains("claude")
        || cache_creation > 0
        || cache_read > input_tokens;

    if split_cache_accounting {
        input_tokens
            .saturating_add(cache_read)
            .saturating_add(cache_creation)
    } else {
        input_tokens
    }
}

pub fn estimate_compaction_tokens_from_chars(total_chars: usize, token_budget: usize) -> usize {
    // Add overhead for system prompt + tool definitions, which are not in the
    // message list but do count toward the context limit. The old estimate
    // silently dropped this reserve for windows below 100k, causing compact
    // models to fill with history before their system prompt and tools were
    // counted. Keep a proportional reserve for small windows and cap it at
    // the conservative full-size estimate for larger models.
    let overhead = SYSTEM_OVERHEAD_TOKENS.min(token_budget / 4);
    estimate_compaction_tokens_from_chars_with_overhead(total_chars, overhead)
}

/// Estimate message tokens with the measured system-prompt and tool-schema
/// overhead for the active request. This lets the compactor account for the
/// actual prefix instead of a fixed guess when the agent has built it.
pub fn estimate_compaction_tokens_from_chars_with_overhead(
    total_chars: usize,
    prompt_overhead_tokens: usize,
) -> usize {
    (total_chars / CHARS_PER_TOKEN).saturating_add(prompt_overhead_tokens)
}

pub fn semantic_goal_text(messages: &[Message]) -> String {
    let mut text = String::new();
    for msg in messages {
        for block in &msg.content {
            match block {
                ContentBlock::Text {
                    text: block_text, ..
                } => push_semantic_excerpt(&mut text, block_text, 200),
                ContentBlock::ToolResult { content, .. } => {
                    push_semantic_excerpt(&mut text, content, 100)
                }
                _ => {}
            }
        }
    }
    text
}

pub fn semantic_message_text(msg: &Message) -> String {
    let mut text = String::new();
    for block in &msg.content {
        if let ContentBlock::Text {
            text: block_text, ..
        } = block
        {
            push_semantic_excerpt(&mut text, block_text, EMBED_MAX_CHARS_PER_MSG);
        }
    }
    text
}

pub fn push_semantic_excerpt(target: &mut String, source: &str, max_chars: usize) {
    if source.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push(' ');
    }
    target.extend(source.chars().take(max_chars));
}

pub fn semantic_cache_key(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Bounded verbatim carry of blocked/reopen and confirmed/candidate lines
/// from dropped messages, for the emergency summary. Latest lines win the
/// slots (they carry the current disposition), rendered in original order.
fn collect_evidence_lines(messages: &[Message]) -> Vec<String> {
    const MAX_EVIDENCE_LINES: usize = 8;
    const MAX_EVIDENCE_LINE_CHARS: usize = 200;
    let mut found: Vec<String> = Vec::new();
    for message in messages {
        for block in &message.content {
            let text = match block {
                ContentBlock::Text { text, .. } => text.as_str(),
                ContentBlock::ToolResult { content, .. } => content.as_str(),
                _ => continue,
            };
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.len() > 1_000 {
                    continue;
                }
                let lower = line.to_ascii_lowercase();
                let is_evidence = lower.contains("reopen:")
                    || line.contains("CONFIRMED")
                    || line.contains("CANDIDATE")
                    || (lower.contains("blocked") && lower.contains('|'));
                if is_evidence {
                    let kept: String = line.chars().take(MAX_EVIDENCE_LINE_CHARS).collect();
                    if !found.contains(&kept) {
                        found.push(kept);
                    }
                }
            }
        }
    }
    if found.len() > MAX_EVIDENCE_LINES {
        found.drain(..found.len() - MAX_EVIDENCE_LINES);
    }
    found
}

pub fn build_emergency_summary_text(
    existing_summary: Option<&str>,
    dropped_count: usize,
    pre_tokens: u64,
    token_budget: usize,
    dropped_messages: &[Message],
) -> String {
    // Emergency summaries feed the next emergency summary. Reserve space
    // for new evidence instead of growing by another generation each time.
    // The tight cap also keeps local automatic checkpoints from parking
    // thousands of stale characters in every later request.
    const EMERGENCY_SUMMARY_MAX_CHARS: usize = 4_096;
    let limit = token_budget.clamp(1024, EMERGENCY_SUMMARY_MAX_CHARS);
    let mut summary_parts = Vec::new();
    let previous = existing_summary
        .map(|existing| compact_generated_summary(existing, limit / 2))
        .unwrap_or_default();

    summary_parts.push(format!(
        "**[Emergency compaction]** {} messages were dropped (~{}k -> {}k tokens). Preserve the user's objective and success criteria; history is not completion proof.",
        dropped_count,
        pre_tokens / 1000,
        token_budget / 1000,
    ));

    // Use a HashSet for O(1) deduplication instead of Vec::contains O(n)
    let mut file_mentions_set: HashSet<String> = HashSet::new();
    let mut file_mentions_order: Vec<String> = Vec::new();
    let mut tool_names = HashSet::new();
    let mut user_goals = Vec::new();
    let mut key_decisions = Vec::new();
    let mut lessons_learned = Vec::new();
    for msg in dropped_messages {
        collect_emergency_summary_hints(
            msg,
            &mut tool_names,
            &mut file_mentions_set,
            &mut file_mentions_order,
        );
        collect_user_goals(msg, &mut user_goals);
        collect_key_decisions(msg, &mut key_decisions);
        collect_lessons_learned(msg, &mut lessons_learned);
    }

    let separator = if previous.is_empty() { "" } else { "\n" };
    let available = limit - previous.len() - separator.len();
    let mut directions = TranscriptWindow::new(available / 2);
    if let Some(objective) = user_goals.first() {
        directions.push_str("## User objective\n");
        directions.push_str(objective);
        directions.push('\n');
        if user_goals.len() > 1 {
            directions.push_str("Recent user directions: ");
            directions.push_str(&user_goals[1..].join("; "));
            directions.push('\n');
        }
    }
    let directions = directions.finish(" ... ");

    if !key_decisions.is_empty() {
        summary_parts.push(format!(
            "Recent edit attempts: {}",
            key_decisions.join("; ")
        ));
    }

    if !lessons_learned.is_empty() {
        summary_parts.push(format!("Lessons learned: {}", lessons_learned.join("; ")));
    }

    // Emergency compaction has no model to write an evidence ledger, so
    // carry the transcript's own blocked/reopen and confirmed/candidate
    // lines verbatim (bounded). Dropping them here re-opens dead ends on
    // resume exactly like a prose summary does.
    let evidence_lines = collect_evidence_lines(dropped_messages);
    if !evidence_lines.is_empty() {
        summary_parts.push(format!(
            "**Blocked/evidence (preserved verbatim):**\n{}",
            evidence_lines.join("\n")
        ));
    }

    let mut errors: Vec<String> = dropped_messages
        .iter()
        .rev()
        .flat_map(|message| message.content.iter().rev())
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                content,
                is_error: Some(true),
                ..
            } if !content.trim().is_empty() => Some(emergency_truncated_tool_result(content, 160)),
            _ => None,
        })
        .take(3)
        .collect();
    if !errors.is_empty() {
        errors.reverse();
        summary_parts.push(format!("Recent tool errors: {}", errors.join("; ")));
    }

    if !tool_names.is_empty() {
        let mut tools: Vec<_> = tool_names.into_iter().collect();
        tools.sort();
        summary_parts.push(format!("Tools used: {}", tools.join(", ")));
    }

    if !file_mentions_order.is_empty() {
        // Compact file list: group by directory to save tokens
        let compact = compact_file_list(&file_mentions_order);
        summary_parts.push(format!("Files: {}", compact));
    }

    let mut current = TranscriptWindow::new(available - directions.len());
    for part in &summary_parts {
        if !current.text.is_empty() {
            current.push('\n');
        }
        current.push_str(part);
    }
    let current = current.finish("\n[Some details omitted]\n");
    let summary = format!("{previous}{separator}{directions}{current}");
    compact_generated_summary(&summary, limit)
}

fn collect_emergency_summary_hints(
    msg: &Message,
    tool_names: &mut HashSet<String>,
    file_mentions_set: &mut HashSet<String>,
    file_mentions_order: &mut Vec<String>,
) {
    for block in &msg.content {
        match block {
            ContentBlock::ToolUse { name, input, .. } => {
                if tool_names.len() < 16 && name.len() <= 96 && !tool_names.contains(name) {
                    tool_names.insert(name.clone());
                }
                // Extract file paths from tool inputs for better context
                let keys: &[&str] = if name == "edit" {
                    &[
                        "file_path",
                        "path",
                        "file",
                        "filename",
                        "file_name",
                        "filePath",
                    ]
                } else {
                    &["file_path", "path"]
                };
                for path in keys.iter().filter_map(|key| input.get(*key)?.as_str()) {
                    if file_mentions_order.len() < 24
                        && path.len() <= 512
                        && !file_mentions_set.contains(path)
                        && file_mentions_set.insert(path.to_owned())
                    {
                        file_mentions_order.push(path.to_string());
                    }
                }
            }
            ContentBlock::ToolResult { content, .. } => {
                extract_file_mentions_dedup(content, file_mentions_set, file_mentions_order);
            }
            ContentBlock::Text { text, .. } => {
                extract_file_mentions_dedup(text, file_mentions_set, file_mentions_order);
            }
            _ => {}
        }
    }
}

/// Keep one opening request and a rolling sample of subsequent directions.
/// A short correction ("No tests") can matter more than a long first sentence.
fn collect_user_goals(msg: &Message, goals: &mut Vec<String>) {
    if msg.role != Role::User {
        return;
    }
    for block in &msg.content {
        let Some(text) = user_excerpt_text(block) else {
            continue;
        };
        let mut window = TranscriptWindow::new(320);
        window.push_str(text);
        let excerpt = window.finish(" ... ");
        let goal = excerpt
            .split_whitespace()
            .filter(|word| !word.contains("://"))
            .collect::<Vec<_>>()
            .join(" ");
        if goal.is_empty() || goals.last() == Some(&goal) {
            continue;
        }
        if goals.len() == 4 {
            goals.remove(1);
        }
        goals.push(goal);
    }
}

fn remember_recent(items: &mut Vec<String>, value: &str, limit: usize) {
    if let Some(index) = items.iter().position(|item| item == value) {
        let existing = items.remove(index);
        items.push(existing);
    } else {
        if items.len() == limit {
            items.remove(0);
        }
        items.push(value.to_owned());
    }
}

/// Tool requests are evidence of attempts, not proof of a completed change.
fn collect_key_decisions(msg: &Message, decisions: &mut Vec<String>) {
    if msg.role != Role::Assistant {
        return;
    }
    for block in &msg.content {
        if let ContentBlock::ToolUse { name, input, .. } = block
            && matches!(name.as_str(), "write" | "edit" | "multiedit")
            && let Some(path) = ["file_path", "path", "filePath"]
                .iter()
                .find_map(|key| input.get(*key)?.as_str())
            && path.len() <= 512
        {
            remember_recent(decisions, &format!("{name} {path}"), 5);
        }
    }
}

fn collect_lessons_learned(msg: &Message, lessons: &mut Vec<String>) {
    for block in &msg.content {
        let ContentBlock::Text { text, .. } = block else {
            continue;
        };
        for line in text.lines().map(str::trim) {
            if !(11..160).contains(&line.len()) {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if [
                "workaround",
                "lesson learned",
                "gotcha",
                "note:",
                "important:",
                "warning:",
            ]
            .iter()
            .any(|marker| lower.contains(*marker))
            {
                remember_recent(lessons, line, 3);
            }
        }
    }
}

/// Compact a list of file paths by grouping files in the same directory.
/// E.g. ["src/foo.rs", "src/bar.rs", "tests/baz.rs"] becomes
/// "src/{foo,bar}.rs, tests/baz.rs" — saving tokens on long lists.
fn compact_file_list(files: &[String]) -> String {
    use std::collections::BTreeMap;
    let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for f in files {
        let path = std::path::Path::new(f);
        let dir = path
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .to_string();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| f.clone());
        by_dir.entry(dir).or_default().push(name);
    }
    let mut parts = Vec::new();
    for (dir, names) in &by_dir {
        if names.len() == 1 {
            if dir.is_empty() {
                parts.push(names[0].clone());
            } else {
                parts.push(format!("{}/{}", dir, names[0]));
            }
        } else {
            // Group: src/{foo.rs, bar.rs, baz.rs}
            let joined = names.join(", ");
            if dir.is_empty() {
                parts.push(format!("{{{}}}", joined));
            } else {
                parts.push(format!("{}/{{{}}}", dir, joined));
            }
        }
    }
    parts.join(", ")
}

pub fn extract_file_mentions(text: &str, file_mentions: &mut Vec<String>) {
    for word in text.split_whitespace() {
        if looks_like_file_reference(word) {
            let cleaned = clean_file_reference(word);
            if !cleaned.is_empty() {
                file_mentions.push(cleaned.to_string());
            }
        }
    }
}

/// Like `extract_file_mentions` but uses a HashSet for O(1) deduplication.
fn extract_file_mentions_dedup(text: &str, seen: &mut HashSet<String>, order: &mut Vec<String>) {
    if order.len() >= 30 {
        return;
    }
    for word in text.split_whitespace() {
        if order.len() >= 30 {
            break;
        }
        if looks_like_file_reference(word) {
            let cleaned = clean_file_reference(word);
            if !cleaned.is_empty() && seen.insert(cleaned.to_string()) {
                order.push(cleaned.to_string());
            }
        }
    }
}

pub fn looks_like_file_reference(word: &str) -> bool {
    (word.contains('/') || word.contains('.'))
        && word.len() > 3
        && word.len() < 120
        && !word.starts_with("http")
        && (word.contains(".rs")
            || word.contains(".ts")
            || word.contains(".py")
            || word.contains(".toml")
            || word.contains(".json")
            || word.starts_with("src/")
            || word.starts_with("./"))
}

pub fn clean_file_reference(word: &str) -> &str {
    word.trim_matches(|c: char| {
        !c.is_alphanumeric() && c != '/' && c != '.' && c != '_' && c != '-'
    })
}

pub fn emergency_truncate_tool_results(messages: &mut [Message], max_chars: usize) -> usize {
    let mut truncated = 0;

    for msg in messages.iter_mut() {
        for block in msg.content.iter_mut() {
            match block {
                ContentBlock::ToolResult { content, .. } if content.len() > max_chars => {
                    *content = emergency_truncated_tool_result(content, max_chars);
                    truncated += 1;
                }
                _ => {}
            }
        }
    }

    truncated
}

pub fn emergency_truncate_large_payloads(
    messages: &mut [Message],
    max_tool_result_chars: usize,
    max_image_chars: usize,
) -> usize {
    let mut truncated = 0;

    for msg in messages.iter_mut() {
        for block in msg.content.iter_mut() {
            match block {
                ContentBlock::ToolResult { content, .. }
                    if content.len() > max_tool_result_chars =>
                {
                    *content = emergency_truncated_tool_result(content, max_tool_result_chars);
                    truncated += 1;
                }
                ContentBlock::Image { media_type, data } if data.len() > max_image_chars => {
                    let original_len = data.len();
                    let media_type = media_type.clone();
                    *block = ContentBlock::Text {
                        text: format!(
                            "[Image omitted during emergency context recovery: media_type={media_type}, original_base64_chars={original_len}. Rely on adjacent browser/tool text, screenshots saved to disk, or re-open/re-screenshot if visual details are needed.]"
                        ),
                        cache_control: None,
                    };
                    truncated += 1;
                }
                _ => {}
            }
        }
    }

    truncated
}

/// Whether a provider error indicates the *serialized request body* was too
/// large (HTTP 413), as distinct from exceeding the model's token context
/// window. Anthropic surfaces this as `request_too_large` / "Request exceeds the
/// maximum size" / "413 Payload Too Large"; OpenAI and gateways use similar
/// wording. This failure mode is dominated by inline base64 images, which the
/// token-budget accounting deliberately undercounts, so it needs a dedicated
/// byte-size recovery rather than ordinary context compaction.
pub fn is_request_payload_too_large_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("request_too_large")
        || lower.contains("request too large")
        || lower.contains("payload too large")
        || lower.contains("request entity too large")
        || lower.contains("request exceeds the maximum size")
        || lower.contains("exceeds the maximum size")
        || contains_independent_status_code(&lower, "413")
}

/// Whether `haystack` contains `code` as a standalone status code rather than as
/// a fragment of a longer number (so "413" matches but "4130"/"version 4131"
/// does not). Mirrors the failover classifier's guard.
fn contains_independent_status_code(haystack: &str, code: &str) -> bool {
    let bytes = haystack.as_bytes();
    haystack.match_indices(code).any(|(start, _)| {
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
        let end = start + code.len();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        before_ok && after_ok
    })
}

/// Strip oversized inline images from `messages`, oldest-first, until the total
/// remaining base64 image payload fits within `target_total_chars`.
///
/// Unlike [`emergency_truncate_large_payloads`] (which is driven by the token
/// budget and replaces *every* image past a tiny per-image cap), this is the
/// byte-size recovery path for HTTP 413 "request too large" errors: it preserves
/// as many of the most recent images as the request size budget allows and only
/// drops the older ones. Each stripped image is replaced with a text marker so
/// the model still knows an image existed and where to recover it from.
///
/// Returns the number of images that were replaced with text markers.
pub fn emergency_strip_large_images(messages: &mut [Message], target_total_chars: usize) -> usize {
    let mut contents: Vec<&mut Vec<ContentBlock>> =
        messages.iter_mut().map(|m| &mut m.content).collect();
    strip_large_images_in_contents(&mut contents, target_total_chars)
}

/// Core of [`emergency_strip_large_images`], operating directly on a slice of
/// content-block vectors so it can be reused for both provider `Message`s and
/// the session's stored-message representation (which share `ContentBlock`).
pub fn strip_large_images_in_contents(
    contents: &mut [&mut Vec<ContentBlock>],
    target_total_chars: usize,
) -> usize {
    // Collect (content_index, block_index, payload_len) for every inline image,
    // in transcript order (oldest first).
    let mut images: Vec<(usize, usize, usize)> = Vec::new();
    let mut total: usize = 0;
    for (ci, content) in contents.iter().enumerate() {
        for (bi, block) in content.iter().enumerate() {
            if let ContentBlock::Image { data, .. } = block {
                images.push((ci, bi, data.len()));
                total = total.saturating_add(data.len());
            }
        }
    }

    if total <= target_total_chars {
        return 0;
    }

    let mut stripped = 0;
    // Drop oldest images first until we're under budget (always keep trying even
    // if a single huge recent image alone exceeds the budget — better to ship a
    // request the provider might still trim than to give up entirely).
    for (ci, bi, payload_len) in images {
        if total <= target_total_chars {
            break;
        }
        let block = &mut contents[ci][bi];
        if let ContentBlock::Image { media_type, data } = block {
            let original_len = data.len();
            let media_type = media_type.clone();
            *block = ContentBlock::Text {
                text: format!(
                    "[Image omitted during request-size recovery: media_type={media_type}, original_base64_chars={original_len}. The request body exceeded the provider size limit; older images were dropped. Rely on adjacent browser/tool text, screenshots saved to disk, or re-open/re-screenshot if visual details are needed.]"
                ),
                cache_control: None,
            };
            total = total.saturating_sub(payload_len);
            stripped += 1;
        }
    }

    stripped
}

/// Truncate a tool result for emergency context recovery.
///
/// Preserves the head (most relevant for understanding what happened)
/// and tail (often contains final status/errors), with a clear marker
/// indicating what was dropped. The split ratio favors the head because
/// tool outputs typically have their most important content at the start
/// (command output, error messages) and end (final status, results).
pub fn emergency_truncated_tool_result(content: &str, max_chars: usize) -> String {
    let original_len = content.len();
    if original_len <= max_chars {
        return content.to_string();
    }
    let marker = format!("\n\n... [{original_len} bytes before context recovery] ...\n\n");
    if max_chars < marker.len() {
        return truncate_str_boundary(&marker, max_chars).to_owned();
    }
    let available = max_chars - marker.len();
    let head = truncate_str_boundary(content, available / 3 * 2);
    let tail = tail_str_boundary(content, available - head.len());
    format!("{head}{marker}{tail}")
}

pub fn tail_str_boundary(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut start = value.len().saturating_sub(max_bytes);
    while start < value.len() && !value.is_char_boundary(start) {
        start += 1;
    }
    &value[start..]
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
mod depth_tests;
