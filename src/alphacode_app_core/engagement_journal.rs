// Append-only engagement journal (included into engagement_runtime.rs).
//
// Before: every transaction rewrote the whole checkpoint JSON
// (MB-scale on a mature hunt) plus a `.bak` hard-link/copy, twice
// per tool call (reserve + observe). Now the checkpoint file is a
// snapshot and each transaction appends one journal line holding a
// structural JSON diff (set/del/splice ops) chained by canonical
// state hashes: entry.base must equal the hash of the state it
// applies to, entry.result the hash after. Replay is snapshot +
// journal. Periodic compaction rewrites the snapshot (the existing
// owner-only staged writer, so `.bak` keeps meaning "previous
// snapshot") and rotates the journal to `.journal.jsonl.bak`, so a
// corrupt primary recovered from `.bak` can still replay the
// rotated journal over it. Migration is free: a pre-journal
// checkpoint is a snapshot with no journal; the first transaction
// appends. A torn final line (crash mid-append, before the
// transaction was acknowledged — reserve appends return before
// any side effect) is ignored on replay and truncated on the next
// append. Journal files live beside the snapshot inside the
// engagement directory and are owner-only like the snapshot: diffs
// can carry the same session/identity headers the snapshot does.

/// Compact once the journal would exceed this many bytes or the
/// snapshot size, whichever is larger, or this many entries.
const JOURNAL_COMPACT_MIN_BYTES: u64 = 256 * 1024;
const JOURNAL_COMPACT_MAX_ENTRIES: u64 = 512;

fn journal_path(snapshot: &std::path::Path) -> PathBuf {
    sibling_with_suffix(snapshot, ".journal.jsonl")
}

fn journal_backup_path(snapshot: &std::path::Path) -> PathBuf {
    sibling_with_suffix(snapshot, ".journal.jsonl.bak")
}

fn sibling_with_suffix(path: &std::path::Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Canonical JSON bytes: object keys sorted recursively, so the
/// hash is independent of map insertion order (struct field order
/// vs replay insertion order).
fn canonical_json_bytes(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                let _ = serde_json::to_writer(&mut *out, key);
                out.push(b':');
                canonical_json_bytes(&map[*key], out);
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                canonical_json_bytes(item, out);
            }
            out.push(b']');
        }
        scalar => {
            let _ = serde_json::to_writer(&mut *out, scalar);
        }
    }
}

fn journal_state_hash(value: &Value) -> String {
    let mut bytes = Vec::new();
    canonical_json_bytes(value, &mut bytes);
    hex::encode(Sha256::digest(&bytes))
}

/// Structural diff as ops:
/// `["set", [path…], value]`, `["del", [path…]]`,
/// `["splice", [path…], start, delete_count, [inserted…]]`.
/// Path segments are strings (object keys) or numbers (indices).
fn journal_diff(before: &Value, after: &Value, path: &mut Vec<Value>, ops: &mut Vec<Value>) {
    if before == after {
        return;
    }
    match (before, after) {
        (Value::Object(before_map), Value::Object(after_map)) => {
            let mut keys: std::collections::BTreeSet<&String> = before_map.keys().collect();
            keys.extend(after_map.keys());
            for key in keys {
                path.push(Value::String(key.clone()));
                match (before_map.get(key), after_map.get(key)) {
                    (Some(_), None) => ops.push(json!(["del", path.clone()])),
                    (None, Some(value)) => ops.push(json!(["set", path.clone(), value])),
                    (Some(old), Some(new)) => journal_diff(old, new, path, ops),
                    (None, None) => unreachable!(),
                }
                path.pop();
            }
        }
        (Value::Array(before_items), Value::Array(after_items))
            if before_items.len() == after_items.len() =>
        {
            for (index, (old, new)) in before_items.iter().zip(after_items).enumerate() {
                if old != new {
                    path.push(json!(index));
                    journal_diff(old, new, path, ops);
                    path.pop();
                }
            }
        }
        (Value::Array(before_items), Value::Array(after_items)) => {
            // Common prefix/suffix splice: the append-one-exchange /
            // drain-oldest shapes stay one small op.
            let mut prefix = 0;
            while prefix < before_items.len().min(after_items.len())
                && before_items[prefix] == after_items[prefix]
            {
                prefix += 1;
            }
            let mut suffix = 0;
            while suffix < (before_items.len() - prefix).min(after_items.len() - prefix)
                && before_items[before_items.len() - 1 - suffix]
                    == after_items[after_items.len() - 1 - suffix]
            {
                suffix += 1;
            }
            let delete_count = before_items.len() - prefix - suffix;
            let inserted = &after_items[prefix..after_items.len() - suffix];
            ops.push(json!([
                "splice",
                path.clone(),
                prefix,
                delete_count,
                inserted
            ]));
        }
        _ => ops.push(json!(["set", path.clone(), after])),
    }
}

fn journal_navigate_mut<'a>(state: &'a mut Value, path: &[Value]) -> Result<&'a mut Value> {
    let mut current = state;
    for segment in path {
        current = match (current, segment) {
            (Value::Object(map), Value::String(key)) => map
                .get_mut(key)
                .ok_or_else(|| anyhow::anyhow!("journal path key missing: {key}"))?,
            (Value::Array(items), Value::Number(index)) => {
                let index = index
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("journal path index invalid"))?
                    as usize;
                items
                    .get_mut(index)
                    .ok_or_else(|| anyhow::anyhow!("journal path index out of range: {index}"))?
            }
            _ => anyhow::bail!("journal path does not match state shape"),
        };
    }
    Ok(current)
}

fn journal_apply(state: &mut Value, ops: &[Value]) -> Result<()> {
    for op in ops {
        let parts = op
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("journal op is not an array"))?;
        let kind = parts
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("journal op kind missing"))?;
        let path = parts
            .get(1)
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow::anyhow!("journal op path missing"))?;
        match kind {
            "set" => {
                let value = parts
                    .get(2)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("journal set value missing"))?;
                if path.is_empty() {
                    *state = value;
                    continue;
                }
                let (last, parent_path) = path
                    .split_last()
                    .ok_or_else(|| anyhow::anyhow!("journal set path empty"))?;
                let parent = journal_navigate_mut(state, parent_path)?;
                match (parent, last) {
                    (Value::Object(map), Value::String(key)) => {
                        map.insert(key.clone(), value);
                    }
                    (Value::Array(items), Value::Number(index)) => {
                        let index = index.as_u64().unwrap_or(u64::MAX) as usize;
                        if index < items.len() {
                            items[index] = value;
                        } else if index == items.len() {
                            items.push(value);
                        } else {
                            anyhow::bail!("journal set index out of range: {index}");
                        }
                    }
                    _ => anyhow::bail!("journal set path does not match state shape"),
                }
            }
            "del" => {
                let (last, parent_path) = path
                    .split_last()
                    .ok_or_else(|| anyhow::anyhow!("journal del path empty"))?;
                let parent = journal_navigate_mut(state, parent_path)?;
                match (parent, last) {
                    (Value::Object(map), Value::String(key)) => {
                        map.remove(key);
                    }
                    (Value::Array(items), Value::Number(index)) => {
                        let index = index.as_u64().unwrap_or(u64::MAX) as usize;
                        if index < items.len() {
                            items.remove(index);
                        }
                    }
                    _ => anyhow::bail!("journal del path does not match state shape"),
                }
            }
            "splice" => {
                let start = parts
                    .get(2)
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow::anyhow!("journal splice start missing"))?
                    as usize;
                let delete_count = parts
                    .get(3)
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow::anyhow!("journal splice count missing"))?
                    as usize;
                let inserted = parts
                    .get(4)
                    .and_then(Value::as_array)
                    .ok_or_else(|| anyhow::anyhow!("journal splice items missing"))?;
                let target = journal_navigate_mut(state, path)?;
                let Value::Array(items) = target else {
                    anyhow::bail!("journal splice target is not an array");
                };
                if start > items.len() || start + delete_count > items.len() {
                    anyhow::bail!("journal splice range out of bounds");
                }
                items.splice(start..start + delete_count, inserted.iter().cloned());
            }
            other => anyhow::bail!("unknown journal op: {other}"),
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct JournalEntry {
    v: u32,
    seq: u64,
    base: String,
    result: String,
    ops: Vec<Value>,
    checksum: String,
}

fn journal_checksum(base: &str, result: &str, ops: &[Value]) -> String {
    let ops_json = serde_json::to_string(ops).unwrap_or_default();
    hex::encode(Sha256::digest(
        format!("{base}:{result}:{ops_json}").as_bytes(),
    ))
}

struct JournalTail {
    seq: u64,
    last_result: Option<String>,
    file_len: u64,
    valid_len: u64,
    torn: bool,
}

/// Inspect only the journal tail (last complete line), expanding
/// the read window for a single huge entry. The hot append path
/// never re-reads the whole journal.
fn journal_tail(path: &std::path::Path) -> Result<JournalTail> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(JournalTail {
                seq: 0,
                last_result: None,
                file_len: 0,
                valid_len: 0,
                torn: false,
            });
        }
        Err(error) => return Err(error.into()),
    };
    let file_len = file.metadata()?.len();
    if file_len == 0 {
        return Ok(JournalTail {
            seq: 0,
            last_result: None,
            file_len: 0,
            valid_len: 0,
            torn: false,
        });
    }
    let mut window: u64 = 64 * 1024;
    loop {
        let start = file_len.saturating_sub(window);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::with_capacity((file_len - start) as usize);
        file.read_to_end(&mut bytes)?;
        let ends_with_newline = bytes.last() == Some(&b'\n');
        // Byte offset (absolute) just past the last newline.
        let valid_len = if ends_with_newline {
            file_len
        } else {
            match bytes.iter().rposition(|byte| *byte == b'\n') {
                Some(position) => start + position as u64 + 1,
                None if start == 0 => 0,
                None => {
                    window = window.saturating_mul(4);
                    continue;
                }
            }
        };
        if valid_len == 0 {
            return Ok(JournalTail {
                seq: 0,
                last_result: None,
                file_len,
                valid_len: 0,
                torn: true,
            });
        }
        // Last complete line within the window; if the window cut
        // into it, widen and retry.
        let complete = &bytes[..(valid_len - start) as usize];
        let line_start = complete[..complete.len() - 1]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|position| position + 1);
        let Some(line_start) = line_start.or(if start == 0 { Some(0) } else { None }) else {
            window = window.saturating_mul(4);
            continue;
        };
        let line = &complete[line_start..complete.len() - 1];
        let entry: JournalEntry = serde_json::from_slice(line)
            .map_err(|error| anyhow::anyhow!("engagement journal tail corrupt: {error}"))?;
        if entry.checksum != journal_checksum(&entry.base, &entry.result, &entry.ops) {
            anyhow::bail!("engagement journal tail checksum mismatch");
        }
        return Ok(JournalTail {
            seq: entry.seq,
            last_result: Some(entry.result),
            file_len,
            valid_len,
            torn: !ends_with_newline,
        });
    }
}

/// Parse every complete journal line. A torn final segment (no
/// trailing newline) is dropped; corruption in a complete line is
/// an error.
fn journal_entries(path: &std::path::Path) -> Result<Vec<JournalEntry>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let complete_len = if bytes.last() == Some(&b'\n') {
        bytes.len()
    } else {
        bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|position| position + 1)
            .unwrap_or(0)
    };
    let mut entries = Vec::new();
    for line in bytes[..complete_len].split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let entry: JournalEntry = serde_json::from_slice(line)
            .map_err(|error| anyhow::anyhow!("engagement journal corrupt: {error}"))?;
        if entry.v != 1
            || entry.checksum != journal_checksum(&entry.base, &entry.result, &entry.ops)
        {
            anyhow::bail!("engagement journal entry failed verification");
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Replay one journal candidate over `snapshot`. `Ok(None)` means
/// the chain diverges from this snapshot (snapshot replaced by a
/// foreign/older writer, or this journal belongs to the `.bak`
/// snapshot) and the caller should try the next candidate.
fn journal_replay_candidate(snapshot: &Value, entries: &[JournalEntry]) -> Result<Option<Value>> {
    let mut current = snapshot.clone();
    let mut current_hash = journal_state_hash(&current);
    let mut index = 0;
    while index < entries.len() {
        let entry = &entries[index];
        if entry.base == current_hash {
            journal_apply(&mut current, &entry.ops)?;
            current_hash = journal_state_hash(&current);
            if current_hash != entry.result {
                anyhow::bail!("engagement journal replay hash mismatch");
            }
            index += 1;
        } else if entries[index..]
            .iter()
            .any(|later| later.result == current_hash)
        {
            // Stale pre-compaction journal: the snapshot already
            // includes entries up to the matching result (crash
            // between snapshot rename and journal rotation).
            while index < entries.len() && entries[index].result != current_hash {
                index += 1;
            }
            index += 1;
        } else {
            return Ok(None);
        }
    }
    Ok(Some(current))
}

/// Snapshot + journal (falling back to the rotated journal, which
/// is the chain that applies over a `.bak`-recovered snapshot).
fn journal_replay(snapshot_path: &std::path::Path, snapshot: Value) -> Result<Value> {
    let mut first_error: Option<anyhow::Error> = None;
    let mut empty_match: Option<Value> = None;
    for (index, candidate) in [
        journal_path(snapshot_path),
        journal_backup_path(snapshot_path),
    ]
    .into_iter()
    .enumerate()
    {
        let entries = match journal_entries(&candidate) {
            Ok(entries) => entries,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                continue;
            }
        };
        let is_empty = entries.is_empty();
        match journal_replay_candidate(&snapshot, &entries) {
            Ok(Some(value)) => {
                // An empty main journal is ambiguous after compaction: it
                // matches the current snapshot, but a rotated backup journal
                // may be the real chain for an older `.bak` snapshot. Prefer
                // a non-empty chaining candidate when present.
                if is_empty && index == 0 {
                    empty_match = Some(value);
                    continue;
                }
                return Ok(value);
            }
            Ok(None) => continue,
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if let Some(value) = empty_match {
        return Ok(value);
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    // Both chains diverge from the snapshot: a foreign writer
    // replaced the snapshot whole (old binary) or recovery
    // restored a snapshot neither journal belongs to. The snapshot
    // is the newest whole state available — serve it (the old
    // `.bak` recovery contract) and let the next transaction
    // compact, resyncing snapshot and journal.
    eprintln!(
        "warning: engagement journal does not chain onto the snapshot; serving snapshot, next transaction compacts"
    );
    Ok(snapshot)
}

/// Bytes actually written (journal line or snapshot) and whether
/// compaction ran; asserted by tests, available for logging.
#[allow(dead_code)]
struct JournalPersistOutcome {
    bytes_written: u64,
    compacted: bool,
}

/// Rewrite the snapshot whole and rotate the journal to `.bak`.
/// Crash points: before the snapshot rename nothing changed;
/// between rename and rotation replay skips the stale journal by
/// result hash; after rotation the fresh journal is empty.
fn journal_compact(
    snapshot_path: &std::path::Path,
    after: &Value,
) -> Result<JournalPersistOutcome> {
    crate::storage::write_json_fast_secret(snapshot_path, after)?;
    let journal = journal_path(snapshot_path);
    let backup = journal_backup_path(snapshot_path);
    if journal.exists() {
        let _ = std::fs::remove_file(&backup);
        if crate::alphacode_storage::rename_replacing(&journal, &backup).is_err() {
            // Rotation failed (cross-device, locked): truncating
            // still resyncs; only the `.bak` replay chain is lost.
            let _ = std::fs::remove_file(&journal);
        } else {
            let _ = crate::alphacode_core::fs::set_permissions_owner_only(&backup);
        }
    }
    // Fresh empty journal, owner-only before any secret diff lands.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&journal)?;
    crate::alphacode_core::fs::set_permissions_owner_only(&journal)?;
    file.sync_data()?;
    let mut bytes = Vec::new();
    canonical_json_bytes(after, &mut bytes);
    Ok(JournalPersistOutcome {
        bytes_written: bytes.len() as u64,
        compacted: true,
    })
}

/// Persist one transaction: append its diff to the journal, or
/// compact when the journal is due / diverged / the diff is bigger
/// than the snapshot. A no-change transaction writes nothing.
fn journal_persist(
    snapshot_path: &std::path::Path,
    before: &Value,
    after: &Value,
) -> Result<JournalPersistOutcome> {
    use std::io::{Seek as _, SeekFrom, Write as _};
    if before == after {
        return Ok(JournalPersistOutcome {
            bytes_written: 0,
            compacted: false,
        });
    }
    let base = journal_state_hash(before);
    let result = journal_state_hash(after);
    let mut ops = Vec::new();
    journal_diff(before, after, &mut Vec::new(), &mut ops);
    let journal = journal_path(snapshot_path);
    let tail = journal_tail(&journal)?;
    let snapshot_len = std::fs::metadata(snapshot_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let entry = JournalEntry {
        v: 1,
        seq: tail.seq + 1,
        checksum: journal_checksum(&base, &result, &ops),
        base: base.clone(),
        result,
        ops,
    };
    let mut line = serde_json::to_vec(&entry)?;
    line.push(b'\n');
    let diverged = tail.last_result.as_deref().is_some_and(|last| last != base);
    let due = tail.seq >= JOURNAL_COMPACT_MAX_ENTRIES
        || tail.file_len + line.len() as u64 > JOURNAL_COMPACT_MIN_BYTES.max(snapshot_len)
        || (snapshot_len > 0 && line.len() as u64 > snapshot_len);
    if diverged || due {
        return journal_compact(snapshot_path, after);
    }
    if let Some(parent) = journal.parent() {
        std::fs::create_dir_all(parent)?;
        crate::alphacode_core::fs::set_directory_permissions_owner_only(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&journal)?;
    crate::alphacode_core::fs::set_permissions_owner_only(&journal)?;
    if tail.torn {
        // Drop the unacknowledged torn tail before appending.
        file.set_len(tail.valid_len)?;
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(&line)?;
    // Stronger than the old fast rename (no fsync): the append is
    // the crash point reserve-before-side-effect relies on.
    file.sync_data()?;
    Ok(JournalPersistOutcome {
        bytes_written: line.len() as u64,
        compacted: false,
    })
}

#[cfg(test)]
mod journal_tests {
    use super::*;

    fn big_state(exchanges: usize) -> Value {
        let exchanges: Vec<Value> = (0..exchanges)
            .map(|index| {
                json!({
                    "method": "GET",
                    "url": format!("https://example.com/items/{index}"),
                    "status": 200,
                    "response_body": "x".repeat(2048),
                })
            })
            .collect();
        json!({
            "version": 1,
            "exchanges": exchanges,
            "calls": {"call-1": {"status": "done"}},
            "counter": 0,
        })
    }

    #[test]
    fn diff_apply_round_trip_and_bytes_per_call() {
        let before = big_state(500);
        let mut after = before.clone();
        after["counter"] = json!(1);
        after["calls"]["call-2"] = json!({"status": "reserved"});
        after["exchanges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"method": "POST", "url": "https://example.com/login", "status": 403, "response_body": "y".repeat(512)}));

        let mut ops = Vec::new();
        journal_diff(&before, &after, &mut Vec::new(), &mut ops);
        let mut applied = before.clone();
        journal_apply(&mut applied, &ops).unwrap();
        assert_eq!(applied, after);

        // Structural bytes/call: whole-state rewrite vs journal line.
        let snapshot_bytes = serde_json::to_vec(&after).unwrap().len();
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("state.json");
        crate::storage::write_json_fast_secret(&snapshot, &before).unwrap();
        let outcome = journal_persist(&snapshot, &before, &after).unwrap();
        assert!(!outcome.compacted);
        assert!(
            outcome.bytes_written * 50 < snapshot_bytes as u64,
            "journal {} bytes vs snapshot {} bytes",
            outcome.bytes_written,
            snapshot_bytes
        );
        // Replay from snapshot + journal reproduces the state.
        let replayed = journal_replay(&snapshot, before.clone()).unwrap();
        assert_eq!(replayed, after);
    }

    #[test]
    fn migration_torn_tail_and_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("state.json");
        // Pre-journal checkpoint: snapshot only.
        let mut state = big_state(4);
        crate::storage::write_json_fast_secret(&snapshot, &state).unwrap();
        assert!(!journal_path(&snapshot).exists());

        for counter in 1..=3 {
            let before = state.clone();
            state["counter"] = json!(counter);
            let outcome = journal_persist(&snapshot, &before, &state).unwrap();
            assert!(!outcome.compacted);
        }
        let on_disk: Value = crate::storage::read_json(&snapshot).unwrap();
        assert_eq!(journal_replay(&snapshot, on_disk).unwrap(), state);

        // Torn final line is ignored on replay, truncated on append.
        {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(journal_path(&snapshot))
                .unwrap();
            file.write_all(b"{\"v\":1,\"seq\":99,\"bas").unwrap();
        }
        let on_disk: Value = crate::storage::read_json(&snapshot).unwrap();
        assert_eq!(journal_replay(&snapshot, on_disk).unwrap(), state);
        let before = state.clone();
        state["counter"] = json!(4);
        journal_persist(&snapshot, &before, &state).unwrap();
        let on_disk: Value = crate::storage::read_json(&snapshot).unwrap();
        assert_eq!(journal_replay(&snapshot, on_disk).unwrap(), state);

        // Compaction rewrites the snapshot, rotates the journal,
        // and the rotated chain replays over the `.bak` snapshot.
        let bak_snapshot: Value = crate::storage::read_json(&snapshot).unwrap();
        let outcome = journal_compact(&snapshot, &state).unwrap();
        assert!(outcome.compacted);
        assert_eq!(std::fs::metadata(journal_path(&snapshot)).unwrap().len(), 0);
        let on_disk: Value = crate::storage::read_json(&snapshot).unwrap();
        assert_eq!(on_disk, state);
        assert_eq!(journal_replay(&snapshot, on_disk).unwrap(), state);
        // `.bak` recovery shape: older snapshot + rotated journal.
        assert_eq!(journal_replay(&snapshot, bak_snapshot).unwrap(), state);

        // No-change transaction writes nothing.
        let outcome = journal_persist(&snapshot, &state, &state).unwrap();
        assert_eq!(outcome.bytes_written, 0);
    }

    #[test]
    fn diverged_journal_compacts_and_resyncs() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("state.json");
        let mut state = big_state(2);
        crate::storage::write_json_fast_secret(&snapshot, &state).unwrap();
        let before = state.clone();
        state["counter"] = json!(1);
        journal_persist(&snapshot, &before, &state).unwrap();
        // Foreign writer replaced the snapshot whole; the next
        // transaction's base no longer chains onto the journal.
        let foreign = big_state(3);
        crate::storage::write_json_fast_secret(&snapshot, &foreign).unwrap();
        let mut next = foreign.clone();
        next["counter"] = json!(7);
        let outcome = journal_persist(&snapshot, &foreign, &next).unwrap();
        assert!(outcome.compacted);
        let on_disk: Value = crate::storage::read_json(&snapshot).unwrap();
        assert_eq!(journal_replay(&snapshot, on_disk).unwrap(), next);
    }
}
