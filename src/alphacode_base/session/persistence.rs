use anyhow::Result;
use chrono::Utc;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::Instant;

use super::journal::{
    JournalAppend, PersistVectorMode, SessionJournalEntry, StartupJournalEntry,
    metadata_requires_snapshot,
};
use super::storage_paths::{file_len_or_zero, session_journal_path_from_snapshot, session_path};
use super::{
    MAX_SESSION_JOURNAL_BYTES, MIN_SESSION_JOURNAL_BYTES, RemoteStartupSessionSnapshot, Session,
    SessionStartupStub,
};
use crate::storage;

// Each checkpoint rewrites the entire transcript. Scale the interval with
// that cost while keeping startup replay bounded for multi-day sessions.
// Every save still writes its delta immediately.
fn checkpoint_threshold(snapshot_bytes: u64) -> u64 {
    (snapshot_bytes / 8).clamp(MIN_SESSION_JOURNAL_BYTES, MAX_SESSION_JOURNAL_BYTES)
}

/// Outcome of replaying one session journal file.
#[derive(Debug, Default)]
struct JournalReplayStats {
    entries: usize,
    skipped_lines: usize,
    salvaged_entries: usize,
}

impl JournalReplayStats {
    fn is_corrupt(&self) -> bool {
        self.skipped_lines > 0
    }
}

/// Attempt to recover complete entries from a journal line that failed the
/// strict one-entry-per-line parse.
///
/// If a writer died mid-append (torn line without a trailing newline), the
/// next successful append starts writing on the same line, producing
/// `<torn json><complete entry json>\n` or `<entry json><entry json>\n`.
/// Serialized entries always begin with `{"meta":` (struct field order), so
/// scan for candidate starts and stream-parse consecutive complete entries
/// past each damaged fragment, skipping bytes already consumed.
fn salvage_glued_journal_entries<T: serde::de::DeserializeOwned>(
    line: &[u8],
    mut apply: impl FnMut(T),
) -> usize {
    const ENTRY_START: &[u8] = b"{\"meta\":";
    let mut salvaged = 0usize;
    let mut search_from = 0usize;
    while let Some(rel) = line.get(search_from..).and_then(|rest| {
        rest.windows(ENTRY_START.len())
            .position(|bytes| bytes == ENTRY_START)
    }) {
        let candidate_start = search_from + rel;
        let mut stream =
            serde_json::Deserializer::from_slice(&line[candidate_start..]).into_iter::<T>();
        // A second torn fragment can follow a valid record on the same
        // line. Advance past complete records exactly once, then resync.
        search_from = candidate_start + ENTRY_START.len();
        while let Some(Ok(entry)) = stream.next() {
            search_from = candidate_start + stream.byte_offset();
            apply(entry);
            salvaged += 1;
        }
    }
    salvaged
}

/// Replay every parseable entry from a session journal, tolerating corrupt
/// lines instead of truncating the transcript at the first bad byte.
///
/// Journals are append-only JSONL written by `append_json_line_fast`. A crash,
/// full disk, or (historically) interleaved multi-write appends can leave a
/// torn or glued line behind. The old replay loop stopped at the first parse
/// failure, silently dropping every later entry, which surfaced as "my last
/// prompt is missing" after resuming a long session. Skipping only the bad
/// line preserves the rest of the transcript; per-entry `meta` snapshots make
/// later entries self-sufficient for metadata, and appended messages after a
/// gap are far better than losing the whole tail.
fn replay_journal_lines<T: serde::de::DeserializeOwned>(
    journal_path: &Path,
    mut apply: impl FnMut(T),
) -> Result<JournalReplayStats> {
    let mut stats = JournalReplayStats::default();
    let file = match std::fs::File::open(journal_path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(stats),
        Err(err) => return Err(err.into()),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut line_number = 0;
    while reader.read_until(b'\n', &mut line)? != 0 {
        line_number += 1;
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() {
            line.clear();
            continue;
        }
        match serde_json::from_slice::<T>(trimmed) {
            Ok(entry) => {
                stats.entries += 1;
                apply(entry);
            }
            Err(err) => {
                stats.skipped_lines += 1;
                let salvaged = salvage_glued_journal_entries(trimmed, &mut apply);
                stats.entries += salvaged;
                stats.salvaged_entries += salvaged;
                crate::logging::warn(&format!(
                    "Session journal parse failed at {} line {} ({}); salvaged {} glued entr{} and continuing replay",
                    journal_path.display(),
                    line_number,
                    err,
                    salvaged,
                    if salvaged == 1 { "y" } else { "ies" }
                ));
            }
        }
        line.clear();
    }

    if stats.is_corrupt() {
        crate::logging::event_warn(
            "SESSION_PERSISTENCE",
            vec![
                ("phase", "journal_replay_corruption".to_string()),
                ("path", journal_path.display().to_string()),
                ("entries_replayed", stats.entries.to_string()),
                ("lines_skipped", stats.skipped_lines.to_string()),
                ("entries_salvaged", stats.salvaged_entries.to_string()),
            ],
        );
    }

    Ok(stats)
}

/// Refuse a session written by a newer schema than this build knows.
///
/// Loading best-effort and re-stamping the current version on the next
/// save silently dropped every unknown field the newer build wrote —
/// a downgrade mutilated the session with only a log line to show for
/// it. Refusing keeps the file untouched for a build that understands
/// it. The check goes through the storage layer's
/// `check_session_schema_version` so the error wording stays in one
/// place.
fn ensure_supported_schema_version(session: &Session, source: &str, path: &Path) -> Result<()> {
    crate::alphacode_storage::check_session_schema_version(&serde_json::json!({
        "schema_version": session.schema_version,
    }))
    .map_err(|error| {
        anyhow::anyhow!(
            "Refusing to open session {} ({source}) at {}: {error}. The file was left untouched; open it with a newer AlphaCode build.",
            session.id,
            path.display()
        )
    })
}

impl Session {
    fn apply_journal_entry(&mut self, entry: SessionJournalEntry) {
        self.apply_journal_meta(entry.meta);
        self.messages.extend(entry.append_messages);
        self.env_snapshots.extend(entry.append_env_snapshots);
        self.memory_injections
            .extend(entry.append_memory_injections);
        self.replay_events.extend(entry.append_replay_events);
        // Note: mark_memory_profile_dirty() is called once after all journal
        // entries are replayed in load_from_path(), not per-entry here.
    }

    fn checkpoint_snapshot(&mut self, snapshot_path: &Path, journal_path: &Path) -> Result<()> {
        storage::write_json_fast(snapshot_path, self)?;
        // A successful snapshot already contains the journal. On Windows
        // an open reader may prohibit deletion while allowing truncation.
        // Never report a clean checkpoint while old records remain replayable.
        if let Err(remove_error) = std::fs::remove_file(journal_path)
            && remove_error.kind() != std::io::ErrorKind::NotFound
        {
            let truncate = std::fs::symlink_metadata(journal_path).and_then(|metadata| {
                if !metadata.file_type().is_file() {
                    return Err(std::io::Error::other("expected a regular session journal"));
                }
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(journal_path)?
                    .set_len(0)
            });
            if let Err(err) = truncate
                && err.kind() != std::io::ErrorKind::NotFound
            {
                // Force the next save to retry the whole checkpoint, even
                // when this was a threshold-triggered snapshot after append.
                self.mark_messages_full_dirty();
                anyhow::bail!(
                    "Snapshot saved but journal cleanup failed for {} (remove: {}, truncate: {}). Retry saving before reopening the session.",
                    journal_path.display(),
                    remove_error,
                    err
                );
            }
        }
        self.reset_persist_state(true);
        self.persist_state.snapshot_bytes = file_len_or_zero(snapshot_path);
        // The journal was just truncated away, so the tracked size is zero.
        self.persist_state.journal_bytes = Some(0);
        Ok(())
    }

    /// After replaying a journal that contained unparseable lines, force the
    /// next `save()` to checkpoint a full snapshot (which deletes the corrupt
    /// journal) so the salvaged in-memory state becomes durable and the bad
    /// lines can never be replayed again. A best-effort copy of the corrupt
    /// journal is kept next to it for forensics.
    fn schedule_checkpoint_after_corrupt_journal(&mut self, journal_path: &Path) {
        self.mark_messages_full_dirty();
        let backup_path = journal_path.with_extension("corrupt.jsonl");
        if let Err(err) = std::fs::copy(journal_path, &backup_path) {
            crate::logging::warn(&format!(
                "Failed to back up corrupt session journal {} to {}: {}",
                journal_path.display(),
                backup_path.display(),
                err
            ));
        }
        crate::logging::warn(&format!(
            "Session {} journal {} contained corrupt lines; next save will checkpoint a full snapshot (backup at {})",
            self.id,
            journal_path.display(),
            backup_path.display()
        ));
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let load_start = Instant::now();
        let snapshot_bytes = file_len_or_zero(path);
        let snapshot_start = Instant::now();
        // Slice decoding is faster for small snapshots. For large sessions,
        // avoid retaining the encoded transcript alongside the restored one.
        let mut session: Session = if snapshot_bytes >= 16 * 1024 * 1024 {
            storage::read_json_streamed(path, true)?
        } else {
            storage::read_json(path)?
        };
        let snapshot_ms = snapshot_start.elapsed().as_millis();
        ensure_supported_schema_version(&session, "snapshot", path)?;
        let snapshot_schema_version = session.schema_version;
        let journal_path = session_journal_path_from_snapshot(path);
        let journal_bytes = file_len_or_zero(&journal_path);
        let journal_start = Instant::now();
        let replay_stats = replay_journal_lines(&journal_path, |entry| {
            session.apply_journal_entry(entry);
        })?;
        let journal_entries = replay_stats.entries;
        if session.schema_version != snapshot_schema_version {
            ensure_supported_schema_version(&session, "journal", &journal_path)?;
        }
        let journal_ms = journal_start.elapsed().as_millis();
        let finalize_start = Instant::now();
        session.reset_persist_state(path.exists());
        // Bound replay history after persist-state reset: drained
        // entries still exist in the snapshot/journal, so mark the
        // vectors full-dirty to checkpoint them away on next save
        // instead of resurrecting (and re-draining) every load.
        let (drained_injections, drained_events) = session.enforce_history_bounds();
        if drained_injections > 0 {
            session.mark_memory_injections_full_dirty();
        }
        if drained_events > 0 {
            session.mark_replay_events_full_dirty();
        }
        // Seed the in-memory journal size from the file we just replayed, so
        // the first append after a load does not need to `stat` the journal.
        session.persist_state.snapshot_bytes = snapshot_bytes;
        session.persist_state.journal_bytes = Some(journal_bytes);
        session.reset_provider_messages_cache();
        session.mark_memory_profile_dirty();
        if replay_stats.is_corrupt() {
            session.schedule_checkpoint_after_corrupt_journal(&journal_path);
        }
        let finalize_ms = finalize_start.elapsed().as_millis();
        // Bulk scans of a large sessions directory can drive tens of thousands
        // of loads through here. Logging each one floods the log and hides the
        // scan that caused it, so hand the sample to the burst detector and let
        // it decide between per-load detail and a single attributed summary.
        let load_elapsed = load_start.elapsed();
        if !super::load_telemetry::note_load(load_elapsed, snapshot_bytes + journal_bytes)
            .should_log()
        {
            return Ok(session);
        }
        crate::logging::info(&format!(
            "[TIMING] session_load: session={}, snapshot={}ms, journal={}ms, finalize={}ms, snapshot_bytes={}, journal_bytes={}, journal_entries={}, messages={}, env_snapshots={}, replay_events={}, total={}ms",
            session.id,
            snapshot_ms,
            journal_ms,
            finalize_ms,
            snapshot_bytes,
            journal_bytes,
            journal_entries,
            session.messages.len(),
            session.env_snapshots.len(),
            session.replay_events.len(),
            load_elapsed.as_millis(),
        ));
        crate::logging::event_info(
            "SESSION_PERSISTENCE",
            vec![
                ("phase", "load_done".to_string()),
                ("session_id", session.id.clone()),
                ("path", path.display().to_string()),
                ("status", format!("{:?}", session.status)),
                ("messages", session.messages.len().to_string()),
                ("env_snapshots", session.env_snapshots.len().to_string()),
                ("replay_events", session.replay_events.len().to_string()),
                ("snapshot_bytes", snapshot_bytes.to_string()),
                ("journal_bytes", journal_bytes.to_string()),
                ("journal_entries", journal_entries.to_string()),
                ("snapshot_ms", snapshot_ms.to_string()),
                ("journal_ms", journal_ms.to_string()),
                ("finalize_ms", finalize_ms.to_string()),
                ("elapsed_ms", load_elapsed.as_millis().to_string()),
            ],
        );
        Ok(session)
    }

    pub fn load(session_id: &str) -> Result<Self> {
        let path = session_path(session_id)?;
        Self::load_from_path(&path)
    }

    /// Load only the metadata needed for remote-client startup.
    ///
    /// This intentionally skips heavyweight transcript vectors so the remote
    /// client can paint quickly while the server performs the authoritative
    /// session restore + history bootstrap.
    pub fn load_startup_stub(session_id: &str) -> Result<Self> {
        let path = session_path(session_id)?;
        let stub: SessionStartupStub = storage::read_json_streamed(&path, false)?;
        let session = Self::session_from_startup_stub(stub);
        ensure_supported_schema_version(&session, "startup stub", &path)?;
        Ok(session)
    }

    pub fn load_for_remote_startup(session_id: &str) -> Result<Self> {
        let path = session_path(session_id)?;
        let load_start = Instant::now();
        let snapshot_bytes = file_len_or_zero(&path);
        let snapshot_start = Instant::now();
        let snapshot: RemoteStartupSessionSnapshot = storage::read_json_streamed(&path, false)?;
        let snapshot_ms = snapshot_start.elapsed().as_millis();
        let mut session = Self::session_from_remote_startup_snapshot(snapshot);
        ensure_supported_schema_version(&session, "remote startup snapshot", &path)?;
        let journal_path = session_journal_path_from_snapshot(&path);
        let journal_bytes = file_len_or_zero(&journal_path);
        let journal_start = Instant::now();
        let mut journal_entries = 0usize;
        replay_journal_lines(&journal_path, |entry: StartupJournalEntry| {
            journal_entries += 1;
            session.apply_journal_meta(entry.meta);
            session.messages.extend(entry.append_messages);
            session.replay_events.extend(entry.append_replay_events);
        })?;
        ensure_supported_schema_version(&session, "remote startup journal", &journal_path)?;
        session.enforce_history_bounds();
        let journal_ms = journal_start.elapsed().as_millis();
        let finalize_start = Instant::now();
        session.reset_persist_state(path.exists());
        // Seed the in-memory journal size from the file we just replayed, so
        // the first append after a load does not need to `stat` the journal.
        session.persist_state.snapshot_bytes = snapshot_bytes;
        session.persist_state.journal_bytes = Some(journal_bytes);
        session.reset_provider_messages_cache();
        session.mark_memory_profile_dirty();
        let finalize_ms = finalize_start.elapsed().as_millis();
        crate::logging::info(&format!(
            "[TIMING] remote_startup_load: session={}, snapshot={}ms, journal={}ms, finalize={}ms, snapshot_bytes={}, journal_bytes={}, journal_entries={}, messages={}, total={}ms",
            session.id,
            snapshot_ms,
            journal_ms,
            finalize_ms,
            snapshot_bytes,
            journal_bytes,
            journal_entries,
            session.messages.len(),
            load_start.elapsed().as_millis(),
        ));
        crate::logging::event_info(
            "SESSION_PERSISTENCE",
            vec![
                ("phase", "remote_startup_load_done".to_string()),
                ("session_id", session.id.clone()),
                ("path", path.display().to_string()),
                ("status", format!("{:?}", session.status)),
                ("messages", session.messages.len().to_string()),
                ("snapshot_bytes", snapshot_bytes.to_string()),
                ("journal_bytes", journal_bytes.to_string()),
                ("journal_entries", journal_entries.to_string()),
                ("snapshot_ms", snapshot_ms.to_string()),
                ("journal_ms", journal_ms.to_string()),
                ("finalize_ms", finalize_ms.to_string()),
                ("elapsed_ms", load_start.elapsed().as_millis().to_string()),
            ],
        );
        Ok(session)
    }

    pub fn save(&mut self) -> Result<()> {
        // Never re-stamp (and thereby silently drop unknown fields
        // from) a session written by a newer schema. Load paths refuse
        // these; this guard covers sessions constructed any other way.
        if self.schema_version > super::SESSION_SCHEMA_VERSION {
            anyhow::bail!(
                "Refusing to save session {}: schema_version {} is newer than supported version {}; upgrade before opening this session. The file was left untouched.",
                self.id,
                self.schema_version,
                super::SESSION_SCHEMA_VERSION
            );
        }
        self.updated_at = Utc::now();
        // The file being written is this build's schema, whatever
        // (supported) version it was loaded from.
        self.schema_version = super::SESSION_SCHEMA_VERSION;
        let path = session_path(&self.id)?;
        let journal_path = session_journal_path_from_snapshot(&path);
        let start = std::time::Instant::now();
        // Defer stat calls until the telemetry slow path needs them;
        // saves are called on every tool result and stat() is not free.
        let snapshot_bytes_before = self.persist_state.snapshot_bytes;
        let journal_bytes_before = self.persist_state.journal_bytes;
        let current_meta = self.journal_meta();
        // `metadata_needs_snapshot` is intentionally NOT a snapshot trigger.
        //
        // `SessionJournalEntry.meta` carries the complete session metadata and
        // `apply_journal_meta()` restores every field on replay, so the append
        // path already persists a metadata change (status, title, working dir,
        // ...) correctly — the last journal entry's meta wins. Forcing a
        // full-session snapshot here turned a routine status change into an
        // O(session) write on a long session, for no correctness gain.
        //
        // The value is still computed because it is reported in the save
        // telemetry, where it documents that the metadata *changed* even
        // though the write was an append.
        let metadata_needs_snapshot = self
            .persist_state
            .last_meta
            .as_ref()
            .is_some_and(|prev| metadata_requires_snapshot(prev, &current_meta));
        let vectors_need_snapshot = !self.persist_state.snapshot_exists
            || self.persist_state.messages_mode == PersistVectorMode::Full
            || self.persist_state.env_snapshots_mode == PersistVectorMode::Full
            || self.persist_state.memory_injections_mode == PersistVectorMode::Full
            || self.persist_state.replay_events_mode == PersistVectorMode::Full
            || self.messages.len() < self.persist_state.messages_len
            || self.env_snapshots.len() < self.persist_state.env_snapshots_len
            || self.memory_injections.len() < self.persist_state.memory_injections_len
            || self.replay_events.len() < self.persist_state.replay_events_len;

        let delta_messages = self
            .messages
            .len()
            .saturating_sub(self.persist_state.messages_len);
        let delta_env_snapshots = self
            .env_snapshots
            .len()
            .saturating_sub(self.persist_state.env_snapshots_len);
        let delta_memory_injections = self
            .memory_injections
            .len()
            .saturating_sub(self.persist_state.memory_injections_len);
        let delta_replay_events = self
            .replay_events
            .len()
            .saturating_sub(self.persist_state.replay_events_len);
        // Dirty check: snapshot exists, nothing appended, no vector
        // needs a snapshot, and metadata is unchanged apart from the
        // timestamps this save itself bumped. Appending a journal
        // entry here persisted no state — it only grew the journal
        // (one full-meta line per no-op save, and saves run on every
        // tool result). The in-memory `updated_at` bump stands; the
        // next real save persists it.
        if !vectors_need_snapshot
            && delta_messages == 0
            && delta_env_snapshots == 0
            && delta_memory_injections == 0
            && delta_replay_events == 0
            && self.persist_state.last_meta.as_ref().is_some_and(|prev| {
                super::journal::meta_equal_ignoring_timestamps(prev, &current_meta)
            })
        {
            return Ok(());
        }
        let (
            result,
            save_mode,
            entry_build_ms,
            append_ms,
            journal_stat_ms,
            checkpoint_ms,
            journal_bytes_after,
        ) = if vectors_need_snapshot {
            let checkpoint_start = Instant::now();
            let result = self.checkpoint_snapshot(&path, &journal_path);
            let checkpoint_ms = checkpoint_start.elapsed().as_millis();
            let journal_bytes_after = if result.is_ok() {
                0
            } else {
                file_len_or_zero(&journal_path)
            };
            (
                result,
                "snapshot",
                0,
                0,
                0,
                checkpoint_ms,
                journal_bytes_after,
            )
        } else {
            let entry_build_start = Instant::now();
            let entry = JournalAppend {
                meta: &current_meta,
                append_messages: &self.messages[self.persist_state.messages_len..],
                append_env_snapshots: &self.env_snapshots[self.persist_state.env_snapshots_len..],
                append_memory_injections: &self.memory_injections
                    [self.persist_state.memory_injections_len..],
                append_replay_events: &self.replay_events[self.persist_state.replay_events_len..],
            };
            let entry_build_ms = entry_build_start.elapsed().as_millis();
            let append_start = Instant::now();
            // The journal's parent directory already exists (a snapshot or a
            // prior append created it), so skip the `create_dir_all` sequence
            // and take the byte count from the append itself.
            let append_result =
                storage::append_json_line_fast_no_dir(&journal_path, &entry).map(Some);
            let append_ms = append_start.elapsed().as_millis();
            match append_result {
                Ok(appended_bytes) => {
                    // Reuse the meta built at the top of `save` instead of
                    // rebuilding an identical one (a dozen owned `String`
                    // clones) just to store it in `persist_state`.
                    self.reset_persist_state_with_meta(true, current_meta);
                    // Maintain the journal size in memory rather than
                    // `stat`ing the file after every append. Fall back to a
                    // `stat` only when the size is not yet known.
                    let journal_stat_start = Instant::now();
                    let journal_bytes_after =
                        match (self.persist_state.journal_bytes, appended_bytes) {
                            (Some(known), Some(written)) => known + written,
                            _ => file_len_or_zero(&journal_path),
                        };
                    self.persist_state.journal_bytes = Some(journal_bytes_after);
                    let journal_stat_ms = journal_stat_start.elapsed().as_millis();
                    if journal_bytes_after > checkpoint_threshold(snapshot_bytes_before) {
                        let checkpoint_start = Instant::now();
                        let result = self.checkpoint_snapshot(&path, &journal_path);
                        let checkpoint_ms = checkpoint_start.elapsed().as_millis();
                        let journal_bytes_after = if result.is_ok() {
                            0
                        } else {
                            file_len_or_zero(&journal_path)
                        };
                        (
                            result,
                            "append+checkpoint",
                            entry_build_ms,
                            append_ms,
                            journal_stat_ms,
                            checkpoint_ms,
                            journal_bytes_after,
                        )
                    } else {
                        (
                            Ok(()),
                            "append",
                            entry_build_ms,
                            append_ms,
                            journal_stat_ms,
                            0,
                            journal_bytes_after,
                        )
                    }
                }
                Err(err) => {
                    crate::logging::warn(&format!(
                        "Session journal append failed for {} ({}); checkpointing full snapshot",
                        self.id, err
                    ));
                    let checkpoint_start = Instant::now();
                    let result = self.checkpoint_snapshot(&path, &journal_path);
                    let checkpoint_ms = checkpoint_start.elapsed().as_millis();
                    let journal_bytes_after = if result.is_ok() {
                        0
                    } else {
                        file_len_or_zero(&journal_path)
                    };
                    (
                        result,
                        "append_failed_fallback_snapshot",
                        entry_build_ms,
                        append_ms,
                        0,
                        checkpoint_ms,
                        journal_bytes_after,
                    )
                }
            }
        };
        let elapsed = start.elapsed();
        let elapsed_ms = elapsed.as_millis();
        let result_ok = result.is_ok();
        // Fast path: skip all telemetry field allocations for saves under 10ms.
        // The journal-append path (the common case) typically completes in <1ms;
        // building the 20+ telemetry String fields plus the vec costs more than
        // the actual I/O on fast paths, adding measurable latency to every tool
        // result save.
        if elapsed_ms > 10 {
            let snapshot_bytes_after = if result.is_ok() {
                self.persist_state.snapshot_bytes
            } else {
                file_len_or_zero(&path)
            };
            let sb = snapshot_bytes_before;
            let jb = journal_bytes_before.unwrap_or_default();
            if elapsed_ms > 50 {
                crate::logging::info(&format!(
                    "Session save slow: total={:.0}ms mode={} metadata_snapshot={} vectors_snapshot={} entry_build={}ms append={}ms journal_stat={}ms checkpoint={}ms messages={} delta_messages={} delta_env_snapshots={} delta_memory_injections={} delta_replay_events={} snapshot_bytes_before={} journal_bytes_before={} journal_bytes_after={}",
                    elapsed.as_secs_f64() * 1000.0,
                    save_mode,
                    metadata_needs_snapshot,
                    vectors_need_snapshot,
                    entry_build_ms,
                    append_ms,
                    journal_stat_ms,
                    checkpoint_ms,
                    self.messages.len(),
                    delta_messages,
                    delta_env_snapshots,
                    delta_memory_injections,
                    delta_replay_events,
                    sb,
                    jb,
                    journal_bytes_after,
                ));
            }
            let mut fields = vec![
                ("phase", "save_done".to_string()),
                ("session_id", self.id.clone()),
                ("path", path.display().to_string()),
                ("status", format!("{:?}", self.status)),
                ("result", if result_ok { "ok" } else { "error" }.to_string()),
                ("save_mode", save_mode.to_string()),
                ("metadata_snapshot", metadata_needs_snapshot.to_string()),
                ("vectors_snapshot", vectors_need_snapshot.to_string()),
                ("messages", self.messages.len().to_string()),
                ("delta_messages", delta_messages.to_string()),
                ("delta_env_snapshots", delta_env_snapshots.to_string()),
                (
                    "delta_memory_injections",
                    delta_memory_injections.to_string(),
                ),
                ("delta_replay_events", delta_replay_events.to_string()),
                ("snapshot_bytes_before", sb.to_string()),
                ("snapshot_bytes_after", snapshot_bytes_after.to_string()),
                ("journal_bytes_before", jb.to_string()),
                ("journal_bytes_after", journal_bytes_after.to_string()),
                ("entry_build_ms", entry_build_ms.to_string()),
                ("append_ms", append_ms.to_string()),
                ("journal_stat_ms", journal_stat_ms.to_string()),
                ("checkpoint_ms", checkpoint_ms.to_string()),
                ("elapsed_ms", elapsed_ms.to_string()),
            ];
            if let Err(error) = &result {
                fields.push(("error", crate::util::format_error_chain(error)));
                crate::logging::event_warn("SESSION_PERSISTENCE", fields);
            } else {
                crate::logging::event_info("SESSION_PERSISTENCE", fields);
            }
        }
        result
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;

    #[test]
    fn checkpoint_interval_scales_with_snapshot_and_caps_replay_cost() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(checkpoint_threshold(0), MIB / 2);
        assert_eq!(checkpoint_threshold(4 * MIB), MIB / 2);
        assert_eq!(checkpoint_threshold(16 * MIB), 2 * MIB);
        assert_eq!(checkpoint_threshold(64 * MIB), 8 * MIB);
        assert_eq!(checkpoint_threshold(u64::MAX), 8 * MIB);
    }
}
