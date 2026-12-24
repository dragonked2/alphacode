use crate::alphacode_tui::id::{extract_session_name, session_icon};
use crate::alphacode_tui::message::Role;
use crate::alphacode_tui::registry::{self, ServerInfo};
use crate::alphacode_tui::session::{
    self, CrashedSessionsInfo, Session, SessionStatus, StoredDisplayRole,
};
use crate::alphacode_tui::storage;
use anyhow::Result;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{
    DEFAULT_SESSION_SCAN_LIMIT, MAX_SESSION_SCAN_LIMIT, MIN_SESSION_SCAN_LIMIT, PreviewMessage,
    SEARCH_CONTENT_BUDGET_BYTES, ServerGroup, SessionInfo,
};

use super::{ResumeTarget, SessionSource};

fn session_scan_limit() -> usize {
    std::env::var("ALPHACODE_SESSION_PICKER_MAX_SESSIONS")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .map(|n| n.clamp(MIN_SESSION_SCAN_LIMIT, MAX_SESSION_SCAN_LIMIT))
        .unwrap_or(DEFAULT_SESSION_SCAN_LIMIT)
}

fn session_candidate_window(scan_limit: usize) -> usize {
    scan_limit
        .saturating_mul(20)
        .clamp(scan_limit.max(1), 20_000)
}

/// Whether the picker lists transcripts discovered from other agent CLIs.
///
/// On by default (they can be resumed or imported), but it clutters the picker
/// for users who only ever want alphacode's own sessions, so `[display]
/// external_sessions = false` (or `ALPHACODE_EXTERNAL_SESSIONS=0`) opts out
/// (issue #674). Checked before spawning the scan threads so opting out also
/// skips the filesystem work.
fn include_external_sessions() -> bool {
    crate::config::config().display.external_sessions
}

fn include_old_saved_sessions_on_initial_load() -> bool {
    std::env::var("ALPHACODE_SESSION_PICKER_INCLUDE_OLD_SAVED")
        .ok()
        .is_some_and(|raw| matches!(raw.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

const SESSION_LIST_CACHE_TTL: Duration = Duration::from_secs(5);
const SESSION_LIST_DISK_CACHE_VERSION: u32 = 1;
const SESSION_LIST_DISK_CACHE_MAX_AGE_SECONDS: i64 = 7 * 24 * 60 * 60;
const SAVED_METADATA_TAIL_SCAN_BYTES: u64 = 64 * 1024;
const INITIAL_TRANSCRIPT_SEARCH_BUDGET_BYTES: usize = 64 * 1024;
const MESSAGE_SEARCH_EXCERPT_BYTES: usize = 8 * 1024;

/// Upper bound on worker threads used to parse/stat session files in parallel.
/// The session picker load is dominated by per-file IO + JSON parsing across
/// hundreds of snapshots; fanning that work out across cores turns the cold
/// `/resume` load from a serial slog into a roughly core-count-bounded scan.
const SESSION_LOAD_MAX_THREADS: usize = 8;

/// Number of worker threads to use for a parallel pass over `item_count` items.
/// Returns 1 for tiny batches so we never pay thread-spawn overhead when there
/// is barely any work to do.
fn session_load_thread_count(item_count: usize) -> usize {
    if item_count <= 1 {
        return 1;
    }
    static AVAILABLE_WORKERS: OnceLock<usize> = OnceLock::new();
    let cores = *AVAILABLE_WORKERS.get_or_init(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    });
    cores.clamp(1, SESSION_LOAD_MAX_THREADS).min(item_count)
}

/// Map `f` over `items` across a bounded scoped thread pool, preserving input
/// order in the returned vector. Falls back to a plain serial map when only one
/// worker is warranted. `f` must be `Sync` because every worker shares it.
fn parallel_map<T, R, F>(items: Vec<T>, f: F) -> Vec<R>
where
    T: Send,
    R: Send,
    F: Fn(T) -> R + Sync,
{
    let thread_count = session_load_thread_count(items.len());
    if thread_count <= 1 {
        return items.into_iter().map(f).collect();
    }

    // Partition the work into `thread_count` owned chunks so each worker can
    // take its inputs by value (no clone, no shared mutation). We remember the
    // starting offset of each chunk to stitch results back into input order.
    let total_items = items.len();
    let chunk_size = total_items.div_ceil(thread_count);
    let mut chunks: Vec<(usize, Vec<T>)> = Vec::with_capacity(thread_count);
    let mut items = items.into_iter();
    for start in (0..total_items).step_by(chunk_size) {
        let chunk = items.by_ref().take(chunk_size).collect();
        chunks.push((start, chunk));
    }

    let f = &f;
    let mut results: Vec<(usize, Vec<R>)> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(chunks.len());
        for (start, chunk) in chunks {
            handles
                .push(scope.spawn(move || (start, chunk.into_iter().map(f).collect::<Vec<R>>())));
        }
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });

    results.sort_by_key(|(start, _)| *start);
    let total: usize = results.iter().map(|(_, chunk)| chunk.len()).sum();
    let mut out = Vec::with_capacity(total);
    for (_, chunk) in results {
        out.extend(chunk);
    }
    out
}

/// Borrowing counterpart to [`parallel_map`]. Session-list candidate windows
/// already own their stems, so cloning each stem into a temporary work vector
/// only to move it into workers adds allocations without helping ownership.
fn parallel_map_ref<T, R, F>(items: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    let thread_count = session_load_thread_count(items.len());
    if thread_count <= 1 {
        return items.iter().map(f).collect();
    }

    let chunk_size = items.len().div_ceil(thread_count);
    let f = &f;
    let mut results: Vec<(usize, Vec<R>)> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(thread_count);
        for (chunk_index, chunk) in items.chunks(chunk_size).enumerate() {
            let start = chunk_index * chunk_size;
            handles.push(scope.spawn(move || (start, chunk.iter().map(f).collect::<Vec<R>>())));
        }
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });

    results.sort_by_key(|(start, _)| *start);
    let total: usize = results.iter().map(|(_, chunk)| chunk.len()).sum();
    let mut out = Vec::with_capacity(total);
    for (_, chunk) in results {
        out.extend(chunk);
    }
    out
}

#[derive(Clone)]
struct SessionListCacheEntry {
    loaded_at: Instant,
    sessions_dir: PathBuf,
    scan_limit: usize,
    /// Include saved sessions outside the recent window when requested.
    include_old_saved_sessions: bool,
    sessions: std::sync::Arc<Vec<SessionInfo>>,
}

#[derive(Serialize, Deserialize)]
struct GroupedSessionListDiskCache<G = Vec<ServerGroup>, O = Vec<SessionInfo>> {
    version: u32,
    generated_at: chrono::DateTime<chrono::Utc>,
    sessions_dir: PathBuf,
    scan_limit: usize,
    include_old_saved_sessions: bool,
    /// Part of the cache key for the same reason as
    /// `SessionListCache::slots`. Defaulted so an older cache
    /// file stays readable (it was written with externals on).
    #[serde(default = "crate::alphacode_tui::tui::session_picker::loading::default_true")]
    external_sessions: bool,
    server_groups: G,
    orphan_sessions: O,
}

pub(crate) fn default_true() -> bool {
    true
}

#[derive(Default)]
struct SessionListCache {
    // Native-only desktop refreshes should not displace the terminal's combined list.
    slots: [Option<SessionListCacheEntry>; 2],
    generation: u64,
}

fn session_list_cache() -> &'static Mutex<SessionListCache> {
    static CACHE: OnceLock<Mutex<SessionListCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SessionListCache::default()))
}

pub fn invalidate_session_list_cache() {
    let mut cache = session_list_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.generation = cache.generation.wrapping_add(1);
    let old = std::mem::take(&mut cache.slots);
    drop(cache);
    drop(old);
}

fn session_list_disk_cache_path() -> Result<PathBuf> {
    Ok(storage::alphacode_dir()?.join("cache/session-picker-list-v1.json"))
}

fn session_list_disk_cache_is_usable(
    cache: &GroupedSessionListDiskCache,
    sessions_dir: &Path,
    scan_limit: usize,
    want_external: bool,
) -> bool {
    cache.version == SESSION_LIST_DISK_CACHE_VERSION
        && cache.sessions_dir == sessions_dir
        && cache.scan_limit == scan_limit
        && cache.include_old_saved_sessions == include_old_saved_sessions_on_initial_load()
        && cache.external_sessions == want_external
        && (0..=SESSION_LIST_DISK_CACHE_MAX_AGE_SECONDS).contains(
            &chrono::Utc::now()
                .signed_duration_since(cache.generated_at)
                .num_seconds(),
        )
}

/// In-process memo of the parsed grouped disk cache.
///
/// Opening the picker reads this cache synchronously on the UI thread so the
/// list can render before the async refresh lands. The file carries every
/// row's search index (up to the per-session transcript-search budget), so at
/// the default scan limit it is several MB of JSON; re-reading and re-parsing
/// it on every `/sessions` open in the same process was pure repeat work.
/// The memo is keyed by the file's (mtime, len) stamp plus every field
/// `session_list_disk_cache_is_usable` checks, so an external rewrite or a
/// settings change still falls through to a fresh read.
struct GroupedDiskCacheMemo {
    path: PathBuf,
    stamp: (u128, u64),
    sessions_dir: PathBuf,
    scan_limit: usize,
    include_old_saved_sessions: bool,
    external_sessions: bool,
    generated_at: chrono::DateTime<chrono::Utc>,
    data: std::sync::Arc<(Vec<ServerGroup>, Vec<SessionInfo>)>,
    /// Fingerprint of the last payload this process wrote (or confirmed
    /// unchanged), and when. Lets the refresh path skip re-serializing and
    /// rewriting a multi-MB cache file whose contents did not change.
    last_written_fingerprint: Option<u64>,
    last_written_at: Option<Instant>,
}

fn grouped_disk_cache_memo() -> &'static Mutex<Option<GroupedDiskCacheMemo>> {
    static MEMO: OnceLock<Mutex<Option<GroupedDiskCacheMemo>>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(None))
}

fn grouped_disk_cache_stamp(path: &Path) -> Option<(u128, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Some((mtime_nanos, meta.len()))
}

/// Cheap content fingerprint for the skip-unchanged-write check. Hashes every
/// displayed/grouping field; the two unbounded strings (`search_index`,
/// `first_user_prompt`) contribute only their lengths, since hashing their
/// bytes would cost as much as the serialization being avoided. A collision
/// or a same-length edit to those two fields leaves the on-disk snapshot one
/// refresh stale, which the async refresh on open already tolerates.
fn grouped_disk_cache_fingerprint(
    sessions_dir: &Path,
    scan_limit: usize,
    include_old_saved_sessions: bool,
    external_sessions: bool,
    server_groups: &[ServerGroup],
    orphan_sessions: &[SessionInfo],
) -> u64 {
    use std::hash::{Hash, Hasher};
    fn hash_session<H: Hasher>(session: &SessionInfo, state: &mut H) {
        session.id.hash(state);
        session.parent_id.hash(state);
        session.short_name.hash(state);
        session.title.hash(state);
        session.message_count.hash(state);
        session.user_message_count.hash(state);
        session.assistant_message_count.hash(state);
        session.created_at.timestamp_nanos_opt().hash(state);
        session.last_message_time.timestamp_nanos_opt().hash(state);
        session
            .last_active_at
            .and_then(|time| time.timestamp_nanos_opt())
            .hash(state);
        session.working_dir.hash(state);
        session.model.hash(state);
        session.provider_key.hash(state);
        session.is_canary.hash(state);
        session.is_debug.hash(state);
        session.saved.hash(state);
        session.save_label.hash(state);
        std::mem::discriminant(&session.status).hash(state);
        match &session.status {
            SessionStatus::Crashed { message } => message.hash(state),
            SessionStatus::Error { message } => message.hash(state),
            _ => {}
        }
        session.needs_catchup.hash(state);
        session.estimated_tokens.hash(state);
        session
            .first_user_prompt
            .as_ref()
            .map(|prompt| prompt.len())
            .hash(state);
        session.messages_preview.len().hash(state);
        session.search_index.len().hash(state);
        session.server_name.hash(state);
        session.server_icon.hash(state);
        session.icon.hash(state);
        std::mem::discriminant(&session.source).hash(state);
        session.external_path.hash(state);
    }

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    sessions_dir.hash(&mut hasher);
    scan_limit.hash(&mut hasher);
    include_old_saved_sessions.hash(&mut hasher);
    external_sessions.hash(&mut hasher);
    for group in server_groups {
        group.name.hash(&mut hasher);
        group.icon.hash(&mut hasher);
        group.version.hash(&mut hasher);
        group.git_hash.hash(&mut hasher);
        group.is_running.hash(&mut hasher);
        for session in &group.sessions {
            hash_session(session, &mut hasher);
        }
    }
    for session in orphan_sessions {
        hash_session(session, &mut hasher);
    }
    hasher.finish()
}

/// Rewrite the disk cache at most this often when nothing changed, so its
/// `generated_at` never ages past the usability window in a long-lived
/// process that keeps refreshing an unchanged list.
const SESSION_LIST_DISK_CACHE_REWRITE_INTERVAL: Duration = Duration::from_secs(60 * 60);

fn write_grouped_session_list_disk_cache(
    sessions_dir: &Path,
    scan_limit: usize,
    server_groups: &[ServerGroup],
    orphan_sessions: &[SessionInfo],
) {
    let Ok(path) = session_list_disk_cache_path() else {
        return;
    };
    let include_old_saved_sessions = include_old_saved_sessions_on_initial_load();
    let external_sessions = include_external_sessions();
    let fingerprint = grouped_disk_cache_fingerprint(
        sessions_dir,
        scan_limit,
        include_old_saved_sessions,
        external_sessions,
        server_groups,
        orphan_sessions,
    );
    {
        let memo = grouped_disk_cache_memo()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(memo) = memo.as_ref()
            && memo.path == path
            && memo.last_written_fingerprint == Some(fingerprint)
            && memo
                .last_written_at
                .is_some_and(|at| at.elapsed() < SESSION_LIST_DISK_CACHE_REWRITE_INTERVAL)
            && path.exists()
        {
            return;
        }
    }
    let generated_at = chrono::Utc::now();
    let cache = GroupedSessionListDiskCache {
        version: SESSION_LIST_DISK_CACHE_VERSION,
        generated_at,
        sessions_dir: sessions_dir.to_path_buf(),
        scan_limit,
        include_old_saved_sessions,
        external_sessions,
        server_groups,
        orphan_sessions,
    };
    if let Err(err) = storage::write_json_fast(&path, &cache) {
        crate::logging::debug(&format!(
            "failed to write session picker disk cache {}: {}",
            path.display(),
            err
        ));
        return;
    }
    // Seed the memo from the payload just written so the next picker open in
    // this process clones rows instead of re-parsing the file. This clone
    // runs on the refresh (background) path, not the UI thread.
    if let Some(stamp) = grouped_disk_cache_stamp(&path) {
        let mut memo = grouped_disk_cache_memo()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *memo = Some(GroupedDiskCacheMemo {
            path,
            stamp,
            sessions_dir: sessions_dir.to_path_buf(),
            scan_limit,
            include_old_saved_sessions,
            external_sessions,
            generated_at,
            data: std::sync::Arc::new((server_groups.to_vec(), orphan_sessions.to_vec())),
            last_written_fingerprint: Some(fingerprint),
            last_written_at: Some(Instant::now()),
        });
    }
}

pub fn load_cached_sessions_grouped() -> Option<(Vec<ServerGroup>, Vec<SessionInfo>)> {
    let sessions_dir = storage::alphacode_dir().ok()?.join("sessions");
    let scan_limit = session_scan_limit();
    let path = session_list_disk_cache_path().ok()?;
    let include_old_saved_sessions = include_old_saved_sessions_on_initial_load();
    let external_sessions = include_external_sessions();
    let stamp = grouped_disk_cache_stamp(&path)?;
    let memo_hit = {
        let guard = grouped_disk_cache_memo()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.as_ref().and_then(|memo| {
            (memo.path == path
                && memo.stamp == stamp
                && memo.sessions_dir == sessions_dir
                && memo.scan_limit == scan_limit
                && memo.include_old_saved_sessions == include_old_saved_sessions
                && memo.external_sessions == external_sessions
                && (0..=SESSION_LIST_DISK_CACHE_MAX_AGE_SECONDS).contains(
                    &chrono::Utc::now()
                        .signed_duration_since(memo.generated_at)
                        .num_seconds(),
                ))
            .then(|| std::sync::Arc::clone(&memo.data))
        })
    };
    if let Some(data) = memo_hit {
        return Some((data.0.clone(), data.1.clone()));
    }
    let cache: GroupedSessionListDiskCache = storage::read_json(&path).ok()?;
    if !session_list_disk_cache_is_usable(&cache, &sessions_dir, scan_limit, external_sessions) {
        return None;
    }
    let generated_at = cache.generated_at;
    let data = std::sync::Arc::new((cache.server_groups, cache.orphan_sessions));
    {
        let mut memo = grouped_disk_cache_memo()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Preserve any skip-write bookkeeping for this same file; the read
        // path must not reset the unchanged-write fingerprint.
        let (last_written_fingerprint, last_written_at) = match memo.as_ref() {
            Some(existing) if existing.path == path => {
                (existing.last_written_fingerprint, existing.last_written_at)
            }
            _ => (None, None),
        };
        *memo = Some(GroupedDiskCacheMemo {
            path,
            stamp,
            sessions_dir,
            scan_limit,
            include_old_saved_sessions,
            external_sessions,
            generated_at,
            data: std::sync::Arc::clone(&data),
            last_written_fingerprint,
            last_written_at,
        });
    }
    Some((data.0.clone(), data.1.clone()))
}

// ── Per-session summary cache ───────────────────────────────────────────────
//
// The summary pass below is a full byte scan of every candidate snapshot
// plus its journal (and the todo/plan files behind the display title). On a
// corpus of hundreds of multi-MB sessions that made every session-list load
// — CLI picker, TUI refresh, and the desktop index alike — cost linear in
// total transcript bytes. This cache memoises the derived `SessionInfo` per
// session under `cache/session-summaries/<stem>.json`, validated by a
// fingerprint of every file the summary is derived from (snapshot, journal,
// todo title sources). A fingerprint hit reads back a few KB instead of
// re-scanning the transcript; a miss re-derives and rewrites the entry, so
// the cache is self-maintaining and needs no invalidation calls.

const SESSION_SUMMARY_CACHE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SessionSummaryCacheEntry {
    version: u32,
    fingerprint: String,
    info: SessionInfo,
}

fn summary_cache_entry_path(sessions_dir: &Path, stem: &str) -> Option<PathBuf> {
    let base = sessions_dir.parent()?;
    Some(
        base.join("cache")
            .join("session-summaries")
            .join(format!("{stem}.json")),
    )
}

/// (present, mtime, len) stamp for one file; fixed-size so candidate scans do
/// not allocate a temporary string for every stat.
fn summary_file_stamp(path: &Path) -> (bool, u128, u64) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime_nanos = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            (true, mtime_nanos, meta.len())
        }
        Err(_) => (false, 0, 0),
    }
}

/// Fingerprint of every file the summary for `stem` is derived from: the
/// snapshot, its journal, and the todo/plan files behind the display title.
fn session_summary_fingerprint(sessions_dir: &Path, stem: &str) -> String {
    let snapshot_path = sessions_dir.join(format!("{stem}.json"));
    let journal_path = session::session_journal_path_from_snapshot(&snapshot_path);
    format!(
        "{:?}|{:?}|{}",
        summary_file_stamp(&snapshot_path),
        summary_file_stamp(&journal_path),
        crate::todo::session_title_source_stamp(stem),
    )
}

fn read_summary_cache_entry(
    sessions_dir: &Path,
    stem: &str,
    fingerprint: &str,
) -> Option<SessionSummaryCacheEntry> {
    let path = summary_cache_entry_path(sessions_dir, stem)?;
    // Streamed decode: entries carry the session's search index (up to the
    // transcript-search budget), so materializing the whole file as a String
    // first (storage::read_json) doubles the allocation on every cache hit.
    // The entry is a rebuildable cache, so a corrupt file is simply a miss.
    let file = File::open(&path).ok()?;
    let entry: SessionSummaryCacheEntry =
        serde_json::from_reader(BufReader::with_capacity(16 * 1024, file)).ok()?;
    if entry.version != SESSION_SUMMARY_CACHE_VERSION || entry.fingerprint != fingerprint {
        return None;
    }
    Some(entry)
}

/// Projection of a summary-cache entry carrying only the fields the Phase-2
/// saved gate needs. Deserializing the full entry there allocated every
/// candidate's search index (up to the transcript-search budget) just to read
/// one bool, across the whole candidate tail on every refresh; serde skips
/// the unmodeled fields without allocating them.
#[derive(Deserialize)]
struct SessionSummarySavedProjection {
    version: u32,
    fingerprint: String,
    info: SessionSummarySavedInfo,
}

#[derive(Deserialize)]
struct SessionSummarySavedInfo {
    saved: bool,
}

fn cached_session_info(
    sessions_dir: &Path,
    stem: &str,
    fingerprint: &str,
    catchup_seen: &crate::catchup::CatchupSeenSnapshot,
) -> Option<SessionInfo> {
    let entry = read_summary_cache_entry(sessions_dir, stem, fingerprint)?;
    let mut info = entry.info;
    // `needs_catchup` depends on the caller's seen-state snapshot, not on the
    // session files, so it is always recomputed rather than cached.
    info.needs_catchup = catchup_seen.needs_catchup(stem, info.last_message_time, &info.status);
    Some(info)
}

/// The cached `saved` flag for the Phase-2 tail gate, when a valid cache
/// entry exists. Lets the gate skip its bounded tail scans on warm loads.
fn cached_summary_saved_flag(sessions_dir: &Path, stem: &str) -> Option<bool> {
    let fingerprint = session_summary_fingerprint(sessions_dir, stem);
    let path = summary_cache_entry_path(sessions_dir, stem)?;
    let file = File::open(&path).ok()?;
    let entry: SessionSummarySavedProjection =
        serde_json::from_reader(BufReader::with_capacity(16 * 1024, file)).ok()?;
    if entry.version != SESSION_SUMMARY_CACHE_VERSION || entry.fingerprint != fingerprint {
        return None;
    }
    Some(entry.info.saved)
}

fn store_summary_cache_entry(
    sessions_dir: &Path,
    stem: &str,
    fingerprint: &str,
    info: &SessionInfo,
) {
    let Some(path) = summary_cache_entry_path(sessions_dir, stem) else {
        return;
    };
    let entry = SessionSummaryCacheEntry {
        version: SESSION_SUMMARY_CACHE_VERSION,
        fingerprint: fingerprint.to_string(),
        info: info.clone(),
    };
    if let Err(err) = storage::write_json_fast(&path, &entry) {
        crate::logging::debug(&format!(
            "failed to write session summary cache {}: {}",
            path.display(),
            err
        ));
    }
}

fn push_with_byte_budget(dst: &mut String, src: &str, budget: &mut usize) {
    if *budget == 0 || src.is_empty() {
        return;
    }

    let mut end = src.len().min(*budget);
    while end > 0 && !src.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        return;
    }

    dst.push_str(&src[..end]);
    *budget = budget.saturating_sub(end);
}

pub(super) fn build_search_index(
    id: &str,
    short_name: &str,
    title: &str,
    working_dir: Option<&str>,
    save_label: Option<&str>,
    messages_preview: &[PreviewMessage],
) -> String {
    let mut combined = String::new();
    combined.push_str(title);
    combined.push(' ');
    combined.push_str(short_name);
    combined.push(' ');
    combined.push_str(id);

    if let Some(dir) = working_dir {
        combined.push(' ');
        combined.push_str(dir);
    }

    if let Some(label) = save_label {
        combined.push(' ');
        combined.push_str(label);
    }

    let mut budget = SEARCH_CONTENT_BUDGET_BYTES;
    for msg in messages_preview {
        let content = msg.content.trim();
        if content.is_empty() {
            continue;
        }
        combined.push(' ');
        push_with_byte_budget(&mut combined, content, &mut budget);
        if budget == 0 {
            break;
        }
    }

    combined.to_lowercase()
}

fn push_raw_search_excerpt(dst: &mut String, raw: &str, budget: &mut usize) {
    if *budget == 0 || raw.is_empty() {
        return;
    }
    dst.push(' ');
    push_with_byte_budget(dst, raw, budget);
}

fn raw_value_search_excerpt(raw: &RawValue, budget: usize) -> Option<String> {
    if budget == 0 {
        return None;
    }
    let raw = raw.get();
    let mut budget = budget.min(MESSAGE_SEARCH_EXCERPT_BYTES);
    let mut excerpt = String::new();
    push_with_byte_budget(&mut excerpt, raw, &mut budget);
    (!excerpt.is_empty()).then_some(excerpt)
}

fn raw_value_display_text(raw: &RawValue) -> Option<String> {
    fn collect_text(value: &serde_json::Value, out: &mut String) {
        match value {
            serde_json::Value::String(text) => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect_text(item, out);
                }
            }
            serde_json::Value::Object(map) => {
                if let Some(text) = map.get("text").and_then(|v| v.as_str()) {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
            _ => {}
        }
    }

    let value: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
    let mut text = String::new();
    collect_text(&value, &mut text);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Fast in-memory matcher for interactive picker filtering.
///
/// Splits the query into whitespace-separated tokens and requires *every* token
/// to appear somewhere in the session's search index (logical AND, order
/// independent). This is far more forgiving than a single contiguous substring
/// match - `api deploy` now matches a session mentioning "deploy ... api" - while
/// staying cheap: it runs on every keystroke and only does N case-insensitive
/// substring scans over an already-lowercased index.
///
/// This intentionally avoids transcript file I/O. Transcript-backed content can
/// still become searchable after preview load because the picker refreshes the
/// session's cached `search_index` from the loaded preview.
pub(super) fn session_matches_picker_tokens(session: &SessionInfo, tokens: &[&str]) -> bool {
    tokens.is_empty()
        || tokens
            .iter()
            .all(|token| session.search_index.contains(*token))
}

/// Split a raw query into normalized (lowercased, whitespace-trimmed) search
/// tokens. Empty/whitespace-only queries yield no tokens (match everything).
pub(super) fn search_query_tokens(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect()
}

fn build_search_index_from_summary(
    id: &str,
    short_name: &str,
    title: &str,
    working_dir: Option<&str>,
    save_label: Option<&str>,
    transcript_search_text: &str,
) -> String {
    let mut combined = String::new();
    combined.push_str(title);
    combined.push(' ');
    combined.push_str(short_name);
    combined.push(' ');
    combined.push_str(id);

    if let Some(dir) = working_dir {
        combined.push(' ');
        combined.push_str(dir);
    }

    if let Some(label) = save_label {
        combined.push(' ');
        combined.push_str(label);
    }

    if !transcript_search_text.is_empty() {
        combined.push(' ');
        combined.push_str(transcript_search_text);
    }

    combined.to_lowercase()
}

fn session_sort_key(stem: &str) -> u64 {
    for part in stem.split('_') {
        if part.len() == 13
            && part.as_bytes().iter().all(|b| b.is_ascii_digit())
            && let Ok(ts) = part.parse::<u64>()
        {
            return ts;
        }
    }

    stem.split('_')
        .rev()
        .find_map(|part| part.parse::<u64>().ok())
        .unwrap_or(0)
}

fn path_modified_sort_key(path: &Path) -> u128 {
    path.metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
struct SessionCandidateMeta {
    modified: u128,
    sort_key: u64,
    has_snapshot: bool,
}

impl SessionCandidateMeta {
    fn new(stem: &str) -> Self {
        Self {
            modified: 0,
            sort_key: session_sort_key(stem),
            has_snapshot: false,
        }
    }

    fn update(&mut self, modified: u128, has_snapshot: bool) {
        self.modified = self.modified.max(modified);
        self.has_snapshot |= has_snapshot;
    }
}

fn session_file_stem_for_candidate(file_name: &str) -> Option<(&str, bool)> {
    if let Some(stem) = file_name.strip_suffix(".journal.jsonl") {
        return Some((stem, false));
    }

    let stem = file_name.strip_suffix(".json")?;
    if stem.ends_with(".journal") {
        return None;
    }
    Some((stem, true))
}

fn classify_session_source(
    id: &str,
    provider_key: Option<&str>,
    model: Option<&str>,
) -> SessionSource {
    if id.starts_with("imported_cc_") {
        return SessionSource::ClaudeCode;
    }

    let provider_key = provider_key.unwrap_or_default().to_ascii_lowercase();
    let model = model.unwrap_or_default().to_ascii_lowercase();

    if provider_key == "pi" || provider_key.starts_with("pi-") {
        return SessionSource::Pi;
    }
    if provider_key == "opencode"
        || provider_key == "opencode-go"
        || provider_key.contains("opencode")
    {
        return SessionSource::OpenCode;
    }
    if provider_key.contains("codex") || model.contains("codex") || model.contains("openai-codex") {
        return SessionSource::Codex;
    }
    if provider_key == "cursor" || provider_key == "cursor-agent" {
        return SessionSource::Cursor;
    }

    SessionSource::Alphacode
}

fn collect_paths_recursive(root: &Path, extension: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                walk(&path, extension, out);
            } else if file_type.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case(extension))
                    .unwrap_or(false)
            {
                out.push(path);
            }
        }
    }

    let mut paths = Vec::new();
    walk(root, extension, &mut paths);
    paths
}

fn collect_files_recursive(root: &Path, extension: &str) -> Vec<PathBuf> {
    // Metadata is relatively expensive on networked and synced home folders.
    // Stat each file once, in parallel, instead of serially during the walk
    // (and never from the sort comparator, which would repeat both stats
    // O(n log n) times).
    let mut files: Vec<_> = parallel_map(collect_paths_recursive(root, extension), |path| {
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        (modified, path)
    });
    files.sort_by(|(a_time, a), (b_time, b)| b_time.cmp(a_time).then_with(|| b.cmp(a)));
    files.into_iter().map(|(_, path)| path).collect()
}

fn collect_recent_files_recursive(root: &Path, extension: &str, limit: usize) -> Vec<PathBuf> {
    if limit == 0 {
        return Vec::new();
    }
    fn modified_sort_key(path: &Path) -> u64 {
        path.metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0)
    }

    // External transcript trees can hold tens of thousands of files; the
    // per-file stat dominated this scan when done serially inside the walk.
    // Collect paths first, stat in parallel, then keep the same top-`limit`
    // by (mtime, path) the previous bounded heap selected.
    let mut files: Vec<(u64, PathBuf)> =
        parallel_map(collect_paths_recursive(root, extension), |path| {
            (modified_sort_key(&path), path)
        });
    if files.len() > limit {
        files.select_nth_unstable_by(limit - 1, |a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        files.truncate(limit);
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    files.into_iter().map(|(_, path)| path).collect()
}

/// Maximum number of bytes we read from the *tail* of an external transcript
/// (Codex / Claude Code) when building its preview. These JSONL transcripts can
/// be tens of MB, but the preview only ever shows the last ~20 messages, so
/// parsing the whole file on every selection change made arrow-key navigation
/// in the resume / onboarding picker lag badly (each load reparsed the entire
/// file on a fresh thread). Reading a bounded tail keeps each preview load to a
/// sub-millisecond seek + parse regardless of transcript size.
///
/// 512 KiB comfortably covers far more than 20 messages for normal transcripts
/// while bounding the worst case.
const EXTERNAL_PREVIEW_TAIL_BYTES: u64 = 512 * 1024;

/// Read the trailing portion of a file as UTF-8 text, capped at
/// [`EXTERNAL_PREVIEW_TAIL_BYTES`]. When the file is larger than the cap we seek
/// to the tail and drop the (possibly partial) first line so we only ever parse
/// complete JSONL records. Returns `(text, truncated_from_head)` where
/// `truncated_from_head` indicates the head of the file was skipped.
fn read_file_tail_text(path: &Path, max_bytes: u64) -> Option<(String, bool)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let truncated = len > max_bytes;
    if truncated {
        file.seek(SeekFrom::Start(len - max_bytes)).ok()?;
    }
    let mut bytes = Vec::with_capacity(max_bytes.min(len) as usize);
    file.take(max_bytes).read_to_end(&mut bytes).ok()?;
    // Lossily decode: transcripts are UTF-8, but a tail seek can land mid
    // multi-byte sequence, and replacement chars are harmless for a preview.
    Some((String::from_utf8_lossy(&bytes).into_owned(), truncated))
}

fn push_preview_message(preview: &mut Vec<PreviewMessage>, role: &str, content: String) {
    let content = content.trim();
    if content.is_empty() {
        return;
    }
    preview.push(PreviewMessage {
        role: role.to_string(),
        content: content.to_string(),
        tool_calls: Vec::new(),
        tool_data: None,
        timestamp: None,
    });
    if preview.len() > 20 {
        let drop_count = preview.len().saturating_sub(20);
        preview.drain(0..drop_count);
    }
}

fn extract_text_from_value(value: &serde_json::Value) -> String {
    fn collect(value: &serde_json::Value, out: &mut Vec<String>, root: bool) {
        match value {
            serde_json::Value::String(text) => {
                // A bare string is content only at the root (e.g. a plain-text
                // summary). During recursion we skip strings so structural
                // keys like a part's `"type": "text"` or a message `role` do
                // not leak into the preview; their payloads come via text/title.
                if root && !text.trim().is_empty() {
                    out.push(text.trim().to_string());
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect(item, out, false);
                }
            }
            serde_json::Value::Object(map) => {
                // Only the `text`/`title` payloads are content. Recursing into
                // every value would surface structural keys (part `"type"`,
                // `role`, tool ids) as if they were message text.
                for key in ["text", "title"] {
                    if let Some(text) = map.get(key).and_then(|v| v.as_str())
                        && !text.trim().is_empty()
                    {
                        out.push(text.trim().to_string());
                    }
                }
                for (key, value) in map {
                    if key == "text" || key == "title" {
                        continue;
                    }
                    collect(value, out, false);
                }
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    collect(value, &mut out, true);
    out.join(" ")
}

/// Extract message body text from OpenCode part files for the session-picker
/// preview. Modern OpenCode (Go storage) stores message bodies in
/// `storage/part/<messageID>/*.json`; only plain `text` parts are used for the
/// lightweight preview.
fn extract_opencode_part_preview(parts_base: &Path, message_id: &str) -> String {
    #[derive(Deserialize)]
    struct TextPart {
        #[serde(rename = "type")]
        kind: Option<serde_json::Value>,
        text: Option<serde_json::Value>,
    }

    let message_parts = parts_base.join(message_id);
    if !message_parts.exists() {
        return String::new();
    }
    let mut out: Vec<String> = Vec::new();
    for part_path in collect_files_recursive(&message_parts, "json") {
        let Ok(file) = std::fs::File::open(&part_path) else {
            continue;
        };
        let Ok(part) = serde_json::from_reader::<_, TextPart>(BufReader::new(file)) else {
            continue;
        };
        if part.kind.as_ref().and_then(serde_json::Value::as_str) == Some("text")
            && let Some(text) = part.text.as_ref().and_then(serde_json::Value::as_str)
            && !text.trim().is_empty()
        {
            out.push(text.trim().to_string());
        }
    }
    out.join(" ")
}

fn extract_block_text_from_value(value: &serde_json::Value) -> String {
    fn extract(value: &serde_json::Value, separator: &str) -> Option<String> {
        match value {
            serde_json::Value::String(text) => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            serde_json::Value::Array(items) => {
                let parts: Vec<String> =
                    items.iter().filter_map(|item| extract(item, " ")).collect();
                (!parts.is_empty()).then(|| parts.join("\n\n"))
            }
            serde_json::Value::Object(map) => {
                if let Some(text) = map.get("text").and_then(|v| v.as_str()) {
                    let trimmed = text.trim();
                    return (!trimmed.is_empty()).then(|| trimmed.to_string());
                }

                let mut parts = Vec::new();
                if let Some(title) = map.get("title").and_then(|v| v.as_str()) {
                    let trimmed = title.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                }
                for (key, nested) in map {
                    if key == "type" || key == "title" {
                        continue;
                    }
                    if let Some(text) = extract(nested, " ") {
                        parts.push(text);
                    }
                }

                (!parts.is_empty()).then(|| parts.join(separator))
            }
            _ => None,
        }
    }

    extract(value, " ").unwrap_or_default()
}

fn truncate_title_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "Untitled".to_string();
    }
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let truncated: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", truncated.trim_end())
}

fn parse_timestamp_value(
    value: Option<&serde_json::Value>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    value
        .and_then(|v| v.as_str())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.with_timezone(&chrono::Utc))
}

fn collect_recent_session_candidates(
    sessions_dir: &Path,
    candidate_limit: usize,
) -> Result<Vec<String>> {
    // Phase 1: a single cheap `readdir` pass to enumerate candidate files. We
    // defer the per-file `stat` (the expensive part on directories with 100k+
    // session files) to a parallel pass so it does not serialize startup.
    let mut raw: Vec<(String, bool, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some((stem, has_snapshot)) = session_file_stem_for_candidate(file_name) else {
            continue;
        };
        if stem.starts_with("imported_") {
            continue;
        }
        raw.push((stem.to_string(), has_snapshot, entry.path()));
    }

    // Phase 2: stat each file's modification time in parallel.
    let stamped = parallel_map(raw, |(stem, has_snapshot, path)| {
        (stem, has_snapshot, path_modified_sort_key(&path))
    });

    // Phase 3: merge per-stem metadata (snapshot + newest journal/snapshot mtime).
    let mut by_stem: HashMap<String, SessionCandidateMeta> = HashMap::new();
    for (stem, has_snapshot, modified) in stamped {
        by_stem
            .entry(stem)
            .and_modify(|meta| meta.update(modified, has_snapshot))
            .or_insert_with_key(|stem| {
                let mut meta = SessionCandidateMeta::new(stem);
                meta.update(modified, has_snapshot);
                meta
            });
    }

    let mut candidates: BinaryHeap<Reverse<(u128, u64, String)>> =
        BinaryHeap::with_capacity(candidate_limit);
    for (stem, meta) in by_stem {
        if !meta.has_snapshot {
            continue;
        }
        let key = (meta.modified, meta.sort_key, stem);
        if candidates.len() < candidate_limit {
            candidates.push(Reverse(key));
            continue;
        }

        let should_replace = candidates
            .peek()
            .map(|smallest| key > smallest.0)
            .unwrap_or(true);
        if should_replace {
            candidates.pop();
            candidates.push(Reverse(key));
        }
    }

    let mut out: Vec<(u128, u64, String)> = candidates.into_iter().map(|entry| entry.0).collect();
    out.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });
    Ok(out.into_iter().map(|(_, _, stem)| stem).collect())
}

fn snapshot_bytes_saved_true(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return false;
    };
    value
        .get("saved")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn file_tail_snapshot_saved_true(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(len) = file.metadata().map(|meta| meta.len()) else {
        return false;
    };
    // Only a snapshot that fits the tail budget can be parsed as a whole
    // document; a larger one always failed the length check below after
    // reading (and discarding) a full tail window. Across the candidate
    // tail that was up to 64 KiB of wasted IO per historical session.
    if len > SAVED_METADATA_TAIL_SCAN_BYTES {
        return false;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(len).read_to_end(&mut bytes).is_ok()
        && bytes.len() as u64 == len
        && snapshot_bytes_saved_true(&bytes)
}

#[derive(Deserialize)]
struct JournalSavedField {
    #[serde(default)]
    saved: bool,
}

#[derive(Deserialize)]
struct JournalSavedEnvelope {
    meta: JournalSavedField,
}

fn file_tail_latest_journal_saved(path: &Path) -> Option<bool> {
    let Ok(mut file) = File::open(path) else {
        return None;
    };
    let Ok(len) = file.metadata().map(|meta| meta.len()) else {
        return None;
    };
    let read_len = len.min(SAVED_METADATA_TAIL_SCAN_BYTES);
    if file
        .seek(SeekFrom::Start(len.saturating_sub(read_len)))
        .is_err()
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(read_len as usize);
    if file.take(read_len).read_to_end(&mut bytes).is_err() {
        return None;
    }

    // The tail can begin in the middle of a JSONL record. Drop that partial
    // prefix before inspecting complete records newest-first.
    let scan_start = if len > read_len {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|newline| newline + 1)?
    } else {
        0
    };
    let lines = bytes[scan_start..].rsplit(|byte| *byte == b'\n');
    // A final unterminated record is still a complete JSON value when it
    // parses successfully. If it is truncated, continue to the prior record.
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<JournalSavedEnvelope>(line) else {
            continue;
        };
        return Some(entry.meta.saved);
    }
    None
}

fn session_snapshot_or_journal_has_saved_metadata(snapshot_path: &Path) -> bool {
    let journal_path = session::session_journal_path_from_snapshot(snapshot_path);

    // This runs across every historical session during cold `/resume` load, so
    // never parse whole journals here. Saved metadata is persisted in snapshots
    // and repeated in journal meta updates; a bounded tail scan is enough to
    // keep saved sessions discoverable without making old multi-MB journals
    // dominate startup. A later full summary load still computes the exact
    // saved state for candidates that make it into the list.
    file_tail_latest_journal_saved(&journal_path)
        .unwrap_or_else(|| file_tail_snapshot_saved_true(snapshot_path))
}

fn collect_saved_session_candidates(sessions_dir: &Path) -> Result<Vec<String>> {
    let mut stems: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(sessions_dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some((stem, has_snapshot)) = session_file_stem_for_candidate(file_name) else {
            continue;
        };
        if !has_snapshot || stem.starts_with("imported_") {
            continue;
        }
        stems.push(stem.to_string());
    }
    // The saved gate is per-file IO (cache projection or bounded tail scan);
    // run it across the same bounded pool as the main candidate pass instead
    // of serially over every historical session.
    let mut saved: Vec<String> = parallel_map_ref(&stems, |stem| {
        let path = sessions_dir.join(format!("{stem}.json"));
        session_snapshot_or_journal_has_saved_metadata(&path).then(|| stem.clone())
    })
    .into_iter()
    .flatten()
    .collect();
    saved.sort();
    saved.dedup();
    Ok(saved)
}

#[derive(Deserialize)]
struct SessionSummary {
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    custom_title: Option<String>,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    last_active_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    messages: SessionMessageSummaryData,
    #[serde(default)]
    working_dir: Option<String>,
    #[serde(default)]
    short_name: Option<String>,
    #[serde(default)]
    provider_key: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    is_canary: bool,
    #[serde(default)]
    is_debug: bool,
    #[serde(default)]
    saved: bool,
    #[serde(default)]
    save_label: Option<String>,
    #[serde(default)]
    status: SessionStatus,
}

#[derive(Clone, Debug, Default)]
struct SessionMessageSummaryData {
    visible_message_count: usize,
    user_message_count: usize,
    assistant_message_count: usize,
    estimated_tokens: usize,
    first_user_prompt: Option<String>,
    search_text: String,
}

impl SessionMessageSummaryData {
    fn add_message(&mut self, message: &SessionMessageSummary) {
        if !summary_message_is_visible_conversation(message) {
            return;
        }

        self.visible_message_count += 1;
        match message.role {
            Role::User => {
                self.user_message_count += 1;
                if self.first_user_prompt.is_none() {
                    self.first_user_prompt = message.content_text.clone();
                }
            }
            Role::Assistant => self.assistant_message_count += 1,
            Role::Unknown => {}
        }
        if let Some(usage) = &message.token_usage {
            self.estimated_tokens = self
                .estimated_tokens
                .saturating_add(usage.total_tokens() as usize);
        }
        let mut remaining =
            INITIAL_TRANSCRIPT_SEARCH_BUDGET_BYTES.saturating_sub(self.search_text.len());
        if let Some(raw_content) = message.content_raw.as_deref() {
            push_raw_search_excerpt(&mut self.search_text, raw_content, &mut remaining);
        }
    }

    fn merge(&mut self, other: Self) {
        self.visible_message_count = self
            .visible_message_count
            .saturating_add(other.visible_message_count);
        self.user_message_count = self
            .user_message_count
            .saturating_add(other.user_message_count);
        self.assistant_message_count = self
            .assistant_message_count
            .saturating_add(other.assistant_message_count);
        self.estimated_tokens = self.estimated_tokens.saturating_add(other.estimated_tokens);
        if self.first_user_prompt.is_none() {
            self.first_user_prompt = other.first_user_prompt;
        }
        let mut remaining =
            INITIAL_TRANSCRIPT_SEARCH_BUDGET_BYTES.saturating_sub(self.search_text.len());
        push_raw_search_excerpt(&mut self.search_text, &other.search_text, &mut remaining);
    }
}

impl<'de> Deserialize<'de> for SessionMessageSummaryData {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_seq(SessionMessageSummaryDataVisitor)
    }
}

struct SessionMessageSummaryDataVisitor;

impl<'de> Visitor<'de> for SessionMessageSummaryDataVisitor {
    type Value = SessionMessageSummaryData;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("session message summary array")
    }

    fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut counts = SessionMessageSummaryData::default();
        loop {
            let remaining = INITIAL_TRANSCRIPT_SEARCH_BUDGET_BYTES
                .saturating_sub(counts.search_text.len())
                .min(MESSAGE_SEARCH_EXCERPT_BYTES);
            let Some(message) = seq.next_element_seed(SessionMessageSummarySeed {
                content_excerpt_budget: remaining,
            })?
            else {
                break;
            };
            counts.add_message(&message);
        }
        Ok(counts)
    }
}

struct SessionMessageSummarySeed {
    content_excerpt_budget: usize,
}

impl<'de> DeserializeSeed<'de> for SessionMessageSummarySeed {
    type Value = SessionMessageSummary;

    fn deserialize<D>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(SessionMessageSummaryVisitor {
            content_excerpt_budget: self.content_excerpt_budget,
        })
    }
}

struct SessionMessageSummary {
    role: Role,
    // `/resume` only needs role/display/token metadata for the initial list.
    // Borrowing content as `RawValue` lets serde skip nested content without
    // allocating or walking it. After display metadata is known, we inspect only
    // the raw prefix for old snapshots that predate `display_role`.
    content_starts_with_system_reminder: bool,
    content_raw: Option<String>,
    content_text: Option<String>,
    display_role: Option<StoredDisplayRole>,
    token_usage: Option<SessionTokenUsageSummary>,
}

impl<'de> Deserialize<'de> for SessionMessageSummary {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(SessionMessageSummaryVisitor {
            content_excerpt_budget: MESSAGE_SEARCH_EXCERPT_BYTES,
        })
    }
}

struct SessionMessageSummaryVisitor {
    content_excerpt_budget: usize,
}

impl<'de> Visitor<'de> for SessionMessageSummaryVisitor {
    type Value = SessionMessageSummary;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("session message summary")
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut role: Option<Role> = None;
        let mut content: Option<&'de RawValue> = None;
        let mut display_role: Option<StoredDisplayRole> = None;
        let mut token_usage: Option<SessionTokenUsageSummary> = None;

        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                "role" => {
                    role = Some(map.next_value()?);
                }
                "content" => {
                    content = Some(map.next_value()?);
                }
                "display_role" => {
                    display_role = map.next_value()?;
                }
                "token_usage" => {
                    token_usage = map.next_value()?;
                }
                _ => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }

        let role = role.ok_or_else(|| serde::de::Error::missing_field("role"))?;
        let content_starts_with_system_reminder = matches!(role, Role::User)
            && display_role.is_none()
            && content.is_some_and(raw_content_starts_with_system_reminder);
        let content_raw = if display_role.is_none() && !content_starts_with_system_reminder {
            content.and_then(|raw| raw_value_search_excerpt(raw, self.content_excerpt_budget))
        } else {
            None
        };
        let content_text = if display_role.is_none() && !content_starts_with_system_reminder {
            content.and_then(raw_value_display_text)
        } else {
            None
        };
        Ok(SessionMessageSummary {
            role,
            content_starts_with_system_reminder,
            content_raw,
            content_text,
            display_role,
            token_usage,
        })
    }
}

fn summary_message_is_visible_conversation(message: &SessionMessageSummary) -> bool {
    if message.display_role.is_some() {
        return false;
    }
    if message.content_starts_with_system_reminder {
        return false;
    }
    true
}

fn raw_content_starts_with_system_reminder(raw: &RawValue) -> bool {
    let raw = raw.get().trim_start();
    json_string_raw_starts_with_system_reminder(raw)
        || first_text_field_raw_starts_with_system_reminder(raw)
}

fn json_string_raw_starts_with_system_reminder(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix('"') else {
        return false;
    };

    rest.trim_start().starts_with("<system-reminder>")
}

fn first_text_field_raw_starts_with_system_reminder(raw: &str) -> bool {
    const RAW_SYSTEM_REMINDER_SEARCH_BYTES: usize = 2048;
    let mut end = raw.len().min(RAW_SYSTEM_REMINDER_SEARCH_BYTES);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let haystack = &raw[..end];
    let mut search_start = 0;
    while let Some(relative_key_idx) = haystack[search_start..].find("\"text\"") {
        let key_idx = search_start + relative_key_idx;
        let previous = haystack[..key_idx]
            .chars()
            .rev()
            .find(|ch| !ch.is_whitespace());
        let after_key = haystack[key_idx + "\"text\"".len()..].trim_start();
        if matches!(previous, Some('{') | Some(','))
            && let Some(after_colon) = after_key.strip_prefix(':')
        {
            return json_string_raw_starts_with_system_reminder(after_colon.trim_start());
        }

        search_start = key_idx + "\"text\"".len();
    }

    false
}

#[derive(Deserialize)]
struct SessionTokenUsageSummary {
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
}

impl SessionTokenUsageSummary {
    fn total_tokens(&self) -> u64 {
        self.input_tokens
            + self.output_tokens
            + self.cache_read_input_tokens.unwrap_or(0)
            + self.cache_creation_input_tokens.unwrap_or(0)
    }
}

#[derive(Deserialize)]
struct SessionJournalSummaryMeta {
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    custom_title: Option<String>,
    updated_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    working_dir: Option<String>,
    #[serde(default)]
    short_name: Option<String>,
    #[serde(default)]
    provider_key: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    is_canary: bool,
    #[serde(default)]
    is_debug: bool,
    #[serde(default)]
    saved: Option<bool>,
    #[serde(default)]
    save_label: Option<String>,
    #[serde(default)]
    status: SessionStatus,
    #[serde(default)]
    last_active_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Deserialize)]
struct SessionJournalSummaryEntry {
    meta: SessionJournalSummaryMeta,
    #[serde(default)]
    append_messages: SessionMessageSummaryData,
}

fn load_session_summary(path: &Path) -> Result<SessionSummary> {
    let bytes = std::fs::read(path)?;
    let mut summary: SessionSummary = serde_json::from_slice(&bytes)?;

    let journal_path = session::session_journal_path_from_snapshot(path);
    if journal_path.exists() {
        let file = File::open(&journal_path)?;
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut line_idx = 0usize;
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            line_idx += 1;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            match serde_json::from_str::<SessionJournalSummaryEntry>(trimmed) {
                Ok(entry) => {
                    summary.parent_id = entry.meta.parent_id;
                    summary.title = entry.meta.title;
                    summary.custom_title = entry.meta.custom_title;
                    summary.updated_at = entry.meta.updated_at;
                    summary.last_active_at = entry.meta.last_active_at;
                    summary.working_dir = entry.meta.working_dir;
                    summary.short_name = entry.meta.short_name;
                    summary.provider_key = entry.meta.provider_key;
                    summary.model = entry.meta.model;
                    summary.is_canary = entry.meta.is_canary;
                    summary.is_debug = entry.meta.is_debug;
                    if let Some(saved) = entry.meta.saved {
                        summary.saved = saved;
                    }
                    summary.save_label = entry.meta.save_label;
                    summary.status = entry.meta.status;
                    summary.messages.merge(entry.append_messages);
                }
                Err(err) => {
                    crate::logging::warn(&format!(
                        "Session picker journal parse failed at {} line {}: {}",
                        journal_path.display(),
                        line_idx,
                        err
                    ));
                    break;
                }
            }
        }
    }

    Ok(summary)
}

pub(super) fn build_messages_preview(session: &Session) -> Vec<PreviewMessage> {
    session::render_messages(session)
        .into_iter()
        .rev()
        .take(20)
        .rev()
        .map(|msg| PreviewMessage {
            role: msg.role,
            content: msg.content,
            tool_calls: msg.tool_calls,
            tool_data: msg.tool_data,
            timestamp: None,
        })
        .collect()
}

pub(super) fn crashed_sessions_from_all_sessions<'a>(
    sessions: impl Iterator<Item = &'a SessionInfo> + Clone,
) -> Option<CrashedSessionsInfo> {
    let recovered_parents: HashSet<&str> = sessions
        .clone()
        .filter(|s| s.id.starts_with("session_recovery_"))
        .filter_map(|s| s.parent_id.as_deref())
        .collect();

    let mut crashed: Vec<&SessionInfo> = sessions
        .filter(|s| matches!(s.status, SessionStatus::Crashed { .. }))
        .filter(|s| !recovered_parents.contains(s.id.as_str()))
        .collect();
    if crashed.is_empty() {
        return None;
    }

    let total_unrecovered_crashed = crashed.len();
    let crash_timestamp =
        |session: &SessionInfo| session.last_active_at.unwrap_or(session.last_message_time);
    let most_recent = crashed
        .iter()
        .map(|session| crash_timestamp(session))
        .max()?;
    let crash_window = chrono::Duration::seconds(60);
    crashed.retain(|s| {
        let delta = most_recent.signed_duration_since(crash_timestamp(s));
        delta >= chrono::Duration::zero() && delta <= crash_window
    });
    if crashed.is_empty() {
        return None;
    }

    crashed.sort_by(|a, b| b.last_message_time.cmp(&a.last_message_time));

    Some(CrashedSessionsInfo {
        session_ids: crashed.iter().map(|s| s.id.clone()).collect(),
        display_names: crashed.iter().map(|s| s.short_name.clone()).collect(),
        most_recent_crash: most_recent,
        omitted_crashed_count: total_unrecovered_crashed.saturating_sub(crashed.len()),
    })
}

/// Resolve one session's [`SessionInfo`], serving the per-session summary
/// cache when the session's source files are unchanged since the entry was
/// written and deriving (then caching) the summary otherwise.
fn parse_alphacode_session_info(
    sessions_dir: &Path,
    stem: &str,
    catchup_seen: &crate::catchup::CatchupSeenSnapshot,
) -> Option<SessionInfo> {
    // Keep the imported-stem exclusion ahead of the cache lookup so a cache
    // entry can never resurrect a session the uncached path would skip.
    if stem.starts_with("imported_cc_")
        || stem.starts_with("imported_codex_")
        || stem.starts_with("imported_pi_")
        || stem.starts_with("imported_opencode_")
        || stem.starts_with("imported_cursor_")
    {
        return None;
    }
    // Fingerprint before parsing: the stored entry must describe the file
    // state the summary was derived from, so a session file written while
    // this load was in flight invalidates the entry instead of matching it.
    let fingerprint = session_summary_fingerprint(sessions_dir, stem);
    if let Some(info) = cached_session_info(sessions_dir, stem, &fingerprint, catchup_seen) {
        return Some(info);
    }
    let info = parse_alphacode_session_info_uncached(sessions_dir, stem, catchup_seen)?;
    store_summary_cache_entry(sessions_dir, stem, &fingerprint, &info);
    Some(info)
}

/// Parse a single alphacode session snapshot (+ journal) into a [`SessionInfo`],
/// returning `None` for empty/imported sessions or read/parse errors. Pulled out
/// of `load_sessions` so the summary pass can run across a scoped thread pool.
fn parse_alphacode_session_info_uncached(
    sessions_dir: &Path,
    stem: &str,
    catchup_seen: &crate::catchup::CatchupSeenSnapshot,
) -> Option<SessionInfo> {
    // Imported stems are filtered out by `collect_recent_session_candidates`, but
    // keep the cheap defensive check so this helper is safe to call directly.
    if stem.starts_with("imported_cc_")
        || stem.starts_with("imported_codex_")
        || stem.starts_with("imported_pi_")
        || stem.starts_with("imported_opencode_")
        || stem.starts_with("imported_cursor_")
    {
        return None;
    }

    let path = sessions_dir.join(format!("{stem}.json"));
    let session = load_session_summary(&path).ok()?;

    let visible_message_count = session.messages.visible_message_count;
    if visible_message_count == 0 {
        return None;
    }

    let short_name = session
        .short_name
        .clone()
        .or_else(|| extract_session_name(stem).map(|s| s.to_string()))
        .unwrap_or_else(|| stem.to_string());
    let icon = session_icon(&short_name);

    let user_message_count = session.messages.user_message_count;
    let assistant_message_count = session.messages.assistant_message_count;
    let estimated_tokens = session.messages.estimated_tokens;

    let status = session.status.clone();
    let needs_catchup = catchup_seen.needs_catchup(stem, session.updated_at, &status);
    let source = classify_session_source(
        stem,
        session.provider_key.as_deref(),
        session.model.as_deref(),
    );

    let title = session
        .custom_title
        .or_else(|| {
            crate::todo::load_session_title(stem).map(|title| truncate_title_text(&title, 72))
        })
        .or(session.title)
        .unwrap_or_else(|| short_name.clone());
    let search_index = build_search_index_from_summary(
        stem,
        &short_name,
        &title,
        session.working_dir.as_deref(),
        session.save_label.as_deref(),
        &session.messages.search_text,
    );

    Some(SessionInfo {
        id: stem.to_string(),
        parent_id: session.parent_id,
        short_name,
        icon: icon.to_string(),
        title,
        message_count: visible_message_count,
        user_message_count,
        assistant_message_count,
        created_at: session.created_at,
        last_message_time: session.updated_at,
        last_active_at: session.last_active_at,
        working_dir: session.working_dir,
        model: session.model,
        provider_key: session.provider_key,
        is_canary: session.is_canary,
        is_debug: session.is_debug,
        saved: session.saved,
        save_label: session.save_label,
        status,
        needs_catchup,
        estimated_tokens,
        first_user_prompt: session.messages.first_user_prompt,
        messages_preview: Vec::new(),
        search_index,
        server_name: None,
        server_icon: None,
        source,
        resume_target: ResumeTarget::AlphacodeSession {
            session_id: stem.to_string(),
        },
        external_path: None,
    })
}

pub fn load_sessions() -> Result<Vec<SessionInfo>> {
    load_sessions_with(include_external_sessions())
}

/// Only AlphaCode's own sessions. Skips every external scan (Claude Code, Codex, Pi, OpenCode,
/// Cursor), for callers such as the desktop sidebar that cannot open those chats anyway.
pub fn load_native_sessions() -> Result<Vec<SessionInfo>> {
    load_sessions_with(false)
}

/// Shared native session snapshot for read-only consumers that only need to
/// traverse the cached list. This avoids cloning every session row on cache hits.
pub fn load_native_sessions_shared() -> Result<std::sync::Arc<Vec<SessionInfo>>> {
    load_sessions_shared_with(false)
}

fn load_sessions_with(want_external: bool) -> Result<Vec<SessionInfo>> {
    load_sessions_shared_with(want_external).map(|sessions| sessions.as_ref().clone())
}

fn load_sessions_shared_with(want_external: bool) -> Result<std::sync::Arc<Vec<SessionInfo>>> {
    let sessions_dir = storage::alphacode_dir()?.join("sessions");
    let scan_limit = session_scan_limit();

    let include_old_saved_sessions = include_old_saved_sessions_on_initial_load();
    let slot = usize::from(want_external);
    let generation = {
        let cache = session_list_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = &cache.slots[slot]
            && entry.sessions_dir == sessions_dir
            && entry.scan_limit == scan_limit
            && entry.include_old_saved_sessions == include_old_saved_sessions
            && entry.loaded_at.elapsed() <= SESSION_LIST_CACHE_TTL
        {
            let sessions = std::sync::Arc::clone(&entry.sessions);
            drop(cache);
            return Ok(sessions);
        }
        cache.generation
    };

    let candidates = if sessions_dir.exists() {
        // Keep startup responsive by avoiding `session_has_history` here. That helper parses
        // snapshots/journals, and `load_session_summary` below parses the same files again.
        // Instead, gather a recency-ordered candidate window cheaply from metadata and let the
        // single summary pass filter empty sessions while filling up to `scan_limit` entries.
        let mut candidates =
            collect_recent_session_candidates(&sessions_dir, session_candidate_window(scan_limit))?;
        if include_old_saved_sessions {
            let mut seen: HashSet<String> = candidates.iter().cloned().collect();
            for stem in collect_saved_session_candidates(&sessions_dir)? {
                if seen.insert(stem.clone()) {
                    candidates.push(stem);
                }
            }
        }
        candidates
    } else {
        Vec::new()
    };

    // Loading the catch-up "seen" state once (instead of per session) avoids
    // re-reading and re-parsing `catchup_seen.json` for every candidate.
    let catchup_seen = crate::catchup::CatchupSeenSnapshot::load();
    let sessions_dir_ref = &sessions_dir;
    let catchup_ref = &catchup_seen;

    let (mut sessions, external_sessions) = std::thread::scope(|scope| {
        // One handle for all five external scans (they fan out internally), so
        // the opt-out is a single branch and external work still overlaps the
        // alphacode session parsing below.
        let external_handle =
            scope.spawn(move || load_external_sessions(want_external, scan_limit));

        // Phase 1: walk the recency-ordered candidates in parallel windows until
        // we have collected `scan_limit` non-empty sessions. `boundary` marks the
        // candidate index where the serial fill would start applying the saved
        // gate, so beyond it we only keep saved sessions (Phase 2). Parsing each
        // window in parallel keeps the per-file JSON cost off the critical path.
        //
        // Windows are sized to `scan_limit`: only the final window (the one that
        // crosses `scan_limit`) can over-parse, so wasted work is bounded to a
        // single window's worth of candidates while still parallelizing widely.
        let mut sessions: Vec<SessionInfo> = Vec::new();
        // Debug/canary sessions are hidden in the default picker view. Do not let a
        // burst of self-dev or swarm workers consume the entire recency budget and
        // crowd out ordinary sessions. Keep a separate bounded debug budget so the
        // test-session toggle still has useful recent entries without making the
        // default list appear to jump from a handful of Alphacode rows straight to old
        // external transcripts.
        let mut visible_session_count = 0usize;
        let mut debug_session_count = 0usize;
        let mut boundary = candidates.len();
        let window = scan_limit.max(1);
        let mut start = 0;
        'fill: while start < candidates.len() {
            let end = (start + window).min(candidates.len());
            let batch = &candidates[start..end];
            let parsed = parallel_map_ref(batch, move |stem| {
                parse_alphacode_session_info(sessions_dir_ref, stem, catchup_ref)
            });
            for (offset, parsed_session) in parsed.into_iter().enumerate() {
                if let Some(info) = parsed_session {
                    if info.is_debug {
                        if debug_session_count < scan_limit {
                            debug_session_count += 1;
                            sessions.push(info);
                        }
                    } else {
                        visible_session_count += 1;
                        sessions.push(info);
                    }
                    if visible_session_count >= scan_limit {
                        boundary = start + offset + 1;
                        break 'fill;
                    }
                }
            }
            start = end;
        }

        // Phase 2: beyond the fill boundary the serial loader only keeps saved
        // sessions. Compute the cheap saved tail-gate across the remaining
        // candidates in parallel, then fully parse just the gate-passers.
        if boundary < candidates.len() {
            let tail = &candidates[boundary..];
            let gate_passers: Vec<String> = parallel_map_ref(tail, move |stem| {
                // A valid summary-cache entry answers the saved check
                // directly; only cache misses pay the bounded tail scans.
                if let Some(saved) = cached_summary_saved_flag(sessions_dir_ref, stem) {
                    return saved.then(|| stem.clone());
                }
                let path = sessions_dir_ref.join(format!("{stem}.json"));
                session_snapshot_or_journal_has_saved_metadata(&path).then(|| stem.clone())
            })
            .into_iter()
            .flatten()
            .collect();
            let saved_sessions = parallel_map(gate_passers, move |stem| {
                parse_alphacode_session_info(sessions_dir_ref, &stem, catchup_ref)
            });
            sessions.extend(saved_sessions.into_iter().flatten());
        }

        (sessions, external_handle.join().unwrap_or_default())
    });
    sessions.extend(external_sessions);

    sessions.sort_by(|a, b| b.last_message_time.cmp(&a.last_message_time));

    let sessions = std::sync::Arc::new(sessions);
    let entry = SessionListCacheEntry {
        loaded_at: Instant::now(),
        sessions_dir,
        scan_limit,
        include_old_saved_sessions,
        sessions: std::sync::Arc::clone(&sessions),
    };
    let mut cache = session_list_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A rename or deletion during the scan invalidates its result.
    if cache.generation == generation {
        let old = cache.slots[slot].replace(entry);
        drop(cache);
        drop(old);
    }

    Ok(sessions)
}

/// Scan every supported foreign agent CLI in parallel, or nothing at all when
/// the user opted out via `display.external_sessions` (issue #674). Returning
/// early skips the filesystem work entirely rather than filtering afterwards.
fn load_external_sessions(enabled: bool, scan_limit: usize) -> Vec<SessionInfo> {
    if !enabled {
        return Vec::new();
    }
    std::thread::scope(|scope| {
        let claude = scope.spawn(|| load_external_claude_code_sessions(scan_limit));
        let codex = scope.spawn(|| load_external_codex_sessions(scan_limit));
        let pi = scope.spawn(|| load_external_pi_sessions(scan_limit));
        let opencode = scope.spawn(|| load_external_opencode_sessions(scan_limit));
        let cursor = scope.spawn(|| load_external_cursor_sessions(scan_limit));

        let mut external = Vec::new();
        for handle in [claude, codex, pi, opencode, cursor] {
            external.extend(handle.join().unwrap_or_default());
        }
        external
    })
}

fn load_external_claude_code_sessions(scan_limit: usize) -> Vec<SessionInfo> {
    let Ok(sessions) = crate::import::list_claude_code_sessions_lazy(scan_limit) else {
        return Vec::new();
    };

    sessions
        .into_iter()
        .take(scan_limit)
        .map(|session| {
            let session_id = session.session_id;
            let created_at = session.created.unwrap_or_else(chrono::Utc::now);
            let last_message_time = session.modified.or(session.created).unwrap_or(created_at);
            let working_dir = session.project_path;
            let title = session
                .summary
                .filter(|summary| !summary.trim().is_empty())
                .unwrap_or_else(|| truncate_title_text(&session.first_prompt, 72));
            let short_name = working_dir
                .as_deref()
                .and_then(|dir| Path::new(dir).file_name())
                .and_then(|name| name.to_str())
                .map(|name| name.to_string())
                .unwrap_or_else(|| {
                    format!(
                        "claude {}",
                        crate::alphacode_core::util::truncate_str(&session_id, 8)
                    )
                });
            // Keep /resume startup focused on cheap metadata. Transcript-backed
            // search text is intentionally loaded lazily through preview loading;
            // reading tens of KiB from every external transcript can dominate the
            // initial picker load on accounts with many Claude Code sessions.
            let search_index = build_search_index(
                &format!("claude:{session_id}"),
                &short_name,
                &title,
                working_dir.as_deref(),
                None,
                &[],
            );

            SessionInfo {
                id: format!("claude:{session_id}"),
                parent_id: None,
                short_name,
                icon: "🧵".to_string(),
                title,
                message_count: session.message_count as usize,
                user_message_count: 0,
                assistant_message_count: 0,
                created_at,
                last_message_time,
                last_active_at: Some(last_message_time),
                working_dir,
                model: None,
                provider_key: Some("claude-code".to_string()),
                is_canary: false,
                is_debug: false,
                saved: false,
                save_label: None,
                status: SessionStatus::Closed,
                needs_catchup: false,
                estimated_tokens: 0,
                first_user_prompt: Some(session.first_prompt.clone()),
                messages_preview: Vec::new(),
                search_index,
                server_name: None,
                server_icon: None,
                source: SessionSource::ClaudeCode,
                resume_target: ResumeTarget::ClaudeCodeSession {
                    session_id,
                    session_path: session.full_path.clone(),
                },
                external_path: Some(session.full_path),
            }
        })
        .collect()
}

pub(super) fn load_claude_code_preview_from_path(path: &Path) -> Option<Vec<PreviewMessage>> {
    // Only parse the tail of the transcript (see `load_codex_preview_from_path`):
    // the preview shows the last ~20 messages, so reparsing multi-MB transcripts
    // on every selection change made picker navigation lag.
    let (text, truncated) = read_file_tail_text(path, EXTERNAL_PREVIEW_TAIL_BYTES)?;
    let mut preview = Vec::new();

    // If we seeked into the middle of the file, the first line is a partial
    // record; drop it. When we read the whole file the first line is a real
    // record we must keep.
    let skip = usize::from(truncated);
    for line in text.lines().skip(skip) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Boundary lines from a tail slice may be malformed; skip rather than
        // abandon the whole preview.
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let entry_type = value
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if entry_type != "user" && entry_type != "assistant" {
            continue;
        }
        let Some(message) = value.get("message") else {
            continue;
        };
        let role = message
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or(entry_type);
        let text =
            extract_text_from_value(message.get("content").unwrap_or(&serde_json::Value::Null));
        push_preview_message(&mut preview, role, text);
    }

    if preview.is_empty() {
        None
    } else {
        Some(preview)
    }
}

pub(super) fn load_claude_code_preview(session_id: &str) -> Option<Vec<PreviewMessage>> {
    let session = crate::import::list_claude_code_sessions()
        .ok()?
        .into_iter()
        .find(|session| session.session_id == session_id)?;
    load_claude_code_preview_from_path(Path::new(&session.full_path))
}

fn load_external_codex_sessions(scan_limit: usize) -> Vec<SessionInfo> {
    let Ok(root) = crate::storage::user_home_path(".codex/sessions") else {
        return Vec::new();
    };
    if !root.exists() {
        return Vec::new();
    }

    let paths = collect_recent_files_recursive(&root, "jsonl", scan_limit);
    parallel_map(paths, |path| load_codex_session_stub(&path).ok().flatten())
        .into_iter()
        .flatten()
        .collect()
}

fn load_codex_session_stub(path: &Path) -> Result<Option<SessionInfo>> {
    let file = File::open(path)?;
    let mut lines = BufReader::new(file).lines();
    let Some(first_line) = lines.next() else {
        return Ok(None);
    };
    let header: serde_json::Value = serde_json::from_str(&first_line?)?;
    let meta = if header.get("type").and_then(|v| v.as_str()) == Some("session_meta") {
        header.get("payload").unwrap_or(&header)
    } else {
        &header
    };
    let session_id = meta
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if session_id.is_empty() {
        return Ok(None);
    }

    let created_at = parse_timestamp_value(meta.get("timestamp"))
        .or_else(|| parse_timestamp_value(header.get("timestamp")))
        .unwrap_or_else(chrono::Utc::now);
    let last_message_time = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(chrono::DateTime::<chrono::Utc>::from)
        .unwrap_or(created_at);
    let working_dir = meta
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let short_name = format!(
        "codex {}",
        crate::alphacode_core::util::truncate_str(&session_id, 8)
    );
    let title = format!(
        "Codex session {}",
        crate::alphacode_core::util::truncate_str(&session_id, 8)
    );
    let search_index = build_search_index(
        &format!("codex:{session_id}"),
        &short_name,
        &title,
        working_dir.as_deref(),
        None,
        &[],
    );

    Ok(Some(SessionInfo {
        id: format!("codex:{session_id}"),
        parent_id: None,
        short_name,
        icon: "💾".to_string(),
        title,
        message_count: 0,
        user_message_count: 0,
        assistant_message_count: 0,
        created_at,
        last_message_time,
        last_active_at: Some(last_message_time),
        working_dir,
        model: None,
        provider_key: Some("openai-codex".to_string()),
        is_canary: false,
        is_debug: false,
        saved: false,
        save_label: None,
        status: SessionStatus::Closed,
        needs_catchup: false,
        estimated_tokens: 0,
        first_user_prompt: None,
        messages_preview: Vec::new(),
        search_index,
        server_name: None,
        server_icon: None,
        source: SessionSource::Codex,
        resume_target: ResumeTarget::CodexSession {
            session_id,
            session_path: path.to_string_lossy().to_string(),
        },
        external_path: Some(path.to_string_lossy().to_string()),
    }))
}

fn find_codex_session_file(session_id: &str) -> Option<PathBuf> {
    let root = crate::storage::user_home_path(".codex/sessions").ok()?;
    if !root.exists() {
        return None;
    }

    for path in collect_files_recursive(&root, "jsonl") {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut lines = BufReader::new(file).lines();
        let Some(Ok(first_line)) = lines.next() else {
            continue;
        };
        let Ok(header) = serde_json::from_str::<serde_json::Value>(&first_line) else {
            continue;
        };
        let meta = if header.get("type").and_then(|v| v.as_str()) == Some("session_meta") {
            header.get("payload").unwrap_or(&header)
        } else {
            &header
        };
        if meta.get("id").and_then(|v| v.as_str()) == Some(session_id) {
            return Some(path);
        }
    }
    None
}

pub(super) fn load_codex_preview_from_path(path: &Path) -> Option<Vec<PreviewMessage>> {
    // Only parse the tail of the transcript: the preview shows the last ~20
    // messages, and these rollout files can be tens of MB, so reading the whole
    // file on every selection change made picker navigation lag.
    let (text, _truncated) = read_file_tail_text(path, EXTERNAL_PREVIEW_TAIL_BYTES)?;
    let mut preview = Vec::new();

    // When we read from the start we skip the first line (the `session_meta`
    // record). When we read a tail slice the first line is almost certainly a
    // partial record, so we drop it either way.
    for line in text.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // A tail slice can yield malformed JSON on its boundary lines; skip
        // those instead of bailing out of the whole preview.
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let line_type = value
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let (role, content_value) = if line_type == "message" {
            let role = value.get("role").and_then(|v| v.as_str())?;
            (
                role,
                value.get("content").unwrap_or(&serde_json::Value::Null),
            )
        } else if line_type == "response_item" {
            let payload = value.get("payload")?;
            if payload.get("type").and_then(|v| v.as_str()) != Some("message") {
                continue;
            }
            let role = payload.get("role").and_then(|v| v.as_str())?;
            (
                role,
                payload.get("content").unwrap_or(&serde_json::Value::Null),
            )
        } else {
            continue;
        };
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = extract_block_text_from_value(content_value);
        push_preview_message(&mut preview, role, text);
    }

    if preview.is_empty() {
        None
    } else {
        Some(preview)
    }
}

pub(super) fn load_codex_preview(session_id: &str) -> Option<Vec<PreviewMessage>> {
    let path = find_codex_session_file(session_id)?;
    load_codex_preview_from_path(&path)
}

pub(super) fn load_pi_preview_from_path(path: &Path) -> Option<Vec<PreviewMessage>> {
    // Tail-bounded like the other external previews: the picker shows the
    // last ~20 messages, so parsing the whole transcript (and deriving
    // counts/title/search text that the preview then discarded) on every
    // selection change made navigation lag on long sessions.
    let (text, truncated) = read_file_tail_text(path, EXTERNAL_PREVIEW_TAIL_BYTES)?;
    let mut preview = Vec::new();
    // Drop the first line when it is a partial record from the tail seek;
    // when reading from the start it is the session header, which the
    // `type == "message"` check below skips anyway.
    let skip = usize::from(truncated);
    for line in text.lines().skip(skip) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if value.get("type").and_then(|v| v.as_str()) != Some("message") {
            continue;
        }
        let Some(message) = value.get("message") else {
            continue;
        };
        let role = message
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let text =
            extract_text_from_value(message.get("content").unwrap_or(&serde_json::Value::Null));
        push_preview_message(&mut preview, role, text);
    }
    (!preview.is_empty()).then_some(preview)
}

fn load_external_pi_sessions(scan_limit: usize) -> Vec<SessionInfo> {
    let Ok(root) = crate::storage::user_home_path(".pi/agent/sessions") else {
        return Vec::new();
    };
    if !root.exists() {
        return Vec::new();
    }

    let paths = collect_recent_files_recursive(&root, "jsonl", scan_limit);
    parallel_map(paths, |path| load_pi_session_stub(&path).ok().flatten())
        .into_iter()
        .flatten()
        .collect()
}

fn load_pi_session_stub(path: &Path) -> Result<Option<SessionInfo>> {
    let file = File::open(path)?;
    let mut lines = BufReader::new(file).lines();
    let Some(first_line) = lines.next() else {
        return Ok(None);
    };
    let header: serde_json::Value = serde_json::from_str(&first_line?)?;
    if header.get("type").and_then(|v| v.as_str()) != Some("session") {
        return Ok(None);
    }

    let session_id = header
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if session_id.is_empty() {
        return Ok(None);
    }

    let created_at = header
        .get("timestamp")
        .and_then(|v| v.as_str())
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .unwrap_or_else(chrono::Utc::now);
    let last_message_time = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(chrono::DateTime::<chrono::Utc>::from)
        .unwrap_or(created_at);
    let working_dir = header
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let short_name = format!(
        "pi {}",
        crate::alphacode_core::util::truncate_str(&session_id, 8)
    );
    let title = format!(
        "Pi session {}",
        crate::alphacode_core::util::truncate_str(&session_id, 8)
    );
    let search_index = build_search_index(
        &format!("pi:{session_id}"),
        &short_name,
        &title,
        working_dir.as_deref(),
        None,
        &[],
    );

    Ok(Some(SessionInfo {
        id: format!("pi:{session_id}"),
        parent_id: None,
        short_name,
        icon: "π".to_string(),
        title,
        message_count: 0,
        user_message_count: 0,
        assistant_message_count: 0,
        created_at,
        last_message_time,
        last_active_at: Some(last_message_time),
        working_dir,
        model: None,
        provider_key: Some("pi".to_string()),
        is_canary: false,
        is_debug: false,
        saved: false,
        save_label: None,
        status: SessionStatus::Closed,
        needs_catchup: false,
        estimated_tokens: 0,
        first_user_prompt: None,
        messages_preview: Vec::new(),
        search_index,
        server_name: None,
        server_icon: None,
        source: SessionSource::Pi,
        resume_target: ResumeTarget::PiSession {
            session_path: path.to_string_lossy().to_string(),
        },
        external_path: Some(path.to_string_lossy().to_string()),
    }))
}

fn load_external_opencode_sessions(scan_limit: usize) -> Vec<SessionInfo> {
    let Ok(root) = crate::storage::user_home_path(".local/share/opencode/storage/session") else {
        return Vec::new();
    };
    if !root.exists() {
        return Vec::new();
    }

    let paths = collect_recent_files_recursive(&root, "json", scan_limit);
    parallel_map(paths, |path| {
        load_opencode_session_stub(&path).ok().flatten()
    })
    .into_iter()
    .flatten()
    .collect()
}

pub(super) fn load_opencode_preview_from_path(path: &Path) -> Option<Vec<PreviewMessage>> {
    // The previous implementation read every message file and every part
    // file for the session, then kept 20 preview rows. Message files are
    // visited newest-first (collect_files_recursive order) and
    // push_preview_message keeps the last 20 pushed, so the rows shown are
    // the 20 oldest non-empty messages in newest-first order. Scanning the
    // same order in reverse and stopping at 20 non-empty messages yields
    // exactly those rows while reading only a bounded prefix.
    let header = load_opencode_session_header(path).ok()?;
    let session_id = header
        .id
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())?;
    let messages_root = crate::storage::user_home_path(format!(
        ".local/share/opencode/storage/message/{}",
        session_id
    ))
    .ok()?;
    let parts_base = crate::storage::user_home_path(".local/share/opencode/storage/part").ok()?;
    if !messages_root.exists() {
        return None;
    }
    let mut oldest_first: Vec<PreviewMessage> = Vec::new();
    for msg_path in collect_files_recursive(&messages_root, "json")
        .into_iter()
        .rev()
    {
        if oldest_first.len() >= 20 {
            break;
        }
        let Ok(file) = File::open(&msg_path) else {
            continue;
        };
        let Ok(msg) = serde_json::from_reader::<_, OpenCodeMessageHeader>(BufReader::new(file))
        else {
            continue;
        };
        let role = msg
            .role
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        // Modern storage keeps body text in part files keyed by message id;
        // fall back to the legacy inline summary.
        let text = msg
            .id
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .map(|id| extract_opencode_part_preview(&parts_base, id))
            .filter(|text| !text.trim().is_empty())
            .or_else(|| msg.summary.as_ref().map(extract_text_from_value))
            .unwrap_or_default();
        push_preview_message(&mut oldest_first, role, text);
    }
    oldest_first.reverse();
    (!oldest_first.is_empty()).then_some(oldest_first)
}

#[derive(Deserialize)]
struct OpenCodeSessionTime {
    created: Option<serde_json::Value>,
    updated: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct OpenCodeSessionHeader {
    id: Option<serde_json::Value>,
    time: Option<OpenCodeSessionTime>,
    directory: Option<serde_json::Value>,
    title: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct OpenCodeMessageHeader {
    id: Option<serde_json::Value>,
    role: Option<serde_json::Value>,
    summary: Option<serde_json::Value>,
}

fn load_opencode_session_header(path: &Path) -> Result<OpenCodeSessionHeader> {
    Ok(serde_json::from_reader(BufReader::new(File::open(path)?))?)
}

fn load_opencode_session_stub(path: &Path) -> Result<Option<SessionInfo>> {
    let header = load_opencode_session_header(path)?;
    let session_id = header
        .id
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    if session_id.is_empty() {
        return Ok(None);
    }

    let created_at = header
        .time
        .as_ref()
        .and_then(|time| time.created.as_ref())
        .and_then(serde_json::Value::as_i64)
        .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
        .unwrap_or_else(chrono::Utc::now);
    let last_message_time = header
        .time
        .as_ref()
        .and_then(|time| time.updated.as_ref())
        .and_then(serde_json::Value::as_i64)
        .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
        .unwrap_or(created_at);
    let working_dir = header
        .directory
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let short_name = format!(
        "opencode {}",
        crate::alphacode_core::util::truncate_str(&session_id, 8)
    );
    let title = header
        .title
        .as_ref()
        .and_then(serde_json::Value::as_str)
        .map(|title| truncate_title_text(title, 72))
        .unwrap_or_else(|| {
            format!(
                "OpenCode session {}",
                crate::alphacode_core::util::truncate_str(&session_id, 8)
            )
        });
    let search_index = build_search_index(
        &format!("opencode:{session_id}"),
        &short_name,
        &title,
        working_dir.as_deref(),
        None,
        &[],
    );

    Ok(Some(SessionInfo {
        id: format!("opencode:{session_id}"),
        parent_id: None,
        short_name,
        icon: "◌".to_string(),
        title,
        message_count: 0,
        user_message_count: 0,
        assistant_message_count: 0,
        created_at,
        last_message_time,
        last_active_at: Some(last_message_time),
        working_dir,
        model: None,
        provider_key: Some("opencode".to_string()),
        is_canary: false,
        is_debug: false,
        saved: false,
        save_label: None,
        status: SessionStatus::Closed,
        needs_catchup: false,
        estimated_tokens: 0,
        first_user_prompt: None,
        messages_preview: Vec::new(),
        search_index,
        server_name: None,
        server_icon: None,
        source: SessionSource::OpenCode,
        resume_target: ResumeTarget::OpenCodeSession {
            session_id,
            session_path: path.to_string_lossy().to_string(),
        },
        external_path: Some(path.to_string_lossy().to_string()),
    }))
}

fn load_external_cursor_sessions(scan_limit: usize) -> Vec<SessionInfo> {
    let Ok(root) = crate::storage::user_home_path(".cursor/projects") else {
        return Vec::new();
    };
    if !root.exists() {
        return Vec::new();
    }

    let paths = collect_recent_files_recursive(&root, "jsonl", scan_limit);
    parallel_map(paths, |path| load_cursor_session_stub(&path).ok().flatten())
        .into_iter()
        .flatten()
        .collect()
}

pub(super) fn load_cursor_preview_from_path(path: &Path) -> Option<Vec<PreviewMessage>> {
    // Only parse the tail of the transcript like the other external CLIs: the
    // preview shows the last ~20 messages, so reparsing large transcripts on
    // every selection change would make picker navigation lag.
    let (text, truncated) = read_file_tail_text(path, EXTERNAL_PREVIEW_TAIL_BYTES)?;
    let mut preview = Vec::new();
    let skip = usize::from(truncated);
    for line in text.lines().skip(skip) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let role = match value
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
        {
            "user" | "human" => "user",
            "assistant" | "model" => "assistant",
            _ => continue,
        };
        let content = value
            .get("message")
            .and_then(|message| message.get("content"))
            .or_else(|| value.get("content"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let text = crate::import::extract_external_text_from_json_value(&content, false);
        push_preview_message(&mut preview, role, text);
    }
    if preview.is_empty() {
        None
    } else {
        Some(preview)
    }
}

fn load_cursor_session_stub(path: &Path) -> Result<Option<SessionInfo>> {
    // Cursor nests subagent runs under `agent-transcripts/<parent>/subagents/`.
    // Those are not independently resumable, so skip them in the resume list.
    if crate::import::is_cursor_subagent_transcript(path) {
        return Ok(None);
    }
    // Cursor transcripts have no header line: the session id is the file stem
    // (a UUID) and metadata is enriched from the path / file mtime.
    let session_id = crate::import::cursor_session_id_from_path(path);
    if session_id.is_empty() {
        return Ok(None);
    }

    // A transcript counts as resumable only if it has at least one visible
    // user/assistant message; otherwise skip it (mirrors the other CLIs).
    let mut first_user_text: Option<String> = None;
    let mut has_message = false;
    let file = File::open(path)?;
    for line in BufReader::new(file).lines().map_while(|line| line.ok()) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let role = match value
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
        {
            "user" | "human" => "user",
            "assistant" | "model" => "assistant",
            _ => continue,
        };
        let content = value
            .get("message")
            .and_then(|message| message.get("content"))
            .or_else(|| value.get("content"))
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let text = crate::import::extract_external_text_from_json_value(&content, false);
        if text.trim().is_empty() {
            continue;
        }
        has_message = true;
        if first_user_text.is_none() && role == "user" {
            first_user_text = Some(text);
        }
        // The stub only needs "has a visible message" plus the first user
        // text for the title. Once both are known (the common case: the
        // first record), scanning the rest of a multi-MB transcript on every
        // refresh bought nothing. Files with no user text still scan fully,
        // exactly as before.
        if first_user_text.is_some() {
            break;
        }
    }
    if !has_message {
        return Ok(None);
    }

    let last_message_time = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map(chrono::DateTime::<chrono::Utc>::from)
        .unwrap_or_else(|_| chrono::Utc::now());
    let created_at = last_message_time;
    let working_dir = crate::import::cursor_cwd_from_transcript_path(path);
    let short_name = working_dir
        .as_deref()
        .and_then(|dir| Path::new(dir).file_name())
        .and_then(|name| name.to_str())
        .map(|name| name.to_string())
        .unwrap_or_else(|| {
            format!(
                "cursor {}",
                crate::alphacode_core::util::truncate_str(&session_id, 8)
            )
        });
    let title = first_user_text
        .as_deref()
        .map(|text| truncate_title_text(text, 72))
        .unwrap_or_else(|| {
            format!(
                "Cursor session {}",
                crate::alphacode_core::util::truncate_str(&session_id, 8)
            )
        });
    let search_index = build_search_index(
        &format!("cursor:{session_id}"),
        &short_name,
        &title,
        working_dir.as_deref(),
        None,
        &[],
    );

    Ok(Some(SessionInfo {
        id: format!("cursor:{session_id}"),
        parent_id: None,
        short_name,
        icon: "▮".to_string(),
        title,
        message_count: 0,
        user_message_count: 0,
        assistant_message_count: 0,
        created_at,
        last_message_time,
        last_active_at: Some(last_message_time),
        working_dir,
        model: None,
        provider_key: Some("cursor".to_string()),
        is_canary: false,
        is_debug: false,
        saved: false,
        save_label: None,
        status: SessionStatus::Closed,
        needs_catchup: false,
        estimated_tokens: 0,
        first_user_prompt: first_user_text,
        messages_preview: Vec::new(),
        search_index,
        server_name: None,
        server_icon: None,
        source: SessionSource::Cursor,
        resume_target: ResumeTarget::CursorSession {
            session_id,
            session_path: path.to_string_lossy().to_string(),
        },
        external_path: Some(path.to_string_lossy().to_string()),
    }))
}

pub fn load_servers() -> Vec<ServerInfo> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| {
            handle.block_on(async { registry::list_servers().await.unwrap_or_default() })
        })
    } else {
        tokio::runtime::Runtime::new()
            .map(|rt| rt.block_on(async { registry::list_servers().await.unwrap_or_default() }))
            .unwrap_or_default()
    }
}

pub fn load_sessions_grouped() -> Result<(Vec<ServerGroup>, Vec<SessionInfo>)> {
    let sessions_dir = storage::alphacode_dir()?.join("sessions");
    let scan_limit = session_scan_limit();
    let all_sessions = load_sessions()?;
    let servers = load_servers();

    let mut session_to_server: HashMap<&str, &ServerInfo> = HashMap::new();
    for server in &servers {
        for session_name in &server.sessions {
            session_to_server.insert(session_name.as_str(), server);
        }
    }

    let mut server_sessions: HashMap<&str, Vec<SessionInfo>> = HashMap::new();
    let mut orphan_sessions: Vec<SessionInfo> = Vec::new();

    for mut session in all_sessions {
        if let Some(server) = session_to_server.get(session.short_name.as_str()) {
            session.server_name = Some(server.name.clone());
            session.server_icon = Some(server.icon.clone());
            server_sessions
                .entry(server.name.as_str())
                .or_default()
                .push(session);
        } else {
            orphan_sessions.push(session);
        }
    }

    let mut groups: Vec<ServerGroup> = servers
        .iter()
        .map(|server| {
            let sessions = server_sessions
                .remove(server.name.as_str())
                .unwrap_or_default();
            ServerGroup {
                name: server.name.clone(),
                icon: server.icon.clone(),
                version: server.version.clone(),
                git_hash: server.git_hash.clone(),
                is_running: true,
                sessions,
            }
        })
        .collect();

    groups.sort_by_cached_key(|group| {
        Reverse(
            group
                .sessions
                .iter()
                .map(|session| session.last_message_time)
                .max(),
        )
    });

    write_grouped_session_list_disk_cache(&sessions_dir, scan_limit, &groups, &orphan_sessions);

    Ok((groups, orphan_sessions))
}

#[cfg(test)]
mod summary_cache_tests {
    use super::*;

    #[test]
    fn summary_cache_serves_unchanged_sessions_and_invalidates_on_change() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().expect("tempdir");
        let prev_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        let sessions_dir = temp.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
        let stem = "session_cachetest_1";
        let body_v1 = "{\"id\":\"session_cachetest_1\",\"created_at\":\"2026-01-01T00:00:00Z\",\"updated_at\":\"2026-01-02T00:00:00Z\",\"messages\":[{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"hello cache\"}]}]}";
        let path = sessions_dir.join(format!("{stem}.json"));
        std::fs::write(&path, body_v1).expect("write session file");
        let catchup = crate::catchup::CatchupSeenSnapshot::load();

        let first =
            parse_alphacode_session_info(&sessions_dir, stem, &catchup).expect("first parse");
        assert_eq!(first.message_count, 1);
        assert_eq!(first.first_user_prompt.as_deref(), Some("hello cache"));
        assert!(
            summary_cache_entry_path(&sessions_dir, stem)
                .expect("cache path")
                .exists(),
            "first parse writes the summary cache entry"
        );

        // Same length, different content, original mtime restored: the
        // fingerprint still matches, so the cached summary must be served —
        // proving the second call did not re-read the transcript.
        let original_mtime = std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        let body_v2 = body_v1.replace("hello cache", "hello CACHE");
        assert_eq!(body_v1.len(), body_v2.len());
        std::fs::write(&path, &body_v2).expect("rewrite session file");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open session file");
        file.set_modified(original_mtime).expect("restore mtime");
        drop(file);

        let second =
            parse_alphacode_session_info(&sessions_dir, stem, &catchup).expect("cached parse");
        assert_eq!(second.first_user_prompt.as_deref(), Some("hello cache"));

        // A journal append changes the fingerprint: the summary is
        // re-derived and now counts the appended message.
        let journal_path = session::session_journal_path_from_snapshot(&path);
        std::fs::write(
            &journal_path,
            "{\"meta\":{\"updated_at\":\"2026-01-03T00:00:00Z\"},\"append_messages\":[{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"reply\"}]}]}\n",
        )
        .expect("write journal");

        let third = parse_alphacode_session_info(&sessions_dir, stem, &catchup)
            .expect("reparse after journal append");
        assert_eq!(third.message_count, 2);

        match prev_home {
            Some(prev) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
        }
    }

    #[test]
    fn saved_flag_projection_reads_cached_entry() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().expect("tempdir");
        let prev_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

        let sessions_dir = temp.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
        let stem = "session_savedflag_1";
        let body = "{\"id\":\"session_savedflag_1\",\"created_at\":\"2026-01-01T00:00:00Z\",\"updated_at\":\"2026-01-02T00:00:00Z\",\"saved\":true,\"messages\":[{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"keep me\"}]}]}";
        std::fs::write(sessions_dir.join(format!("{stem}.json")), body).expect("write session");
        let catchup = crate::catchup::CatchupSeenSnapshot::load();
        let info = parse_alphacode_session_info(&sessions_dir, stem, &catchup).expect("parse");
        assert!(info.saved);
        assert_eq!(cached_summary_saved_flag(&sessions_dir, stem), Some(true));
        assert_eq!(
            cached_summary_saved_flag(&sessions_dir, "session_missing_1"),
            None
        );

        match prev_home {
            Some(prev) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
        }
    }

    #[test]
    fn cursor_stub_title_comes_from_first_user_message() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp
            .path()
            .join("11111111-2222-3333-4444-555555555555.jsonl");
        let mut body = String::from(
            "{\"role\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"hi\"}]}}\n",
        );
        body.push_str(
            "{\"role\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"fix the picker lag\"}]}}\n",
        );
        // Trailing records must not change the stub; the early exit also
        // means they are never parsed.
        for _ in 0..100 {
            body.push_str("{not json\n");
        }
        std::fs::write(&path, body).expect("write transcript");
        let info = load_cursor_session_stub(&path)
            .expect("stub load")
            .expect("stub present");
        assert_eq!(info.title, "fix the picker lag");
        assert_eq!(
            info.first_user_prompt.as_deref(),
            Some("fix the picker lag")
        );
    }

    #[test]
    fn pi_preview_keeps_last_twenty_messages() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("pi-session.jsonl");
        let mut body = String::from(
            "{\"type\":\"session\",\"id\":\"pi1\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n",
        );
        for i in 0..30 {
            body.push_str(&format!(
                "{{\"type\":\"message\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"text\",\"text\":\"msg {i}\"}}]}}}}\n"
            ));
        }
        std::fs::write(&path, body).expect("write transcript");
        let preview = load_pi_preview_from_path(&path).expect("preview");
        assert_eq!(preview.len(), 20);
        assert_eq!(preview.first().map(|m| m.content.as_str()), Some("msg 10"));
        assert_eq!(preview.last().map(|m| m.content.as_str()), Some("msg 29"));
    }

    #[test]
    fn recent_files_recursive_keeps_newest_within_limit() {
        let temp = tempfile::tempdir().expect("tempdir");
        let nested = temp.path().join("a/b");
        std::fs::create_dir_all(&nested).expect("nested dir");
        for i in 0..10 {
            let dir = if i % 2 == 0 { temp.path() } else { &nested };
            let path = dir.join(format!("f{i}.jsonl"));
            std::fs::write(&path, "x").expect("write file");
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .expect("open file");
            file.set_modified(
                std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + i as u64),
            )
            .expect("set mtime");
        }
        std::fs::write(temp.path().join("ignore.txt"), "x").expect("write txt");
        let recent = collect_recent_files_recursive(temp.path(), "jsonl", 3);
        let names: Vec<String> = recent
            .iter()
            .map(|path| {
                path.file_name()
                    .expect("file name")
                    .to_string_lossy()
                    .to_string()
            })
            .collect();
        assert_eq!(names, vec!["f9.jsonl", "f8.jsonl", "f7.jsonl"]);
    }
}
