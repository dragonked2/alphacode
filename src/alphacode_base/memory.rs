//! Memory system for cross-session learning
//!
//! Provides persistent memory that survives across sessions, organized by:
//! - Project (per working directory)
//! - Global (user-level preferences)
//!
//! Integrates with the configured sidecar for relevance verification and extraction.

use crate::memory_graph::{GRAPH_VERSION, MemoryGraph};
use crate::memory_types::{
    InjectedMemoryItem, MemoryActivity, MemoryEvent, MemoryEventKind, MemoryState, StepResult,
    StepStatus,
    ranking::{top_k_by_ord, top_k_by_score},
};
use crate::sidecar::Sidecar;
use crate::storage;
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

#[path = "memory/activity.rs"]
mod activity;
mod cache;
#[path = "memory/pending.rs"]
mod pending;
#[path = "memory_prompt.rs"]
mod prompt_support;

pub use crate::memory_types::{
    MemoryCategory, MemoryEntry, MemoryScope, MemoryStore, Reinforcement, TrustLevel,
    format_relevant_display_prompt, format_relevant_prompt,
};
use crate::memory_types::{
    collect_skill_query_terms, format_entries_for_prompt, memory_matches_search,
    normalize_memory_search_text, normalize_search_text, skill_retrieval_bonus,
};
pub use activity::{
    activity_snapshot, add_event, apply_remote_activity_snapshot, check_staleness, clear_activity,
    get_activity, pipeline_start, pipeline_update, record_injected_prompt, set_state,
};
use cache::{cache_graph, cached_graph, cached_graph_arc};
pub use pending::{
    PendingMemory, clear_all_injected_memories, clear_all_pending_memory, clear_injected_memories,
    clear_pending_memory, has_any_pending_memory, has_pending_memory, is_memory_injected,
    is_memory_injected_any, mark_memories_injected, mark_memories_known, set_pending_memory,
    set_pending_memory_with_ids, set_pending_memory_with_ids_and_display, sync_injected_memories,
    take_pending_memory,
};
pub(crate) use pending::{
    begin_memory_check_generation, finish_memory_check_generation,
    mark_memories_known_for_generation, memory_check_generation_active, publish_memory_check,
};

/// Aggregate graph-health counters used by the ambient prompt.
///
/// The counters describe one [`MemoryGraph`] exactly as the ambient health
/// gatherer previously enumerated it, but computing them from a cached
/// [`Arc<MemoryGraph>`] avoids deep-cloning the entire graph per ambient
/// cycle just to produce a handful of integers (audit M22).
#[derive(Debug, Clone, Default)]
pub struct GraphHealthStats {
    pub total: usize,
    pub active: usize,
    pub inactive: usize,
    /// Active entries whose effective confidence is below 0.1.
    pub low_confidence: usize,
    /// Active entries with no embedding vector yet.
    pub missing_embeddings: usize,
    /// Times an edge of kind `Contradicts` appears; divide by 2 for the edge
    /// count because the edges are stored bidirectionally.
    pub contradiction_marks: usize,
    pub last_consolidation: Option<DateTime<Utc>>,
}

/// Compute [`GraphHealthStats`] for one graph without mutating or cloning it.
fn graph_health_stats(graph: &MemoryGraph) -> GraphHealthStats {
    let mut stats = GraphHealthStats::default();
    for entry in graph.memories.values() {
        stats.total += 1;
        if entry.active {
            stats.active += 1;
            if entry.effective_confidence() < 0.1 {
                stats.low_confidence += 1;
            }
            if entry.embedding.is_none() {
                stats.missing_embeddings += 1;
            }
        } else {
            stats.inactive += 1;
        }
    }
    for edges in graph.edges.values() {
        for edge in edges {
            if matches!(edge.kind, crate::memory_graph::EdgeKind::Contradicts) {
                stats.contradiction_marks += 1;
            }
        }
    }
    stats.last_consolidation = graph.metadata.last_cluster_update;
    stats
}
pub(crate) use prompt_support::format_context_for_extraction;
pub use prompt_support::{
    focus_query_text, format_context_for_relevance, format_focused_query_for_relevance,
};

const LEGACY_NOTE_CATEGORY: &str = "note";
const MEMORY_RELEVANCE_MAX_CANDIDATES: usize = 30;
const MEMORY_RELEVANCE_MAX_RESULTS: usize = 10;

// Serializes read/modify/write operations initiated by this manager in this
// process. Raw graph saves and cross-process callers still need a storage
// transaction/CAS contract. Never hold this guard across an async await.
static MEMORY_MUTATION_LOCK: Mutex<()> = Mutex::new(());

fn memory_mutation_guard() -> Result<MutexGuard<'static, ()>> {
    MEMORY_MUTATION_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("Memory mutation lock poisoned; reload state before retrying"))
}

fn regular_memory_file(path: &std::path::Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => anyhow::bail!("Memory path is not a regular file: {}", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn usable_vector(vector: &[f32]) -> bool {
    !vector.is_empty()
        && vector.iter().all(|value| value.is_finite())
        && vector.iter().any(|value| *value != 0.0)
}

fn comparable_vectors(query: &[f32], candidate: &[f32]) -> bool {
    query.len() == candidate.len() && usable_vector(candidate)
}

// Releases the per-session pending-check slot on cancellation or unwinding,
// including when the runtime drops a task before its first poll.
struct MemoryCheckGuard(String, u64);

impl Drop for MemoryCheckGuard {
    fn drop(&mut self) {
        finish_memory_check_generation(&self.0, self.1);
    }
}

/// Producer of synthetic [`MemoryEntry`] values contributed by a higher layer.
///
/// Used to invert the legacy `memory -> skill` dependency: the `skill` layer
/// (which already depends on `MemoryEntry`) registers a provider that turns the
/// shared skill registry into synthetic memory entries, instead of `memory`
/// reaching up into `skill::SkillRegistry`.
type SyntheticEntryProvider = fn() -> Vec<MemoryEntry>;

static SYNTHETIC_ENTRY_PROVIDERS: std::sync::LazyLock<
    std::sync::RwLock<Vec<SyntheticEntryProvider>>,
> = std::sync::LazyLock::new(|| std::sync::RwLock::new(Vec::new()));

/// Register a provider of synthetic memory entries (e.g. skills).
///
/// Inverts `memory -> skill`: higher layers register their synthetic-entry
/// source here at startup so `memory` stays free of upward references.
pub fn register_synthetic_entry_provider(provider: SyntheticEntryProvider) {
    let mut providers = SYNTHETIC_ENTRY_PROVIDERS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !providers
        .iter()
        .any(|known| std::ptr::fn_addr_eq(*known, provider))
    {
        providers.push(provider);
    }
}

fn collect_synthetic_entries() -> Vec<MemoryEntry> {
    let providers = SYNTHETIC_ENTRY_PROVIDERS
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let mut entries = Vec::new();
    for provider in providers {
        entries.extend(provider());
    }
    entries
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LegacyNotesFile {
    #[serde(default)]
    entries: Vec<LegacyNoteEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyNoteEntry {
    id: String,
    content: String,
    created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
}

pub type MemoryEventSink = Arc<dyn Fn(crate::protocol::ServerEvent) + Send + Sync>;

/// Whether the user opted into the memory sidecar (LLM precision judge) mode.
///
/// This is the *configured* intent, not whether an LLM is actually reachable.
/// It defaults to `true`: the LLM precision-judge path is the only mode that is
/// reliably productive, so memory uses it unless the user explicitly opts into
/// the no-LLM hybrid path (`agents.memory_sidecar_enabled = false`).
pub fn memory_sidecar_enabled() -> bool {
    crate::config::config().agents.memory_sidecar_enabled
}

/// Whether the LLM precision-judge (sidecar) path can actually run right now:
/// the user opted into sidecar mode AND a real LLM backend is reachable.
///
/// Re-evaluated live so login add/remove is reflected without a restart.
pub fn memory_llm_judge_available() -> bool {
    memory_sidecar_enabled() && crate::sidecar::Sidecar::llm_backend_available()
}

/// Whether memory should do anything at all this moment.
///
/// Memory is only worthwhile with the LLM precision judge. So memory is active
/// when EITHER:
/// - the LLM judge is available (configured + a backend is reachable), OR
/// - the user explicitly opted OUT of the sidecar (they deliberately want the
///   no-LLM hybrid path).
///
/// The one case we suppress is "sidecar mode requested but no LLM backend is
/// reachable" (e.g. logged out / lost access): rather than silently degrading
/// to the low-precision no-LLM path, memory goes dormant until a login returns.
pub fn memory_runtime_active() -> bool {
    if !memory_sidecar_enabled() {
        // Explicit opt-out: user chose the no-LLM hybrid path on purpose.
        return true;
    }
    crate::sidecar::Sidecar::llm_backend_available()
}

fn emit_memory_activity(event_tx: Option<&MemoryEventSink>) {
    let (Some(event_tx), Some(activity)) = (event_tx, activity_snapshot()) else {
        return;
    };
    (event_tx)(crate::protocol::ServerEvent::MemoryActivity { activity });
}

trait MemoryEntryEmbeddingExt {
    fn ensure_embedding(&mut self) -> bool;
}

impl MemoryEntryEmbeddingExt for MemoryEntry {
    /// Generate and set embedding if not already present.
    /// Returns true if embedding was generated, false if already exists or failed.
    fn ensure_embedding(&mut self) -> bool {
        if self.embedding.is_some() {
            return false;
        }

        match crate::embedding_backend::embed_passage_active(&self.content) {
            Ok((embedding, model_id)) if usable_vector(&embedding) => {
                // Tag with the ACTIVE backend's model id so dense search only
                // compares vectors from the same model/vector space. Untagged
                // legacy memories are treated as local MiniLM via
                // effective_embedding_model().
                self.set_embedding(Some(embedding), Some(model_id));
                true
            }
            Ok(_) => {
                crate::logging::warn("Embedding backend returned an unusable vector");
                false
            }
            Err(_) => {
                crate::logging::info("Failed to generate memory embedding");
                false
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct MemoryManager {
    project_dir: Option<PathBuf>,
    /// When true, use isolated test storage instead of real memory
    test_mode: bool,
    include_skills: bool,
}

impl MemoryManager {
    pub fn new() -> Self {
        Self {
            project_dir: None,
            test_mode: false,
            include_skills: true,
        }
    }

    pub fn with_project_dir(mut self, project_dir: impl Into<PathBuf>) -> Self {
        self.project_dir = Some(project_dir.into());
        self
    }

    pub fn with_skills(mut self, include_skills: bool) -> Self {
        self.include_skills = include_skills;
        self
    }

    /// Create a memory manager in test mode (isolated storage)
    pub fn new_test() -> Self {
        Self {
            project_dir: None,
            test_mode: true,
            include_skills: true,
        }
    }

    /// Check if running in test mode
    pub fn is_test_mode(&self) -> bool {
        self.test_mode
    }

    /// Set test mode (for debug sessions)
    pub fn set_test_mode(&mut self, test_mode: bool) {
        self.test_mode = test_mode;
    }

    /// Clear all test memories (only works in test mode)
    pub fn clear_test_storage(&self) -> Result<()> {
        if !self.test_mode {
            anyhow::bail!("clear_test_storage only allowed in test mode");
        }

        let _guard = memory_mutation_guard()?;
        let test_dir = storage::alphacode_dir()?.join("memory").join("test");
        match std::fs::symlink_metadata(&test_dir) {
            Ok(metadata) => {
                anyhow::ensure!(
                    metadata.file_type().is_dir(),
                    "Invalid test memory directory"
                );
                std::fs::remove_dir_all(&test_dir)?;
                crate::logging::info("Cleared test memory storage");
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    fn get_project_dir(&self) -> Option<PathBuf> {
        self.project_dir.clone()
    }

    fn project_memory_path(&self) -> Result<Option<PathBuf>> {
        // In test mode, use test directory
        if self.test_mode {
            let test_dir = storage::alphacode_dir()?.join("memory").join("test");
            std::fs::create_dir_all(&test_dir)?;
            return Ok(Some(test_dir.join("test_project.json")));
        }

        let project_dir = match self.get_project_dir() {
            Some(d) => d,
            None => return Ok(None),
        };

        let project_hash = {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut hasher = DefaultHasher::new();
            project_dir.hash(&mut hasher);
            format!("{:016x}", hasher.finish())
        };

        let memory_dir = storage::alphacode_dir()?.join("memory").join("projects");
        Ok(Some(memory_dir.join(format!("{}.json", project_hash))))
    }

    fn legacy_notes_path(&self) -> Result<Option<PathBuf>> {
        if self.test_mode {
            let test_dir = storage::alphacode_dir()?.join("notes").join("test");
            std::fs::create_dir_all(&test_dir)?;
            return Ok(Some(test_dir.join("test_notes.json")));
        }

        let project_dir = match self.get_project_dir() {
            Some(d) => d,
            None => return Ok(None),
        };

        let project_hash = {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut hasher = DefaultHasher::new();
            project_dir.hash(&mut hasher);
            format!("{:016x}", hasher.finish())
        };

        Ok(Some(
            storage::alphacode_dir()?
                .join("notes")
                .join(format!("{}.json", project_hash)),
        ))
    }

    fn normalize_graph_search_text(graph: &mut MemoryGraph) -> bool {
        let mut changed = false;
        for memory in graph.memories.values_mut() {
            let expected = normalize_memory_search_text(&memory.content, &memory.tags);
            if memory.search_text != expected {
                memory.search_text = expected;
                changed = true;
            }
        }
        changed
    }

    fn import_legacy_notes_into_graph(&self, graph: &mut MemoryGraph) -> Result<bool> {
        let Some(path) = self.legacy_notes_path()? else {
            return Ok(false);
        };
        if !regular_memory_file(&path)? {
            return Ok(false);
        }

        let legacy: LegacyNotesFile = storage::read_json(&path)?;
        if legacy.entries.is_empty() {
            return Ok(false);
        }

        let mut changed = false;
        for note in legacy.entries {
            if graph.memories.contains_key(&note.id) {
                continue;
            }

            let mut entry = MemoryEntry::new(
                MemoryCategory::Custom(LEGACY_NOTE_CATEGORY.to_string()),
                note.content,
            );
            entry.id = note.id;
            entry.created_at = note.created_at;
            entry.updated_at = note.created_at;
            entry.source = Some("legacy_remember_migration".to_string());
            if let Some(tag) = note.tag {
                entry.tags.push(tag);
            }
            entry.search_text = normalize_memory_search_text(&entry.content, &entry.tags);
            if self.should_generate_embedding_for_entry(&entry) {
                entry.ensure_embedding();
            }
            graph.add_memory(entry);
            changed = true;
        }

        Ok(changed)
    }

    fn global_memory_path(&self) -> Result<PathBuf> {
        if self.test_mode {
            let test_dir = storage::alphacode_dir()?.join("memory").join("test");
            std::fs::create_dir_all(&test_dir)?;
            Ok(test_dir.join("test_global.json"))
        } else {
            Ok(storage::alphacode_dir()?.join("memory").join("global.json"))
        }
    }

    pub fn load_project(&self) -> Result<MemoryStore> {
        match self.project_memory_path()? {
            Some(path) if regular_memory_file(&path)? => storage::read_json(&path),
            _ => Ok(MemoryStore::new()),
        }
    }

    pub fn load_global(&self) -> Result<MemoryStore> {
        let path = self.global_memory_path()?;
        if regular_memory_file(&path)? {
            storage::read_json(&path)
        } else {
            Ok(MemoryStore::new())
        }
    }

    pub fn save_project(&self, store: &MemoryStore) -> Result<()> {
        self.require_project()?;
        if let Some(path) = self.project_memory_path()? {
            regular_memory_file(&path)?;
            storage::write_json(&path, store)?;
        }
        Ok(())
    }

    pub fn save_global(&self, store: &MemoryStore) -> Result<()> {
        let path = self.global_memory_path()?;
        regular_memory_file(&path)?;
        storage::write_json(&path, store)
    }

    /// Do not merge distinct claims merely because their embeddings are close.
    /// A negation, changed identifier, or different provenance can change meaning.
    fn exact_duplicate(graph: &MemoryGraph, entry: &MemoryEntry) -> Option<String> {
        if !entry.active {
            return None;
        }
        graph
            .active_memories()
            .filter(|existing| {
                existing.content == entry.content
                    && existing.tags == entry.tags
                    && existing.source == entry.source
                    && std::mem::discriminant(&existing.trust)
                        == std::mem::discriminant(&entry.trust)
                    && match (&existing.category, &entry.category) {
                        (MemoryCategory::Custom(a), MemoryCategory::Custom(b)) => a == b,
                        (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
                    }
            })
            .map(|existing| existing.id.clone())
            .min()
    }

    fn require_project(&self) -> Result<()> {
        anyhow::ensure!(
            self.test_mode || self.project_dir.is_some(),
            "Project memory requires a working directory; select a project or explicitly use global memory"
        );
        Ok(())
    }

    pub fn remember_project(&self, entry: MemoryEntry) -> Result<String> {
        let mut entry = entry;
        self.require_project()?;
        if self.should_generate_embedding_for_entry(&entry) {
            entry.ensure_embedding();
        }
        let _guard = memory_mutation_guard()?;
        let mut graph = self.load_project_graph()?;
        if let Some(id) = Self::exact_duplicate(&graph, &entry) {
            return Ok(id);
        }
        let id = graph.add_memory(entry);
        self.save_project_graph(&graph)?;
        Ok(id)
    }

    pub fn remember_global(&self, entry: MemoryEntry) -> Result<String> {
        let mut entry = entry;
        if self.should_generate_embedding_for_entry(&entry) {
            entry.ensure_embedding();
        }
        let _guard = memory_mutation_guard()?;
        let mut graph = self.load_global_graph()?;
        if let Some(id) = Self::exact_duplicate(&graph, &entry) {
            return Ok(id);
        }
        let id = graph.add_memory(entry);
        self.save_global_graph(&graph)?;
        Ok(id)
    }

    /// Insert or update a memory with a stable ID in the project graph.
    /// Preserves existing inbound/outbound graph relationships while refreshing
    /// content and tags.
    pub fn upsert_project_memory(&self, entry: MemoryEntry) -> Result<String> {
        self.require_project()?;
        let _guard = memory_mutation_guard()?;
        let mut graph = self.load_project_graph()?;
        let id = self.upsert_memory_in_graph(&mut graph, entry);
        self.save_project_graph(&graph)?;
        Ok(id)
    }

    /// Insert or update a memory with a stable ID in the global graph.
    /// Preserves existing inbound/outbound graph relationships while refreshing
    /// content and tags.
    pub fn upsert_global_memory(&self, entry: MemoryEntry) -> Result<String> {
        let _guard = memory_mutation_guard()?;
        let mut graph = self.load_global_graph()?;
        let id = self.upsert_memory_in_graph(&mut graph, entry);
        self.save_global_graph(&graph)?;
        Ok(id)
    }

    fn upsert_memory_in_graph(
        &self,
        graph: &mut crate::memory_graph::MemoryGraph,
        mut entry: MemoryEntry,
    ) -> String {
        let id = entry.id.clone();
        let should_generate_embedding = self.should_generate_embedding_for_entry(&entry);
        let Some(existing_snapshot) = graph.get_memory(&id).cloned() else {
            if should_generate_embedding {
                entry.ensure_embedding();
            }
            return graph.add_memory(entry);
        };
        let content_changed = existing_snapshot.content != entry.content;
        let needs_embedding = existing_snapshot.embedding.is_none()
            || existing_snapshot.effective_embedding_model()
                != crate::embedding_backend::active_model_id();
        if should_generate_embedding && (content_changed || needs_embedding) {
            entry.ensure_embedding();
        }
        let embedding_model = entry.effective_embedding_model().to_string();

        let old_tags: std::collections::HashSet<String> =
            existing_snapshot.tags.iter().cloned().collect();
        let new_tags: std::collections::HashSet<String> = entry.tags.iter().cloned().collect();

        for tag in old_tags.difference(&new_tags) {
            graph.untag_memory(&id, tag);
        }
        for tag in new_tags.difference(&old_tags) {
            graph.tag_memory(&id, tag);
        }

        if let Some(existing) = graph.get_memory_mut(&id) {
            existing.category = entry.category;
            existing.content = entry.content;
            existing.tags = entry.tags;
            existing.updated_at = entry.updated_at;
            existing.source = entry.source;
            existing.trust = entry.trust;
            existing.active = entry.active;
            existing.superseded_by = entry.superseded_by;
            existing.confidence = entry.confidence;
            existing.search_text = normalize_memory_search_text(&existing.content, &existing.tags);
            if content_changed || (needs_embedding && entry.embedding.is_some()) {
                let model = entry.embedding.as_ref().map(|_| embedding_model);
                existing.set_embedding(entry.embedding, model);
            }
        }

        id
    }

    fn should_generate_embedding_for_entry(&self, entry: &MemoryEntry) -> bool {
        if self.test_mode {
            return false;
        }

        #[cfg(test)]
        if std::env::var_os("ALPHACODE_TEST_ALLOW_MEMORY_EMBEDDINGS").is_none() {
            return false;
        }

        !matches!(&entry.category, MemoryCategory::Custom(category) if category == "goal")
    }

    fn touch_entries(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }

        let _guard = memory_mutation_guard()?;
        let id_set: std::collections::HashSet<&str> = ids.iter().map(|id| id.as_str()).collect();

        let mut project = self.load_project_graph()?;
        let mut project_changed = false;
        for entry in project.memories.values_mut() {
            if entry.active && id_set.contains(entry.id.as_str()) {
                entry.touch();
                project_changed = true;
            }
        }
        if project_changed {
            self.save_project_graph(&project)?;
        }

        let mut global = self.load_global_graph()?;
        let mut global_changed = false;
        for entry in global.memories.values_mut() {
            if entry.active && id_set.contains(entry.id.as_str()) {
                entry.touch();
                global_changed = true;
            }
        }
        if global_changed {
            self.save_global_graph(&global)?;
        }

        Ok(())
    }

    pub fn forget(&self, id: &str) -> Result<bool> {
        let _guard = memory_mutation_guard()?;
        // Delete the active legacy source as well; otherwise migration can
        // recreate the forgotten entry after a cache miss or restart.
        let mut project_graph = self.load_project_graph()?;
        if project_graph.remove_memory(id).is_some() {
            if let Some(path) = self.legacy_notes_path()?
                && regular_memory_file(&path)?
            {
                let mut notes: LegacyNotesFile = storage::read_json(&path)?;
                let before = notes.entries.len();
                notes.entries.retain(|note| note.id != id);
                if notes.entries.len() != before {
                    storage::write_json(&path, &notes)?;
                }
            }
            self.save_project_graph(&project_graph)?;
            return Ok(true);
        }

        let mut global_graph = self.load_global_graph()?;
        if global_graph.remove_memory(id).is_some() {
            self.save_global_graph(&global_graph)?;
            return Ok(true);
        }

        Ok(false)
    }

    // === Sidecar Integration ===

    /// Extract memories from a session transcript using the Haiku sidecar
    pub async fn extract_from_transcript(
        &self,
        transcript: &str,
        session_id: &str,
    ) -> Result<Vec<String>> {
        if !memory_llm_judge_available() {
            crate::logging::info("Memory transcript extraction skipped: LLM judge unavailable");
            return Ok(Vec::new());
        }

        if transcript.trim().is_empty() {
            return Ok(Vec::new());
        }
        self.require_project()?;
        let sidecar = Sidecar::new();
        let extracted = sidecar.extract_memories(transcript).await?;

        let mut ids = Vec::new();
        for memory in extracted {
            let category: MemoryCategory = memory.category.parse().unwrap_or(MemoryCategory::Fact);
            let trust = match memory.trust.as_str() {
                "high" => TrustLevel::High,
                "medium" => TrustLevel::Medium,
                _ => TrustLevel::Low,
            };

            let entry = MemoryEntry::new(category, memory.content)
                .with_source(session_id)
                .with_trust(trust);

            // Store in project scope by default
            let id = self.remember_project(entry)?;
            ids.push(id);
        }

        Ok(ids)
    }

    // ==================== Graph-Based Operations ====================

    /// Read-only graph-health counters for the project graph.
    ///
    /// Computed from the cached [`MemoryGraph`] without cloning it when the
    /// file is unchanged on disk; the full-load path is the fallback. This is
    /// the cheap health-counting path introduced for audit M22 — the ambient
    /// gatherer used to deep-clone both graphs per cycle just to count
    /// entries.
    pub fn project_graph_stats(&self) -> Result<GraphHealthStats> {
        if !self.test_mode
            && let Some(path) = self.project_memory_path()?
            && regular_memory_file(&path)?
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(graph_health_stats(&shared));
        }
        Ok(graph_health_stats(&self.load_project_graph()?))
    }

    /// Read-only graph-health counters for the global graph. See
    /// [`MemoryManager::project_graph_stats`].
    pub fn global_graph_stats(&self) -> Result<GraphHealthStats> {
        if !self.test_mode {
            let path = self.global_memory_path()?;
            if regular_memory_file(&path)?
                && let Some(shared) = cached_graph_arc(&path)
            {
                return Ok(graph_health_stats(&shared));
            }
        }
        Ok(graph_health_stats(&self.load_global_graph()?))
    }

    /// Load project memories as a MemoryGraph with automatic migration
    pub fn load_project_graph(&self) -> Result<MemoryGraph> {
        let Some(path) = self.project_memory_path()? else {
            return Ok(MemoryGraph::new());
        };

        let exists = regular_memory_file(&path)?;
        if exists
            && !self.test_mode
            && let Some(mut graph) = cached_graph(&path)
        {
            if Self::normalize_graph_search_text(&mut graph) {
                cache_graph(path.clone(), &graph);
            }
            return Ok(graph);
        }

        if exists {
            // Try loading as MemoryGraph first
            if let Ok(mut graph) = storage::read_json::<MemoryGraph>(&path) {
                anyhow::ensure!(
                    graph.graph_version == GRAPH_VERSION,
                    "Unsupported memory graph version; migration required"
                );
                let normalized = Self::normalize_graph_search_text(&mut graph);
                if self.import_legacy_notes_into_graph(&mut graph)? {
                    self.save_project_graph(&graph)?;
                } else if normalized {
                    storage::write_json(&path, &graph)?;
                }
                if !self.test_mode {
                    cache_graph(path, &graph);
                }
                return Ok(graph);
            }

            // Fall back to legacy MemoryStore and migrate
            let store: MemoryStore = storage::read_json(&path)?;
            let mut graph = MemoryGraph::from_legacy_store(store);
            let _ = self.import_legacy_notes_into_graph(&mut graph)?;

            // Save migrated format (create backup first)
            let backup_path = path.with_extension("json.bak");
            if !regular_memory_file(&backup_path)? {
                std::fs::copy(&path, &backup_path)?;
            }
            storage::write_json(&path, &graph)?;

            crate::logging::info(&format!(
                "Migrated memory store to graph format: {}",
                path.display()
            ));
            if !self.test_mode {
                cache_graph(path, &graph);
            }
            Ok(graph)
        } else {
            let mut graph = MemoryGraph::new();
            if self.import_legacy_notes_into_graph(&mut graph)? {
                self.save_project_graph(&graph)?;
            }
            Ok(graph)
        }
    }

    /// Load the project graph without copying its full contents on cache hits.
    /// Retrieval paths clone only the candidate entries they return.
    pub(super) fn load_project_graph_shared(&self) -> Result<Arc<MemoryGraph>> {
        let Some(path) = self.project_memory_path()? else {
            return Ok(Arc::new(MemoryGraph::new()));
        };
        if !self.test_mode
            && let Some(mut graph) = cached_graph_arc(&path)
        {
            if Self::normalize_graph_search_text(Arc::make_mut(&mut graph)) {
                cache_graph(path, &graph);
            }
            return Ok(graph);
        }

        let graph = self.load_project_graph()?;
        if !self.test_mode
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(shared);
        }
        Ok(Arc::new(graph))
    }

    /// Load global memories as a MemoryGraph with automatic migration
    pub fn load_global_graph(&self) -> Result<MemoryGraph> {
        let path = self.global_memory_path()?;
        let exists = regular_memory_file(&path)?;
        if exists
            && !self.test_mode
            && let Some(mut graph) = cached_graph(&path)
        {
            if Self::normalize_graph_search_text(&mut graph) {
                cache_graph(path.clone(), &graph);
            }
            return Ok(graph);
        }

        if exists {
            // Try loading as MemoryGraph first
            if let Ok(mut graph) = storage::read_json::<MemoryGraph>(&path) {
                anyhow::ensure!(
                    graph.graph_version == GRAPH_VERSION,
                    "Unsupported memory graph version; migration required"
                );
                if Self::normalize_graph_search_text(&mut graph) {
                    storage::write_json(&path, &graph)?;
                }
                if !self.test_mode {
                    cache_graph(path, &graph);
                }
                return Ok(graph);
            }

            // Fall back to legacy MemoryStore and migrate
            let store: MemoryStore = storage::read_json(&path)?;
            let graph = MemoryGraph::from_legacy_store(store);

            // Save migrated format (create backup first)
            let backup_path = path.with_extension("json.bak");
            if !regular_memory_file(&backup_path)? {
                std::fs::copy(&path, &backup_path)?;
            }
            storage::write_json(&path, &graph)?;

            crate::logging::info(&format!(
                "Migrated global memory store to graph format: {}",
                path.display()
            ));
            if !self.test_mode {
                cache_graph(path, &graph);
            }
            Ok(graph)
        } else {
            Ok(MemoryGraph::new())
        }
    }

    /// Load the global graph without copying its full contents on cache hits.
    pub(super) fn load_global_graph_shared(&self) -> Result<Arc<MemoryGraph>> {
        let path = self.global_memory_path()?;
        if !self.test_mode
            && let Some(mut graph) = cached_graph_arc(&path)
        {
            if Self::normalize_graph_search_text(Arc::make_mut(&mut graph)) {
                cache_graph(path, &graph);
            }
            return Ok(graph);
        }

        let graph = self.load_global_graph()?;
        if !self.test_mode
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(shared);
        }
        Ok(Arc::new(graph))
    }

    /// Read-only shared snapshot of the project graph for stats/topology
    /// display (the info widget).
    ///
    /// Unlike [`Self::load_project_graph`] this never deep-clones the graph
    /// on a cache hit and never renormalizes search text: the snapshot
    /// cache is already stamp-validated against the file on disk, and
    /// display counters/topology do not read `search_text`. Do not use the
    /// returned graph for search/retrieval, where normalized text matters;
    /// those paths keep using the normalizing loaders. A cache miss falls
    /// back to the full load (migration, legacy-note import, normalize,
    /// cache fill), so first display after a change is identical.
    pub(crate) fn project_graph_snapshot(&self) -> Result<Arc<MemoryGraph>> {
        let Some(path) = self.project_memory_path()? else {
            return Ok(Arc::new(MemoryGraph::new()));
        };
        if !self.test_mode
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(shared);
        }
        let graph = self.load_project_graph()?;
        if !self.test_mode
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(shared);
        }
        Ok(Arc::new(graph))
    }

    /// Read-only shared snapshot of the global graph. See
    /// [`Self::project_graph_snapshot`].
    pub(crate) fn global_graph_snapshot(&self) -> Result<Arc<MemoryGraph>> {
        let path = self.global_memory_path()?;
        if !self.test_mode
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(shared);
        }
        let graph = self.load_global_graph()?;
        if !self.test_mode
            && let Some(shared) = cached_graph_arc(&path)
        {
            return Ok(shared);
        }
        Ok(Arc::new(graph))
    }

    /// Save project memories as a MemoryGraph
    pub fn save_project_graph(&self, graph: &MemoryGraph) -> Result<()> {
        self.require_project()?;
        if let Some(path) = self.project_memory_path()? {
            regular_memory_file(&path)?;
            storage::write_json(&path, graph)?;
            if !self.test_mode {
                cache_graph(path, graph);
            }
        }
        Ok(())
    }

    /// Save global memories as a MemoryGraph
    pub fn save_global_graph(&self, graph: &MemoryGraph) -> Result<()> {
        let path = self.global_memory_path()?;
        regular_memory_file(&path)?;
        storage::write_json(&path, graph)?;
        if !self.test_mode {
            cache_graph(path, graph);
        }
        Ok(())
    }

    /// Add a tag to a memory
    pub fn tag_memory(&self, memory_id: &str, tag: &str) -> Result<()> {
        let _guard = memory_mutation_guard()?;
        // Try project first
        let mut graph = self.load_project_graph()?;
        if graph.memories.contains_key(memory_id) {
            graph.tag_memory(memory_id, tag);
            return self.save_project_graph(&graph);
        }

        // Try global
        let mut graph = self.load_global_graph()?;
        if graph.memories.contains_key(memory_id) {
            graph.tag_memory(memory_id, tag);
            return self.save_global_graph(&graph);
        }

        Err(anyhow::anyhow!("Memory not found: {}", memory_id))
    }

    /// Link two memories with a RelatesTo edge
    pub fn link_memories(&self, from_id: &str, to_id: &str, weight: f32) -> Result<()> {
        let _guard = memory_mutation_guard()?;
        // Try project first
        let mut graph = self.load_project_graph()?;
        if graph.memories.contains_key(from_id) && graph.memories.contains_key(to_id) {
            graph.link_memories(from_id, to_id, weight);
            return self.save_project_graph(&graph);
        }

        // Try global
        let mut graph = self.load_global_graph()?;
        if graph.memories.contains_key(from_id) && graph.memories.contains_key(to_id) {
            graph.link_memories(from_id, to_id, weight);
            return self.save_global_graph(&graph);
        }

        // Cross-store links not supported for now
        Err(anyhow::anyhow!(
            "Both memories must be in the same store (project or global)"
        ))
    }

    /// Get memories related to a given memory via graph traversal
    pub fn get_related(&self, memory_id: &str, depth: usize) -> Result<Vec<MemoryEntry>> {
        // Find which store contains the memory
        let graph = {
            let project_graph = self.load_project_graph_shared()?;
            if project_graph.memories.contains_key(memory_id) {
                project_graph
            } else {
                let global_graph = self.load_global_graph_shared()?;
                if global_graph.memories.contains_key(memory_id) {
                    global_graph
                } else {
                    return Err(anyhow::anyhow!("Memory not found: {}", memory_id));
                }
            }
        };

        // Use cascade retrieval to find related memories
        let results = graph.cascade_retrieve_readonly(&[memory_id.to_string()], &[1.0], depth, 20);

        // Collect memory entries (excluding the seed)
        let entries: Vec<MemoryEntry> = results
            .into_iter()
            .filter(|(id, _)| id != memory_id)
            .filter_map(|(id, _)| graph.get_memory(&id).filter(|entry| entry.active).cloned())
            .collect();

        Ok(entries)
    }

    /// Get graph statistics for display
    pub fn graph_stats(&self) -> Result<(usize, usize, usize, usize)> {
        let project = self.load_project_graph()?;
        let global = self.load_global_graph()?;

        let memories = project.memories.len() + global.memories.len();
        let tags = project.tags.len() + global.tags.len();
        let edges = project.edge_count() + global.edge_count();
        let clusters = project.clusters.len() + global.clusters.len();

        Ok((memories, tags, edges, clusters))
    }
}

/// Embedding similarity threshold (0.0 - 1.0)
/// Lower = more candidates, higher = fewer but more relevant
pub const EMBEDDING_SIMILARITY_THRESHOLD: f32 = 0.5;

/// Maximum embedding hits to verify with sidecar
pub const EMBEDDING_MAX_HITS: usize = 10;

/// Minimum per-retriever candidate pool size for hybrid fusion.
const HYBRID_POOL_MIN: usize = 50;

/// Rank memories by BM25 over their normalized search text.
///
/// Returns `(entry_index, score)` pairs sorted by score desc, truncated to
/// `limit`. Memories with zero query-term overlap are dropped.
fn bm25_rank(entries: &[MemoryEntry], query_text: &str, limit: usize) -> Vec<(usize, f32)> {
    const K1: f32 = 1.2;
    const B: f32 = 0.75;

    let normalized_query = normalize_search_text(query_text);
    let q_set: std::collections::HashSet<&str> = normalized_query.split_whitespace().collect();
    if limit == 0 || q_set.is_empty() {
        return Vec::new();
    }

    // Build query-term postings once. Documents with no query-term overlap do
    // not need token counting, scoring, or a temporary frequency table.
    let search_texts: Vec<_> = entries.iter().map(MemoryEntry::searchable_text).collect();
    if search_texts.is_empty() {
        return Vec::new();
    }
    let n = search_texts.len() as f32;
    let mut total_doc_len = 0usize;
    let mut postings: std::collections::HashMap<&str, Vec<(usize, usize)>> =
        std::collections::HashMap::new();
    let mut term_frequency: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    let mut document_lengths = Vec::with_capacity(search_texts.len());
    for (idx, text) in search_texts.iter().enumerate() {
        term_frequency.clear();
        let mut document_length = 0;
        for term in text.split_whitespace() {
            total_doc_len += 1;
            document_length += 1;
            if q_set.contains(term) {
                *term_frequency.entry(term).or_insert(0) += 1;
            }
        }
        document_lengths.push(document_length);
        for (term, frequency) in &term_frequency {
            postings.entry(term).or_default().push((idx, *frequency));
        }
    }
    let avgdl = total_doc_len as f32 / n;
    let mut scored: Vec<(usize, f32)> = Vec::new();
    let mut scores: std::collections::HashMap<usize, f32> = std::collections::HashMap::new();
    for (_term, docs) in postings {
        let n_q = docs.len() as f32;
        let idf = (((n - n_q + 0.5) / (n_q + 0.5)) + 1.0).ln();
        for (idx, frequency) in docs {
            let dl = document_lengths[idx] as f32;
            let f = frequency as f32;
            let denom = f + K1 * (1.0 - B + B * dl / avgdl);
            *scores.entry(idx).or_insert(0.0) += idf * (f * (K1 + 1.0)) / denom;
        }
    }
    scored.extend(scores.into_iter().filter(|(_, score)| *score > 0.0));
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit, |a, b| {
            b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
        });
        scored.truncate(limit);
    }
    scored.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    scored
}

impl Default for MemoryManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "memory/memory_regression_tests.rs"]
mod memory_regression_tests;

#[path = "memory/retrieval.rs"]
mod retrieval;
