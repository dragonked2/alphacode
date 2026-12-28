//! Bounded memoization for provider tool-schema building.
//!
//! Every provider request rebuilds the wire form of the whole toolset:
//! the OpenAI adapter runs schema-compatibility, strict-support, and
//! strict-normalization passes per tool, the Gemini adapter runs its
//! keyword-subset conversion plus description sanitization, and the
//! Anthropic adapter re-clones and re-merges every input schema. That
//! work repeats on every turn iteration and every transport retry even
//! though the toolset (names, descriptions, input schemas) and the
//! relevant configuration (description cap, OAuth/cache flags) almost
//! never change within a session.
//!
//! [`SchemaMemo`] caches the built output keyed by a stable 128-bit
//! fingerprint of exactly those inputs ([`SchemaFingerprint`]). A hit
//! returns a clone of the previously built value, so the output is
//! byte-identical to an uncached build and callers may freely mutate
//! what they receive. Any change to a tool name, description, schema
//! (including object key order), or a configuration value the caller
//! folds into the fingerprint produces a different key and therefore a
//! rebuild — there is no explicit invalidation to forget.
//!
//! The cache is bounded two ways: at most `capacity` entries (least
//! recently used evicted first) and inputs larger than
//! `max_input_bytes` are built but never stored, so a pathological
//! toolset cannot pin unbounded memory. Fingerprinting is a single
//! allocation-free hash walk over the inputs, far cheaper than the
//! multi-pass allocating transforms it replaces on a hit.

use crate::alphacode_message_types::ToolDefinition;
use serde_json::Value;
use std::sync::Mutex;

/// Stable 128-bit fingerprint of everything a schema build depends on.
///
/// Two independent 64-bit hashes (FNV-1a and a rotate-multiply mix) are
/// fed the same length-prefixed byte stream, so distinct inputs that
/// would concatenate ambiguously (`"ab" + "c"` vs `"a" + "bc"`) still
/// fingerprint differently, and an accidental collision needs both
/// hashes to collide at once. The fingerprint is order-sensitive:
/// reordered tools or reordered schema keys miss the cache rather than
/// risk returning output whose key order differs from a fresh build.
#[derive(Debug, Clone)]
pub struct SchemaFingerprint {
    hash_a: u64,
    hash_b: u64,
    input_bytes: usize,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const MIX_MULTIPLIER: u64 = 0x517c_c1b7_2722_0a95;

impl SchemaFingerprint {
    /// Start a fingerprint for one build site. The namespace keeps
    /// different adapters' outputs from ever sharing a key, and the
    /// version suffix lets a future transform change retire old keys.
    pub fn new(namespace: &str) -> Self {
        let mut fingerprint = Self {
            hash_a: FNV_OFFSET,
            hash_b: 0x9e37_79b9_7f4a_7c15,
            input_bytes: 0,
        };
        fingerprint.write_str(namespace);
        fingerprint
    }

    fn mix_word(&mut self, word: u64) {
        self.hash_a ^= word;
        self.hash_a = self.hash_a.wrapping_mul(FNV_PRIME);
        self.hash_b = (self.hash_b.rotate_left(5) ^ word).wrapping_mul(MIX_MULTIPLIER);
    }

    /// Fold raw bytes in, length-prefixed so field boundaries matter.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.input_bytes = self.input_bytes.saturating_add(bytes.len());
        self.mix_word(bytes.len() as u64);
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.mix_word(u64::from_le_bytes(chunk.try_into().unwrap_or_default()));
        }
        let tail = chunks.remainder();
        if !tail.is_empty() {
            let mut word = (tail.len() as u64) << 56;
            for (index, byte) in tail.iter().enumerate() {
                word |= u64::from(*byte) << (index * 8);
            }
            self.mix_word(word);
        }
    }

    pub fn write_str(&mut self, text: &str) {
        self.write_bytes(text.as_bytes());
    }

    pub fn write_bool(&mut self, value: bool) {
        self.mix_word(0xB0_01);
        self.mix_word(u64::from(value));
    }

    pub fn write_usize(&mut self, value: usize) {
        self.mix_word(0xB0_02);
        self.mix_word(value as u64);
    }

    /// Fold a JSON value in structurally: type tags, lengths, object
    /// keys in iteration order, and numbers by exact representation
    /// (`1` and `1.0` fingerprint differently, which only costs a
    /// rebuild, never a wrong hit).
    pub fn write_value(&mut self, value: &Value) {
        match value {
            Value::Null => self.mix_word(0),
            Value::Bool(flag) => {
                self.mix_word(1);
                self.write_bool(*flag);
            }
            Value::Number(number) => {
                self.mix_word(2);
                if let Some(signed) = number.as_i64() {
                    self.mix_word(0);
                    self.mix_word(signed as u64);
                } else if let Some(unsigned) = number.as_u64() {
                    self.mix_word(1);
                    self.mix_word(unsigned);
                } else if let Some(float) = number.as_f64() {
                    self.mix_word(2);
                    self.mix_word(float.to_bits());
                }
            }
            Value::String(text) => {
                self.mix_word(3);
                self.write_str(text);
            }
            Value::Array(items) => {
                self.mix_word(4);
                self.write_usize(items.len());
                for item in items {
                    self.write_value(item);
                }
            }
            Value::Object(map) => {
                self.mix_word(5);
                self.write_usize(map.len());
                for (key, item) in map {
                    self.write_str(key);
                    self.write_value(item);
                }
            }
        }
    }

    /// Fold a whole toolset in: count, then each tool's name,
    /// description, and input schema, in order. These are the only
    /// `ToolDefinition` fields the adapters read.
    pub fn write_tools(&mut self, tools: &[ToolDefinition]) {
        self.write_usize(tools.len());
        for tool in tools {
            self.write_str(&tool.name);
            self.write_str(&tool.description);
            self.write_value(&tool.input_schema);
        }
    }

    fn key(&self) -> u128 {
        (u128::from(self.hash_a) << 64) | u128::from(self.hash_b)
    }

    /// Total input bytes folded in; used to refuse caching oversized
    /// inputs. Approximate (string payloads, not container overhead),
    /// which is all a memory bound needs.
    pub fn input_bytes(&self) -> usize {
        self.input_bytes
    }
}

/// Thread-safe bounded LRU memo for one schema-build site.
///
/// One `static` per adapter: entries never compete across adapters,
/// and each site picks bounds matching its output size. The build
/// closure runs outside the lock, so a slow build never blocks hits
/// for other keys and a build that itself consults another memo
/// cannot deadlock. Two threads missing the same key concurrently may
/// both build; the outputs are identical by construction and the
/// later insert simply replaces the earlier entry.
pub struct SchemaMemo<T> {
    /// Front is least recently used, back is most recently used.
    entries: Mutex<Vec<(u128, T)>>,
    capacity: usize,
    max_input_bytes: usize,
}

impl<T: Clone> SchemaMemo<T> {
    pub const fn new(capacity: usize, max_input_bytes: usize) -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            capacity,
            max_input_bytes,
        }
    }

    /// Return the memoized output for `fingerprint`, building (and,
    /// bounds permitting, storing) it on a miss.
    pub fn get_or_build(&self, fingerprint: &SchemaFingerprint, build: impl FnOnce() -> T) -> T {
        let key = fingerprint.key();
        {
            let mut entries = self.lock();
            if let Some(position) = entries.iter().position(|(entry_key, _)| *entry_key == key) {
                // Refresh recency, then clone out from under the lock's
                // protection so callers own (and may mutate) the result.
                let entry = entries.remove(position);
                let value = entry.1.clone();
                entries.push(entry);
                return value;
            }
        }

        let built = build();

        if self.capacity > 0 && fingerprint.input_bytes() <= self.max_input_bytes {
            let mut entries = self.lock();
            entries.retain(|(entry_key, _)| *entry_key != key);
            entries.push((key, built.clone()));
            while entries.len() > self.capacity {
                entries.remove(0);
            }
        }
        built
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(u128, T)>> {
        // A poisoned lock only means some thread panicked while holding
        // it; the entries are still structurally sound, and schema
        // building must not start failing requests because of it.
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tool(name: &str, description: &str, schema: Value) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: description.to_string(),
            input_schema: schema,
        }
    }

    fn fingerprint(tools: &[ToolDefinition], cap: usize) -> SchemaFingerprint {
        let mut fingerprint = SchemaFingerprint::new("test-build-v1");
        fingerprint.write_usize(cap);
        fingerprint.write_tools(tools);
        fingerprint
    }

    #[test]
    fn repeated_calls_build_once_and_return_identical_output() {
        // Structural before/after: an uncached build runs the transform
        // on every one of the N calls; memoized, it runs exactly once.
        const CALLS: usize = 50;
        let memo: SchemaMemo<Value> = SchemaMemo::new(4, 1 << 20);
        let tools = vec![
            tool(
                "read",
                "Read a file",
                json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            ),
            tool(
                "bash",
                "Run a command",
                json!({"type": "object", "properties": {"command": {"type": "string"}}}),
            ),
        ];
        let fingerprint = fingerprint(&tools, 1024);
        let builds = AtomicUsize::new(0);
        let mut first = None;
        for _ in 0..CALLS {
            let built = memo.get_or_build(&fingerprint, || {
                builds.fetch_add(1, Ordering::SeqCst);
                json!({"tools": ["read", "bash"]})
            });
            match &first {
                None => first = Some(built),
                Some(expected) => assert_eq!(&built, expected),
            }
        }
        assert_eq!(
            builds.load(Ordering::SeqCst),
            1,
            "1 rebuild per {CALLS} calls"
        );
        assert_eq!(memo.len(), 1);
    }

    #[test]
    fn changed_schema_description_or_config_misses() {
        let memo: SchemaMemo<String> = SchemaMemo::new(8, 1 << 20);
        let builds = AtomicUsize::new(0);
        let build_for = |fingerprint: &SchemaFingerprint, label: &str| {
            memo.get_or_build(fingerprint, || {
                builds.fetch_add(1, Ordering::SeqCst);
                label.to_string()
            })
        };

        let base = vec![tool("read", "Read", json!({"type": "object"}))];
        assert_eq!(build_for(&fingerprint(&base, 1024), "base"), "base");
        assert_eq!(build_for(&fingerprint(&base, 1024), "again"), "base");
        assert_eq!(builds.load(Ordering::SeqCst), 1);

        // Schema change.
        let changed_schema = vec![tool(
            "read",
            "Read",
            json!({"type": "object", "properties": {"path": {"type": "string"}}}),
        )];
        assert_eq!(
            build_for(&fingerprint(&changed_schema, 1024), "schema"),
            "schema"
        );
        // Description change.
        let changed_description = vec![tool("read", "Read more", json!({"type": "object"}))];
        assert_eq!(
            build_for(&fingerprint(&changed_description, 1024), "description"),
            "description"
        );
        // Tool added.
        let mut added = base.clone();
        added.push(tool("bash", "Run", json!({"type": "object"})));
        assert_eq!(build_for(&fingerprint(&added, 1024), "added"), "added");
        // Configuration (description cap) change.
        assert_eq!(build_for(&fingerprint(&base, 4096), "cap"), "cap");
        assert_eq!(builds.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn fingerprint_is_order_and_boundary_sensitive() {
        let a = tool("a", "first", json!({"type": "object"}));
        let b = tool("b", "second", json!({"type": "object"}));
        let forward = fingerprint(&[a.clone(), b.clone()], 1024).key();
        let reversed = fingerprint(&[b, a], 1024).key();
        assert_ne!(forward, reversed, "tool order must matter");

        // Length prefixes: "ab"+"c" must not fingerprint as "a"+"bc".
        let split_one = vec![tool("ab", "c", json!({}))];
        let split_two = vec![tool("a", "bc", json!({}))];
        assert_ne!(
            fingerprint(&split_one, 1024).key(),
            fingerprint(&split_two, 1024).key()
        );

        // Number representation: 1 vs 1.0 miss rather than share output.
        let int = vec![tool("n", "n", json!({"minimum": 1}))];
        let float = vec![tool("n", "n", json!({"minimum": 1.0}))];
        assert_ne!(
            fingerprint(&int, 1024).key(),
            fingerprint(&float, 1024).key()
        );
    }

    #[test]
    fn eviction_is_bounded_and_least_recently_used() {
        let memo: SchemaMemo<usize> = SchemaMemo::new(2, 1 << 20);
        let builds = AtomicUsize::new(0);
        let fingerprint_for =
            |name: &str| fingerprint(&[tool(name, "d", json!({"type": "object"}))], 1024);
        let get = |name: &str, value: usize| {
            memo.get_or_build(&fingerprint_for(name), || {
                builds.fetch_add(1, Ordering::SeqCst);
                value
            })
        };

        assert_eq!(get("a", 1), 1);
        assert_eq!(get("b", 2), 2);
        // Touch "a" so "b" becomes least recently used.
        assert_eq!(get("a", 99), 1);
        assert_eq!(get("c", 3), 3);
        assert_eq!(memo.len(), 2, "capacity bound holds");
        // "b" was evicted and rebuilds; "a" and "c" still hit.
        assert_eq!(get("b", 2), 2);
        assert_eq!(builds.load(Ordering::SeqCst), 4);
        assert_eq!(memo.len(), 2);
    }

    #[test]
    fn oversized_input_is_built_but_not_cached() {
        let memo: SchemaMemo<usize> = SchemaMemo::new(4, 16);
        let builds = AtomicUsize::new(0);
        let big = vec![tool("big", &"x".repeat(4096), json!({"type": "object"}))];
        for _ in 0..3 {
            let value = memo.get_or_build(&fingerprint(&big, 1024), || {
                builds.fetch_add(1, Ordering::SeqCst);
                7
            });
            assert_eq!(value, 7);
        }
        assert_eq!(builds.load(Ordering::SeqCst), 3);
        assert_eq!(memo.len(), 0);
    }

    #[test]
    fn concurrent_callers_get_identical_output() {
        let memo: SchemaMemo<Value> = SchemaMemo::new(4, 1 << 20);
        let tools = vec![tool("read", "Read", json!({"type": "object"}))];
        let fingerprint = fingerprint(&tools, 1024);
        let builds = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..25 {
                        let built = memo.get_or_build(&fingerprint, || {
                            builds.fetch_add(1, Ordering::SeqCst);
                            json!({"ok": true})
                        });
                        assert_eq!(built, json!({"ok": true}));
                    }
                });
            }
        });
        // Racing first misses may each build, but never more than one
        // per thread, and afterwards the entry is warm.
        let settled = builds.load(Ordering::SeqCst);
        assert!((1..=8).contains(&settled), "builds: {settled}");
        let _ = memo.get_or_build(&fingerprint, || {
            builds.fetch_add(1, Ordering::SeqCst);
            json!({"ok": false})
        });
        assert_eq!(builds.load(Ordering::SeqCst), settled);
    }
}
