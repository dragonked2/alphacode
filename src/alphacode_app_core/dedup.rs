//! Tool output deduplication for token-efficient long sessions.
//!
//! Long autonomous sessions frequently read the same file, run the same
//! `ls`, or get the same `git status` output back repeatedly. Each redundant
//! copy is sent to the model on the next provider turn, where it consumes
//! both input tokens and prompt-cache lookup cost. The dedup module keeps a
//! fixed-capacity LRU map from a fast hash of the output to a short
//! placeholder and the first-seen index, so subsequent identical outputs can
//! be replaced by a cheap `[tool_output_3: repeated, see turn 17]` marker.
//!
//! The module is intentionally small (a single global registry + per-tool
//! overrides) because the hot path is "is this output new or repeated?" and
//! we cannot afford a Mutex lock per call. The registry uses `parking_lot`'s
//! sharded lock-free table is not appropriate here because the canonical
//! dedup is on the order of microseconds per call; we use a single
//! `Mutex<Vec<Entry>>` and accept the lock because the critical section is
//! two pointer pushes and a hash.
//!
//! ## Activation
//!
//! Dedup is opt-in per tool. Tools that produce deterministic output (file
//! reads, git commands, package metadata) should call [`should_dedup`] before
//! serializing their result; if it returns `Some(marker)`, the caller
//! replaces the body with the marker and the model still gets the original
//! text on demand via a follow-up tool call. Tools with non-deterministic
//! output (e.g. `bash` running `date`) should NOT dedup.
//!
//! ## Bounds
//!
//! The cache is bounded to [`DEFAULT_CAPACITY`] entries. Old entries are
//! evicted FIFO; if a dedup candidate is evicted before its first repeat, it
//! is reported as "new" and the model gets the full body. This trades a
//! small false-negative rate for bounded memory growth in month-long
//! sessions.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Mutex;
use std::time::Instant;

/// Default cache size. Sized to comfortably hold a few hours of tool output
/// in a typical session while staying well under 1 MB.
pub const DEFAULT_CAPACITY: usize = 4096;

/// Minimum output length to consider for dedup. Outputs smaller than this
/// are usually cheap enough that the placeholder would cost more than the
/// saving, and short outputs are also more likely to collide on a hash.
pub const MIN_DEDUP_LEN: usize = 256;

/// How many turns an entry is kept before eviction. Bounded so the cache
/// reflects recent context, not session-wide history.
const MAX_AGE_TURNS: u64 = 256;

struct Entry {
    hash: u64,
    first_turn: u64,
    last_seen_turn: u64,
    bytes_seen: u64,
    placeholder: String,
}

struct Cache {
    /// Insertion order of the cached hashes. Used for FIFO eviction: the
    /// oldest entry is always at the front. Keeping the order separately
    /// from the map means eviction is O(1) — no index rebuild is needed when
    /// entries are dropped.
    order: VecDeque<u64>,
    /// Cached entries keyed by the hash of their body.
    by_hash: HashMap<u64, Entry>,
    /// Current monotonic turn counter.
    turn: u64,
    /// When the cache was last read or written.
    last_touched: Option<Instant>,
}

impl Cache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(DEFAULT_CAPACITY),
            by_hash: HashMap::with_capacity(DEFAULT_CAPACITY),
            turn: 0,
            last_touched: None,
        }
    }

    /// Bump the turn counter. Called once at the start of every model turn
    /// so we can age out entries that are no longer relevant.
    ///
    /// Returns the new turn number.
    fn advance_turn(&mut self) -> u64 {
        self.turn = self.turn.saturating_add(1);
        // Opportunistic eviction: drop entries older than MAX_AGE_TURNS.
        // `order` is insertion-ordered and `first_turn` never decreases along
        // it, so the expired entries are always at the front.
        while let Some(&hash) = self.order.front() {
            let expired = self
                .by_hash
                .get(&hash)
                .is_some_and(|entry| self.turn.saturating_sub(entry.first_turn) > MAX_AGE_TURNS);
            if !expired {
                break;
            }
            self.order.pop_front();
            self.by_hash.remove(&hash);
        }
        self.turn
    }

    /// Insert a new entry, evicting the oldest entries when the cache is at
    /// capacity. The caller must have already checked for an existing entry
    /// with the same hash.
    fn insert(&mut self, entry: Entry) {
        while self.by_hash.len() >= DEFAULT_CAPACITY {
            let Some(hash) = self.order.pop_front() else {
                break;
            };
            self.by_hash.remove(&hash);
        }
        let hash = entry.hash;
        self.by_hash.insert(hash, entry);
        self.order.push_back(hash);
    }

    /// Cache-aware half of [`should_dedup`].
    ///
    /// Returns `Some(marker)` when `body` repeats a cached output and
    /// `None` when it is new. Kept on the cache so the behaviour can be
    /// exercised against a private cache instead of the process-global one.
    fn should_dedup(&mut self, tool_name: &str, body: &str) -> Option<String> {
        if !is_dedupable(tool_name) {
            return None;
        }
        if body.len() < MIN_DEDUP_LEN {
            return None;
        }
        let hash = hash_bytes(body.as_bytes());
        self.last_touched = Some(Instant::now());
        let turn = self.turn;

        // Look the body up BEFORE evicting anything: a repeat must be
        // answered from the cache even when the cache sits at capacity.
        // Evicting first could drop the very entry being looked up and
        // report a known repeat as new.
        if let Some(entry) = self.by_hash.get_mut(&hash) {
            entry.last_seen_turn = turn;
            entry.bytes_seen = entry.bytes_seen.saturating_add(body.len() as u64);
            let placeholder = entry.placeholder.clone();
            record_dedup_bytes(body.len() as u64);
            return Some(placeholder);
        }

        let placeholder = format!(
            "[{}_output_dedup_{}: repeated below; call the tool again if you need the full body]",
            tool_name, turn
        );
        self.insert(Entry {
            hash,
            first_turn: turn,
            last_seen_turn: turn,
            bytes_seen: body.len() as u64,
            placeholder: placeholder.clone(),
        });
        None
    }
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn cache() -> std::sync::MutexGuard<'static, Option<Cache>> {
    let mut g = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if g.is_none() {
        *g = Some(Cache::new());
    }
    g
}

/// Bump the dedup turn counter. Call at the top of every model turn.
///
/// Returns the new turn number.
pub fn advance_turn() -> u64 {
    let mut g = cache();
    match g.as_mut() {
        Some(c) => c.advance_turn(),
        None => 0,
    }
}

/// Compute the dedup hash for `body`. Uses a fast, non-cryptographic hasher
/// so two identical files always produce the same hash.
pub fn hash_bytes(body: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    body.hash(&mut h);
    h.finish()
}

/// Returns `Some(marker)` if `body` is a duplicate of a previously seen
/// tool output, and `None` if it is new (and should be sent in full to the
/// model). The `marker` is the placeholder text to substitute for the
/// output body.
pub fn should_dedup(tool_name: &str, body: &str) -> Option<String> {
    let mut g = cache();
    let cache = g.get_or_insert_with(Cache::new);
    cache.should_dedup(tool_name, body)
}

/// Tools whose output is deterministic. Extend this as more tools opt in.
fn is_dedupable(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "read"
            | "read_file"
            | "file_read"
            | "cat"
            | "git_status"
            | "git_log"
            | "git_diff"
            | "ls"
            | "list_dir"
            | "glob"
            | "grep"
            | "search"
            | "package_metadata"
            | "env_check"
            | "schema"
            | "lsp_definition"
            | "lsp_references"
            | "lsp_symbols"
            | "task_list"
            | "todos"
    )
}

/// Statistics about the dedup cache.  Useful for the health snapshot.
#[derive(Debug, Clone, Copy)]
pub struct DedupStats {
    pub entries: usize,
    pub capacity: usize,
    pub current_turn: u64,
    pub total_dedup_bytes: u64,
}

static TOTAL_DEDUP_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn stats() -> DedupStats {
    let g = cache();
    let Some(cache) = g.as_ref() else {
        return DedupStats {
            entries: 0,
            capacity: DEFAULT_CAPACITY,
            current_turn: 0,
            total_dedup_bytes: TOTAL_DEDUP_BYTES.load(std::sync::atomic::Ordering::Relaxed),
        };
    };
    DedupStats {
        entries: cache.by_hash.len(),
        capacity: DEFAULT_CAPACITY,
        current_turn: cache.turn,
        total_dedup_bytes: TOTAL_DEDUP_BYTES.load(std::sync::atomic::Ordering::Relaxed),
    }
}

/// Record the byte savings from a dedup hit.  Called internally by
/// `should_dedup` when a hit occurs so the health snapshot sees how many
/// tokens the cache has saved the model.
pub fn record_dedup_bytes(bytes: u64) {
    TOTAL_DEDUP_BYTES.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
}

/// Returns the timestamp the cache was last touched, or `None` if it has
/// never been used.  Used by the health monitor to decide whether to flush.
pub fn last_touched() -> Option<Instant> {
    let g = cache();
    g.as_ref().and_then(|cache| cache.last_touched)
}

// ---------------------------------------------------------------------------
// Redundant-call guard: rejects identical (tool, params) within a sliding window
// ---------------------------------------------------------------------------

/// Minimum number of turns between identical tool+params calls before they're
/// considered redundant. A window of 3 means the same call within 3 turns is
/// rejected.
const REDUNDANT_CALL_WINDOW: u64 = 3;

/// Minimum output size (bytes) to consider for near-duplicate detection.
/// Small outputs are cheap to re-fetch, so we don't guard those.
const NEAR_DUP_MIN_OUTPUT: usize = 512;

/// A record of a tool call for redundant-call detection.
#[derive(Debug, Clone)]
struct CallRecord {
    tool_name: String,
    params_hash: u64,
    output_hash: u64,
    turn: u64,
}

/// Sliding-window guard that rejects redundant tool calls.
pub struct CallGuard {
    records: VecDeque<CallRecord>,
    window_size: u64,
}

impl CallGuard {
    pub fn new() -> Self {
        Self {
            records: VecDeque::with_capacity(256),
            window_size: REDUNDANT_CALL_WINDOW,
        }
    }

    /// Check if a tool call should be rejected as redundant.
    /// Returns `Some(reason)` if the call is redundant, `None` if allowed.
    pub fn should_reject(
        &self,
        tool_name: &str,
        params: &[u8],
        current_turn: u64,
    ) -> Option<String> {
        let params_hash = hash_bytes(params);

        for record in self.records.iter().rev() {
            // Only check within the window
            if current_turn.saturating_sub(record.turn) > self.window_size {
                break;
            }
            if record.tool_name == tool_name && record.params_hash == params_hash {
                return Some(format!(
                    "Redundant call: {} with identical parameters was already executed {} turns ago (result #{} in context). Reuse the existing result.",
                    tool_name,
                    current_turn.saturating_sub(record.turn),
                    record.turn
                ));
            }
        }
        None
    }

    /// Check if a tool output is a near-duplicate of a recent output.
    /// Near-duplicate = same tool + output within NEAR_DUP_MIN_OUTPUT bytes.
    pub fn is_near_duplicate(
        &self,
        tool_name: &str,
        output: &str,
        current_turn: u64,
    ) -> Option<String> {
        if output.len() < NEAR_DUP_MIN_OUTPUT {
            return None;
        }
        let output_hash = hash_bytes(output.as_bytes());

        for record in self.records.iter().rev() {
            if current_turn.saturating_sub(record.turn) > self.window_size {
                break;
            }
            if record.tool_name == tool_name && record.output_hash == output_hash {
                return Some(format!(
                    "Near-duplicate output: {} produced identical output {} turns ago. Reuse the existing result.",
                    tool_name,
                    current_turn.saturating_sub(record.turn)
                ));
            }
        }
        None
    }

    /// Record a tool call for future redundancy checks.
    pub fn record(&mut self, tool_name: &str, params: &[u8], output: &str, turn: u64) {
        let record = CallRecord {
            tool_name: tool_name.to_string(),
            params_hash: hash_bytes(params),
            output_hash: hash_bytes(output.as_bytes()),
            turn,
        };

        // Evict old records outside the window
        while let Some(front) = self.records.front() {
            if turn.saturating_sub(front.turn) > self.window_size * 2 {
                self.records.pop_front();
            } else {
                break;
            }
        }

        self.records.push_back(record);
    }

    /// Clear all records (e.g., on compaction or session reset).
    pub fn clear(&mut self) {
        self.records.clear();
    }
}

impl Default for CallGuard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Observe the turn counter and advance it in one atomic step.
    ///
    /// The dedup cache is process-global, so a `stats()` + `advance_turn()`
    /// pair can race with another thread's advance (another test, or a live
    /// session) and observe a jump of more than one turn. Reading the counter
    /// and advancing it under the same lock keeps the observation atomic.
    fn observe_and_advance_turn() -> (u64, u64) {
        let mut g = cache();
        let cache = g.as_mut().expect("cache is initialized on demand");
        let before = cache.turn;
        let after = cache.advance_turn();
        (before, after)
    }

    #[test]
    fn first_seen_is_not_deduped() {
        // Reset by advancing to a fresh turn
        advance_turn();
        let out = "x".repeat(500);
        let result = should_dedup("read", &out);
        assert!(result.is_none(), "first occurrence should not be deduped");
    }

    #[test]
    fn second_seen_is_deduped() {
        let out = "deterministic content for testing dedup".repeat(20);
        assert!(should_dedup("read", &out).is_none());
        let marker = should_dedup("read", &out);
        assert!(marker.is_some(), "second occurrence should dedup");
        assert!(marker.unwrap().starts_with("[read_output_dedup_"));
    }

    #[test]
    fn short_outputs_are_not_deduped() {
        let out = "tiny";
        assert!(should_dedup("read", out).is_none());
        assert!(should_dedup("read", out).is_none());
    }

    #[test]
    fn non_dedupable_tool_is_ignored() {
        let out = "x".repeat(2000);
        assert!(should_dedup("bash", &out).is_none());
        assert!(should_dedup("bash", &out).is_none());
    }

    #[test]
    fn hash_is_stable() {
        let h1 = hash_bytes(b"hello world");
        let h2 = hash_bytes(b"hello world");
        let h3 = hash_bytes(b"hello WORLD");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[test]
    fn advance_turn_increments() {
        let (before, after) = observe_and_advance_turn();
        assert_eq!(after, before + 1);
    }

    #[test]
    fn repeat_is_deduped_even_when_the_cache_is_full() {
        // Fill a private cache to capacity, then check that a repeat of the
        // oldest entry is still recognised: eviction must not run before the
        // lookup.
        let mut cache = Cache::new();
        let filler: Vec<String> = (0..DEFAULT_CAPACITY)
            .map(|i| format!("filler body {i} {}", "x".repeat(MIN_DEDUP_LEN)))
            .collect();
        for body in &filler {
            assert!(cache.should_dedup("read", body).is_none());
        }
        assert_eq!(cache.by_hash.len(), DEFAULT_CAPACITY);

        assert!(
            cache.should_dedup("read", &filler[0]).is_some(),
            "a repeat must be deduped even when the cache is at capacity"
        );
    }

    #[test]
    fn dedup_hits_record_saved_bytes() {
        let out = format!("unique body for byte accounting {}", "y".repeat(300));
        let before = stats().total_dedup_bytes;
        let mut cache = Cache::new();
        assert!(cache.should_dedup("grep", &out).is_none());
        assert!(cache.should_dedup("grep", &out).is_some());
        let saved = stats().total_dedup_bytes.saturating_sub(before);
        assert!(
            saved >= out.len() as u64,
            "a dedup hit must record the bytes it saved (saved {saved}, body {})",
            out.len()
        );
    }
}
