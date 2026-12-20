//! Stream state.
use super::*;

/// Session-wide token and cache accounting accumulated across all turns.
///
/// Grouped out of [`App`] to keep the cohesive token/cache totals together. The
/// `total_*` fields accumulate over the whole session; the `last_*` fields hold
/// the most recently reported per-turn values used for cache TTL display.
#[derive(Clone, Debug, Default)]
pub(super) struct TokenAccounting {
    // Total session token usage (accumulated across all turns)
    pub(super) total_input_tokens: u64,
    pub(super) total_output_tokens: u64,
    // Total session KV cache usage for turns where the provider reported cache telemetry.
    pub(super) total_cache_reported_input_tokens: u64,
    pub(super) total_cache_read_tokens: u64,
    pub(super) total_cache_creation_tokens: u64,
    pub(super) total_cache_optimal_input_tokens: u64,
    pub(super) last_cache_reported_input_tokens: Option<u64>,
    pub(super) last_cache_read_tokens: Option<u64>,
    pub(super) last_cache_creation_tokens: Option<u64>,
    pub(super) last_cache_optimal_input_tokens: Option<u64>,
    pub(super) cache_next_optimal_input_tokens: Option<u64>,
}

/// Live streaming/turn progress: streamed text, per-turn token counts, and the
/// tokens-per-second tracking state.
///
/// Grouped out of [`App`]. These fields are reset/updated as a unit each turn,
/// so keeping them together clarifies the streaming lifecycle.
#[derive(Clone, Debug, Default)]
pub(super) struct StreamingProgress {
    pub(super) streaming_text: String,
    /// Monotonic counter bumped on every mutation of `streaming_text`.
    ///
    /// The prepared-frame cache keys on the live stream. Hashing the whole
    /// buffer on every frame is O(bytes); this counter makes the "did the
    /// stream change?" question O(1) and exact.
    pub(super) streaming_text_version: u64,
    /// Revision bumped only by non-append edits. Renderers use it to detect
    /// append-only updates without comparing the entire accumulated buffer.
    pub(super) streaming_text_rewrite_version: u64,
    // Live token usage (per turn)
    pub(super) streaming_input_tokens: u64,
    pub(super) streaming_output_tokens: u64,
    pub(super) streaming_cache_read_tokens: Option<u64>,
    pub(super) streaming_cache_creation_tokens: Option<u64>,
    /// Set at the start of each API call; cleared when the call's first usage
    /// report (with input tokens) arrives. The first report of a call replaces
    /// the cache counters wholesale (even with `None`) instead of merging, so
    /// stale cache-read/creation numbers from a previous call can never leak
    /// into the context-size display for a call that reported no cache usage
    /// (issue #441).
    pub(super) streaming_usage_call_reset_pending: bool,
    /// True when the last provider-reported usage no longer describes the
    /// active message list (set when a compaction event is applied). While
    /// stale, `current_stream_context_tokens()` returns `None` so the context
    /// display falls back to the local estimate. Cleared by the next usage
    /// report (issue #441).
    pub(super) streaming_context_stale: bool,
    // Accurate TPS tracking: counts model output generation time, not tool execution.
    /// Set while the provider is generating output tokens (text, reasoning, or tool-call JSON).
    pub(super) streaming_tps_start: Option<Instant>,
    /// Accumulated model-output generation time across agentic loop iterations.
    pub(super) streaming_tps_elapsed: Duration,
    /// Whether incoming provider output-token deltas should contribute to TPS.
    ///
    /// This is enabled while an API call has generated model output, and can stay enabled
    /// briefly after generation ends so late final usage snapshots still count.
    pub(super) streaming_tps_collect_output: bool,
    /// Accumulated output tokens across all API calls in a turn.
    ///
    /// Providers may emit repeated cumulative usage snapshots for a single API call,
    /// so we accumulate per-call deltas to avoid double counting.
    pub(super) streaming_total_output_tokens: u64,
    /// Latest provider output-token snapshot used for TPS display.
    ///
    /// We update this only when newly generated output tokens are observed. That keeps the
    /// displayed TPS anchored to the latest real token sample instead of decaying on every
    /// redraw while no new usage data has arrived.
    pub(super) streaming_tps_observed_output_tokens: u64,
    /// Streaming-only elapsed time corresponding to streaming_tps_observed_output_tokens.
    pub(super) streaming_tps_observed_elapsed: Duration,
    /// Bytes received after the latest provider usage sample in this request.
    pub(super) streaming_tps_pending_bytes: usize,
    /// Estimates for earlier requests that sent no final usage.
    pub(super) streaming_tps_prior_estimate: f32,
    /// Repetition detection: number of consecutive times the most recent n-gram
    /// has appeared at the end of the streaming buffer. Resets when new unique
    /// content arrives.
    pub(super) repetition_streak: u32,
    /// Last byte length checked for repetition. Small deltas are coalesced so
    /// the bounded tail scan does not run once per provider token fragment.
    pub(super) repetition_last_checked_len: usize,
}

impl StreamingProgress {
    /// Append to the live stream and bump the mutation counter.
    ///
    /// Every production mutation of `streaming_text` goes through these
    /// helpers so the counter cannot drift out of sync with the buffer.
    pub(super) fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.streaming_text.push_str(text);
        self.streaming_text_version = self.streaming_text_version.wrapping_add(1);
    }

    /// Append an owned delta, adopting its allocation when the live buffer is
    /// empty and copying only when it must join existing streamed text.
    pub(super) fn push_text_owned(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.streaming_text.is_empty() {
            self.streaming_text = text;
        } else {
            self.streaming_text.push_str(&text);
        }
        self.streaming_text_version = self.streaming_text_version.wrapping_add(1);
    }
}

impl StreamingProgress {
    /// Replace the live stream wholesale and bump the mutation counter.
    pub(super) fn set_text(&mut self, text: String) {
        self.streaming_text = text;
        self.streaming_text_version = self.streaming_text_version.wrapping_add(1);
        self.streaming_text_rewrite_version = self.streaming_text_rewrite_version.wrapping_add(1);
        self.reset_repetition();
    }
}

impl StreamingProgress {
    /// Clear the live stream and bump the mutation counter.
    pub(super) fn clear_text(&mut self) {
        self.streaming_text.clear();
        self.streaming_text_version = self.streaming_text_version.wrapping_add(1);
        self.streaming_text_rewrite_version = self.streaming_text_rewrite_version.wrapping_add(1);
    }
}

impl StreamingProgress {
    /// Truncate the live stream at a known UTF-8 boundary and bump its revision.
    pub(super) fn truncate_text(&mut self, new_len: usize) {
        self.streaming_text.truncate(new_len);
        self.streaming_text_version = self.streaming_text_version.wrapping_add(1);
        self.streaming_text_rewrite_version = self.streaming_text_rewrite_version.wrapping_add(1);
        self.repetition_last_checked_len = 0;
    }

    /// Move a streamed tail out and remove the separator immediately before it.
    pub(super) fn take_tail_and_trim_newlines(&mut self, start: usize) -> String {
        let tail = self.streaming_text.split_off(start);
        while self.streaming_text.ends_with('\n') {
            self.streaming_text.pop();
        }
        self.streaming_text_version = self.streaming_text_version.wrapping_add(1);
        self.streaming_text_rewrite_version = self.streaming_text_rewrite_version.wrapping_add(1);
        self.repetition_last_checked_len = 0;
        tail.trim_matches('\n').to_owned()
    }
}

impl StreamingProgress {
    /// Check whether the tail of `streaming_text` shows a repeating pattern.
    /// Returns `true` when the model appears stuck in a loop (same n-gram
    /// repeated `MIN_STREAK` times or more). The check is O(window) and
    /// intentionally cheap — called on every streaming delta.
    pub(super) fn check_repetition(&mut self) -> bool {
        const MIN_STREAK: u32 = 3;
        const MIN_CHUNK: usize = 10;
        const MAX_CHUNK: usize = 120;
        // Three copies are sufficient to prove a repeated suffix. Limiting
        // the scan to the largest candidate chunk repeated three times keeps
        // this per-delta guard bounded to 360 bytes instead of rescanning a
        // 2 KB tail, without missing any candidate in MIN_CHUNK..=MAX_CHUNK.
        const WINDOW: usize = MAX_CHUNK * MIN_STREAK as usize;

        let text = &self.streaming_text;
        if text.len() < self.repetition_last_checked_len {
            self.repetition_last_checked_len = 0;
        }
        if text
            .len()
            .saturating_sub(self.repetition_last_checked_len)
            < MIN_CHUNK
        {
            return false;
        }
        self.repetition_last_checked_len = text.len();
        // Use floor_char_boundary to avoid slicing inside a multi-byte
        // UTF-8 character (the char-boundary panic from issue #...).
        let window = text.len().min(WINDOW);
        let tail_start = text.floor_char_boundary(text.len().saturating_sub(window));
        let tail_len = text.len() - tail_start;
        if tail_len < MIN_CHUNK * MIN_STREAK as usize {
            self.repetition_streak = 0;
            return false;
        }
        let tail = &text[tail_start..];

        // Try chunk sizes from MIN_CHUNK..=MAX_CHUNK and look for the longest
        // repeating suffix. We want the *largest* stable chunk because that
        // catches real model-stuck loops (not coincidental word overlaps).
        let mut best_streak = 0u32;
        for chunk_size in (MIN_CHUNK..=MAX_CHUNK).rev() {
            if tail_len < chunk_size * MIN_STREAK as usize {
                continue;
            }
            let chunk_end = tail.floor_char_boundary(tail_len);
            let chunk_start = tail.floor_char_boundary(chunk_end.saturating_sub(chunk_size));
            let chunk = &tail[chunk_start..chunk_end];
            let mut streak = 1u32;
            let mut pos = chunk_start;
            while pos >= chunk_size {
                let prev_end = pos;
                let prev_start = tail.floor_char_boundary(prev_end - chunk_size);
                let prev = &tail[prev_start..prev_end];
                if prev == chunk {
                    streak += 1;
                    pos = prev_start;
                } else {
                    break;
                }
            }
            if streak >= MIN_STREAK && streak > best_streak {
                best_streak = streak;
            }
            // Early exit: found a long enough streak
            if best_streak >= MIN_STREAK {
                break;
            }
        }

        if best_streak >= MIN_STREAK {
            self.repetition_streak = best_streak;
            true
        } else {
            // Decay streak by 1 if new content arrived (allow brief noise)
            self.repetition_streak = self.repetition_streak.saturating_sub(1);
            false
        }
    }
}

impl StreamingProgress {
    /// Reset repetition state at the start of a new turn.
    pub(super) fn reset_repetition(&mut self) {
        self.repetition_streak = 0;
        self.repetition_last_checked_len = self.streaming_text.len();
    }
}

#[cfg(test)]
mod repetition_tests {
    use super::StreamingProgress;

    #[test]
    fn detects_three_repetitions_at_the_maximum_chunk_size() {
        let chunk = "x".repeat(120);
        let mut progress = StreamingProgress {
            streaming_text: format!("{chunk}{chunk}{chunk}"),
            ..StreamingProgress::default()
        };

        assert!(progress.check_repetition());
        assert!(progress.repetition_streak >= 3);
    }
}
