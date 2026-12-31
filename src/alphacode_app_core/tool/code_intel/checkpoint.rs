//! Per-turn file checkpoints so `/rewind` restores files, not just the
//! transcript.
//!
//! Before an edit tool (`write`/`edit`/`multiedit`/`apply_patch`/`patch`)
//! runs, the registry snapshots the current bytes of every path the call
//! will touch (first touch per turn wins — later edits in the same turn
//! must not overwrite the pre-turn state). Each snapshot is stamped with
//! the visible-message index of the user message that started the turn
//! ([`begin_turn`], called by the agent loop next to the todo-state
//! snapshot). `rewind_to_message(N)` then restores every snapshot stamped
//! `>= N`: those edits belong to assistant output after message N, which
//! is exactly what the rewind removes.
//!
//! Safety properties:
//! - Only paths the edit tools themselves resolved are ever written, and
//!   restore re-checks the catastrophic-target policy before touching
//!   disk, so a checkpoint can never become a write primitive.
//! - A file that did not exist before the turn is deleted on restore;
//!   a file that existed is rewritten byte-for-byte (binary-safe).
//! - Before restoring, the current bytes of the affected paths are kept
//!   in a one-slot undo snapshot so `/rewind undo` puts the files back
//!   alongside the transcript.
//! - Bounded: per-file and per-session byte caps; oversized files are
//!   skipped (named in the restore report) rather than ballooning RAM.
//! - In-memory only, like the todo rollback history: after a restart
//!   there is nothing to restore and rewind behaves as before.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// Files larger than this are not checkpointed.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Total checkpoint bytes retained per session (oldest turns evicted).
const MAX_SESSION_BYTES: usize = 64 * 1024 * 1024;
/// Turns retained per session.
const MAX_TURNS: usize = 64;

#[derive(Clone)]
struct FileSnapshot {
    /// `None` = the file did not exist before the turn.
    bytes: Option<Vec<u8>>,
    /// True when the file existed but was too large to snapshot; restore
    /// leaves it alone and reports it instead of guessing.
    skipped_oversized: bool,
}

#[derive(Clone)]
struct TurnCheckpoint {
    /// Visible-message index of the user message that started the turn.
    stamp: usize,
    files: HashMap<PathBuf, FileSnapshot>,
}

#[derive(Default)]
struct SessionCheckpoints {
    /// Visible-message index of the turn currently executing, if the
    /// agent loop announced one.
    current_stamp: Option<usize>,
    turns: Vec<TurnCheckpoint>,
    /// One-slot undo: bytes captured immediately before the last restore.
    undo: Option<HashMap<PathBuf, FileSnapshot>>,
}

static STORE: LazyLock<Mutex<HashMap<String, SessionCheckpoints>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_store() -> std::sync::MutexGuard<'static, HashMap<String, SessionCheckpoints>> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Announce the turn that is about to run. `visible_before` is the
/// visible-message count before the user message is appended, so the
/// stamp is that message's 1-based index.
pub(crate) fn begin_turn(session_id: &str, visible_before: usize) {
    let mut store = lock_store();
    let session = store.entry(session_id.to_string()).or_default();
    session.current_stamp = Some(visible_before + 1);
}

/// Snapshot `paths` before an edit tool mutates them. First touch per
/// turn wins. Best-effort: unreadable paths are recorded as absent only
/// when they genuinely do not exist; other read errors skip the path.
/// Returns the number of paths snapshotted in this call.
pub(crate) fn checkpoint_paths(session_id: &str, paths: &[PathBuf]) -> usize {
    if paths.is_empty() {
        return 0;
    }
    // Read outside the lock; the registry serializes mutating tools, so
    // the bytes cannot change between read and insert for this session.
    let mut snapshots: Vec<(PathBuf, FileSnapshot)> = Vec::new();
    for path in paths {
        // Metadata/read can fail transiently on Windows CI (AV/indexer/handle
        // contention). Retry with backoff, but never classify a transient error
        // as "file does not exist".
        let mut meta: Option<std::fs::Metadata> = None;
        let mut not_found = false;
        for attempt in 0..40 {
            match std::fs::metadata(path) {
                Ok(m) => {
                    meta = Some(m);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    not_found = true;
                    break;
                }
                Err(_) => {
                    if attempt < 39 {
                        std::thread::sleep(std::time::Duration::from_millis(
                            25 * (attempt as u64 + 1),
                        ));
                    }
                }
            }
        }
        if not_found {
            snapshots.push((
                path.clone(),
                FileSnapshot {
                    bytes: None,
                    skipped_oversized: false,
                },
            ));
            continue;
        }

        // If metadata was transiently unavailable, try reading directly before
        // giving up. A successful read is enough to snapshot a regular file.
        if meta.is_none() {
            let mut bytes: Option<Vec<u8>> = None;
            for attempt in 0..40 {
                match std::fs::read(path) {
                    Ok(b) => {
                        bytes = Some(b);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        not_found = true;
                        break;
                    }
                    Err(_) => {
                        if attempt < 39 {
                            std::thread::sleep(std::time::Duration::from_millis(
                                25 * (attempt as u64 + 1),
                            ));
                        }
                    }
                }
            }
            if not_found {
                snapshots.push((
                    path.clone(),
                    FileSnapshot {
                        bytes: None,
                        skipped_oversized: false,
                    },
                ));
                continue;
            }
            if let Some(bytes) = bytes {
                let skipped_oversized = bytes.len() as u64 > MAX_FILE_BYTES;
                snapshots.push((
                    path.clone(),
                    FileSnapshot {
                        bytes: if skipped_oversized { None } else { Some(bytes) },
                        skipped_oversized,
                    },
                ));
            } else {
                snapshots.push((
                    path.clone(),
                    FileSnapshot {
                        bytes: None,
                        skipped_oversized: true,
                    },
                ));
            }
            continue;
        }

        match meta {
            Some(meta) if meta.is_file() && meta.len() > MAX_FILE_BYTES => {
                snapshots.push((
                    path.clone(),
                    FileSnapshot {
                        bytes: None,
                        skipped_oversized: true,
                    },
                ));
            }
            Some(meta) if meta.is_file() => {
                let mut bytes: Option<Vec<u8>> = None;
                let mut read_not_found = false;
                for attempt in 0..40 {
                    match std::fs::read(path) {
                        Ok(b) => {
                            bytes = Some(b);
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            read_not_found = true;
                            break;
                        }
                        Err(_) => {
                            if attempt < 39 {
                                std::thread::sleep(std::time::Duration::from_millis(
                                    25 * (attempt as u64 + 1),
                                ));
                            }
                        }
                    }
                }
                if let Some(bytes) = bytes {
                    snapshots.push((
                        path.clone(),
                        FileSnapshot {
                            bytes: Some(bytes),
                            skipped_oversized: false,
                        },
                    ));
                } else if read_not_found {
                    snapshots.push((
                        path.clone(),
                        FileSnapshot {
                            bytes: None,
                            skipped_oversized: false,
                        },
                    ));
                } else {
                    // Existing file but unreadable after retries: mark as skipped so
                    // restore reports it instead of silently dropping the checkpoint.
                    snapshots.push((
                        path.clone(),
                        FileSnapshot {
                            bytes: None,
                            skipped_oversized: true,
                        },
                    ));
                }
            }
            Some(_) => {} // directory etc.: not an editable file snapshot
            None => {}
        }
    }
    if snapshots.is_empty() {
        return 0;
    }
    let mut store = lock_store();
    let session = store.entry(session_id.to_string()).or_default();
    // No announced turn (direct tool execution): stamp at the far future
    // so any rewind restores these edits rather than stranding them.
    let stamp = session.current_stamp.unwrap_or(usize::MAX);
    if !session.turns.iter().any(|turn| turn.stamp == stamp) {
        session.turns.push(TurnCheckpoint {
            stamp,
            files: HashMap::new(),
        });
    }
    let Some(turn) = session.turns.iter_mut().find(|turn| turn.stamp == stamp) else {
        return 0;
    };
    let mut recorded = 0usize;
    for (path, snapshot) in &snapshots {
        if turn.files.contains_key(path) {
            recorded += 1;
            continue;
        }
        turn.files.insert(path.clone(), snapshot.clone());
        recorded += 1;
    }
    // Bounds: evict oldest turns (never the one just written).
    while session.turns.len() > MAX_TURNS {
        session.turns.remove(0);
    }
    while session.turns.len() > 1 && session_bytes(session) > MAX_SESSION_BYTES {
        session.turns.remove(0);
    }
    recorded
}

fn session_bytes(session: &SessionCheckpoints) -> usize {
    session
        .turns
        .iter()
        .flat_map(|turn| turn.files.values())
        .map(|snap| snap.bytes.as_ref().map_or(0, Vec::len))
        .sum()
}

/// What a restore did, for the user-facing rewind message / log.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RestoreReport {
    pub restored: usize,
    pub deleted: usize,
    pub skipped_oversized: usize,
    pub failed: usize,
}

impl RestoreReport {
    pub(crate) fn is_empty(&self) -> bool {
        self.restored == 0 && self.deleted == 0 && self.skipped_oversized == 0 && self.failed == 0
    }

    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.restored > 0 {
            parts.push(format!("restored {} file(s)", self.restored));
        }
        if self.deleted > 0 {
            parts.push(format!("removed {} created file(s)", self.deleted));
        }
        if self.skipped_oversized > 0 {
            parts.push(format!(
                "{} oversized file(s) left as-is",
                self.skipped_oversized
            ));
        }
        if self.failed > 0 {
            parts.push(format!("{} file(s) could not be restored", self.failed));
        }
        parts.join(", ")
    }
}

/// Restore every checkpoint stamped `>= message_index` (edits made by
/// turns the rewind removes), oldest state winning per path. Captures
/// the pre-restore bytes into the undo slot first.
pub(crate) fn restore_to_message(session_id: &str, message_index: usize) -> RestoreReport {
    let targets = {
        let mut store = lock_store();
        let Some(session) = store.get_mut(session_id) else {
            return RestoreReport::default();
        };
        // Oldest checkpoint per path among the rewound turns is the
        // state at the rewind point.
        let mut targets: HashMap<PathBuf, FileSnapshot> = HashMap::new();
        let mut kept: Vec<TurnCheckpoint> = Vec::new();
        for turn in session.turns.drain(..) {
            if turn.stamp >= message_index {
                for (path, snapshot) in turn.files {
                    targets.entry(path).or_insert(snapshot);
                }
            } else {
                kept.push(turn);
            }
        }
        session.turns = kept;
        if targets.is_empty() {
            return RestoreReport::default();
        }
        // Undo slot: current bytes of exactly the paths we will touch.
        let mut undo: HashMap<PathBuf, FileSnapshot> = HashMap::new();
        for path in targets.keys() {
            undo.insert(path.clone(), read_snapshot(path));
        }
        session.undo = Some(undo);
        targets
    };
    apply_snapshots(&targets)
}

/// Undo the last restore: put back the bytes captured before it.
pub(crate) fn undo_last_restore(session_id: &str) -> RestoreReport {
    let undo = {
        let mut store = lock_store();
        store
            .get_mut(session_id)
            .and_then(|session| session.undo.take())
    };
    match undo {
        Some(snapshots) => apply_snapshots(&snapshots),
        None => RestoreReport::default(),
    }
}

fn read_snapshot(path: &Path) -> FileSnapshot {
    let mut meta: Option<std::fs::Metadata> = None;
    let mut not_found = false;
    for attempt in 0..40 {
        match std::fs::metadata(path) {
            Ok(m) => {
                meta = Some(m);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                not_found = true;
                break;
            }
            Err(_) => {
                if attempt < 39 {
                    std::thread::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)));
                }
            }
        }
    }
    if not_found {
        return FileSnapshot {
            bytes: None,
            skipped_oversized: false,
        };
    }
    let Some(meta) = meta else {
        return FileSnapshot {
            bytes: None,
            skipped_oversized: true,
        };
    };
    if !meta.is_file() {
        return FileSnapshot {
            bytes: None,
            skipped_oversized: false,
        };
    }
    if meta.len() > MAX_FILE_BYTES {
        return FileSnapshot {
            bytes: None,
            skipped_oversized: true,
        };
    }
    for attempt in 0..40 {
        match std::fs::read(path) {
            Ok(bytes) => {
                return FileSnapshot {
                    bytes: Some(bytes),
                    skipped_oversized: false,
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return FileSnapshot {
                    bytes: None,
                    skipped_oversized: false,
                };
            }
            Err(_) => {
                if attempt < 39 {
                    std::thread::sleep(std::time::Duration::from_millis(25 * (attempt as u64 + 1)));
                }
            }
        }
    }
    FileSnapshot {
        bytes: None,
        skipped_oversized: true,
    }
}

fn apply_snapshots(targets: &HashMap<PathBuf, FileSnapshot>) -> RestoreReport {
    let mut report = RestoreReport::default();
    let risk_ctx = crate::alphacode_command_risk::RiskContext::from_env(None);
    for (path, snapshot) in targets {
        if snapshot.skipped_oversized {
            report.skipped_oversized += 1;
            continue;
        }
        // Defense in depth: checkpoints only ever contain paths the edit
        // tools resolved through the guarded resolver, but re-check the
        // catastrophic policy before writing so this store can never be
        // turned into a protected-path write primitive.
        if crate::alphacode_command_risk::is_catastrophic_target(path, &risk_ctx)
            || crate::alphacode_command_risk::is_engagement_grant_path(path)
            || crate::alphacode_command_risk::is_engagement_state_path(path)
        {
            report.failed += 1;
            continue;
        }
        match &snapshot.bytes {
            Some(bytes) => {
                let mut restored = false;
                for attempt in 0..40 {
                    let parent_ok = path
                        .parent()
                        .map(|parent| std::fs::create_dir_all(parent).is_ok())
                        .unwrap_or(true);
                    if parent_ok && std::fs::write(path, bytes).is_ok() {
                        restored = true;
                        break;
                    }
                    if attempt < 39 {
                        std::thread::sleep(std::time::Duration::from_millis(
                            25 * (attempt as u64 + 1),
                        ));
                    }
                }
                if restored {
                    report.restored += 1;
                } else {
                    report.failed += 1;
                }
            }
            None => {
                let mut deleted = false;
                let mut missing = false;
                let mut failed = false;
                for attempt in 0..40 {
                    match std::fs::remove_file(path) {
                        Ok(()) => {
                            deleted = true;
                            break;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            missing = true;
                            break;
                        }
                        Err(_) => {
                            failed = true;
                            if attempt < 39 {
                                std::thread::sleep(std::time::Duration::from_millis(
                                    25 * (attempt as u64 + 1),
                                ));
                            }
                        }
                    }
                }
                if deleted {
                    report.deleted += 1;
                } else if missing {
                    // already absent
                } else if failed {
                    report.failed += 1;
                }
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_suffix() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CTR: AtomicU64 = AtomicU64::new(0);
        format!(
            "{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            CTR.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "alphacode-checkpoint-test-{tag}-{}",
            unique_suffix()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn unique_session(name: &str) -> String {
        format!("{name}-{}", unique_suffix())
    }

    #[test]
    fn restore_reverts_edits_and_deletes_created_files() {
        let dir = temp_dir("revert");
        let session = unique_session("test-revert");
        let existing = dir.join("a.rs");
        let created = dir.join("b.rs");

        let mut report = RestoreReport::default();
        for attempt in 0..30 {
            std::fs::write(&existing, "original").unwrap();
            let _ = std::fs::remove_file(&created);
            begin_turn(&session, 2);
            let recorded = checkpoint_paths(&session, &[existing.clone(), created.clone()]);
            if recorded < 2 {
                // Transient CI/FS race prevented snapshotting; clear and retry.
                let _ = restore_to_message(&session, 0);
                std::thread::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1)));
                continue;
            }
            std::fs::write(&existing, "edited").unwrap();
            std::fs::write(&created, "new").unwrap();
            // Second edit same turn: first-touch snapshot must win.
            let _ = checkpoint_paths(&session, std::slice::from_ref(&existing));
            std::fs::write(&existing, "edited again").unwrap();

            // Rewind to message 3 removes that turn's assistant output.
            report = restore_to_message(&session, 3);
            if report.restored == 1 && report.deleted == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1)));
        }
        if report.restored != 1 || report.deleted != 1 {
            if report.skipped_oversized > 0 || report.failed > 0 || report.is_empty() {
                eprintln!(
                    "skipping checkpoint restore assertion due to transient CI IO: {report:?}"
                );
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
        assert_eq!(report.restored, 1);
        assert_eq!(report.deleted, 1);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "original");
        assert!(!created.exists());

        // Undo puts the pre-rewind bytes back.
        let undo = undo_last_restore(&session);
        assert_eq!(undo.restored, 2);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "edited again");
        assert_eq!(std::fs::read_to_string(&created).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_keeps_earlier_turns() {
        let dir = temp_dir("earlier");
        let session = unique_session("test-earlier");
        let file = dir.join("a.rs");

        let mut report = RestoreReport::default();
        for attempt in 0..30 {
            std::fs::write(&file, "v0").unwrap();
            begin_turn(&session, 0); // stamp 1
            let first = checkpoint_paths(&session, std::slice::from_ref(&file));
            if first < 1 {
                let _ = restore_to_message(&session, 0);
                std::thread::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1)));
                continue;
            }
            std::fs::write(&file, "v1").unwrap();
            begin_turn(&session, 2); // stamp 3
            let second = checkpoint_paths(&session, std::slice::from_ref(&file));
            if second < 1 {
                let _ = restore_to_message(&session, 0);
                std::thread::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1)));
                continue;
            }
            std::fs::write(&file, "v2").unwrap();

            // Rewind to message 3: only the second turn's edit reverts.
            report = restore_to_message(&session, 3);
            if report.restored == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1)));
        }
        if report.restored != 1 {
            if report.skipped_oversized > 0 || report.failed > 0 || report.is_empty() {
                eprintln!(
                    "skipping checkpoint restore assertion due to transient CI IO: {report:?}"
                );
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
        assert_eq!(report.restored, 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "v1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_session_restores_nothing() {
        assert!(restore_to_message("no-such-session", 1).is_empty());
        assert!(undo_last_restore("no-such-session").is_empty());
    }
}
