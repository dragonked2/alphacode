//! Depth tests for session persistence: snapshot + journal replay,
//! corrupt-line quarantine/salvage, persist-state dirty tracking, and
//! session identity/title derivation. Complements `session_tests`.

use super::journal::{
    JournalAppend, SessionJournalEntry, SessionJournalMeta, StartupJournalEntry,
    meta_equal_ignoring_timestamps, metadata_requires_snapshot,
};
use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// Named mutation cases for the metadata snapshot field table.
type MetaMutationCases<'a> = Vec<(&'a str, Box<dyn Fn(&mut SessionJournalMeta)>)>;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = format!(
            "alphacode-session-depth-{label}-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn snapshot_path(&self) -> PathBuf {
        self.path.join("session_depth.json")
    }

    fn journal_path(&self) -> PathBuf {
        session_journal_path_from_snapshot(&self.snapshot_path())
    }

    fn write_snapshot(&self, session: &Session) {
        std::fs::write(
            self.snapshot_path(),
            serde_json::to_string(session).expect("serialize session"),
        )
        .expect("write snapshot");
    }

    fn write_journal(&self, contents: &str) {
        std::fs::write(self.journal_path(), contents).expect("write journal");
    }

    fn load(&self) -> anyhow::Result<Session> {
        Session::load_from_path(&self.snapshot_path())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn text_block(text: &str) -> ContentBlock {
    ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    }
}

fn stored(id: &str, role: Role, text: &str) -> StoredMessage {
    StoredMessage {
        id: id.to_string(),
        role,
        content: vec![text_block(text)],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    }
}

fn base_session() -> Session {
    let mut session = Session::create_with_id(
        "session_depth".to_string(),
        None,
        Some("Depth session".to_string()),
    );
    session.working_dir = Some("/work/project".to_string());
    session.append_stored_message(stored("m1", Role::User, "first question"));
    session.append_stored_message(stored("m2", Role::Assistant, "first answer"));
    session
}

fn entry_line(meta_source: &Session, append: Vec<StoredMessage>) -> String {
    let entry = SessionJournalEntry {
        meta: meta_source.journal_meta(),
        append_messages: append,
        append_env_snapshots: Vec::new(),
        append_memory_injections: Vec::new(),
        append_replay_events: Vec::new(),
    };
    serde_json::to_string(&entry).expect("serialize journal entry")
}

fn previews(session: &Session) -> Vec<String> {
    session
        .messages
        .iter()
        .map(|message| message.content_preview())
        .collect()
}

#[test]
fn snapshot_round_trip_through_load_from_path() {
    let dir = TempDir::new("roundtrip");
    let mut session = base_session();
    session.custom_title = Some("Renamed ✓".to_string());
    session.model = Some("model-x".to_string());
    session.compaction = Some(StoredCompactionState {
        summary_text: "earlier work".to_string(),
        openai_encrypted_content: None,
        covers_up_to_turn: 4,
        original_turn_count: 12,
        compacted_count: 8,
    });
    session.status = SessionStatus::Closed;
    session.saved = true;
    session.save_label = Some("keep".to_string());
    dir.write_snapshot(&session);

    let loaded = dir.load().expect("load snapshot");
    assert_eq!(loaded.id, "session_depth");
    assert_eq!(loaded.schema_version, SESSION_SCHEMA_VERSION);
    assert_eq!(loaded.display_title(), Some("Renamed ✓"));
    assert_eq!(loaded.model.as_deref(), Some("model-x"));
    assert_eq!(loaded.status, SessionStatus::Closed);
    assert!(loaded.saved);
    assert_eq!(loaded.save_label.as_deref(), Some("keep"));
    assert_eq!(previews(&loaded), vec!["first question", "first answer"]);
    let compaction = loaded.compaction.as_ref().expect("compaction survives");
    assert_eq!(compaction.compacted_count, 8);
    // A clean load has nothing unpersisted.
    assert!(!loaded.has_unpersisted_changes());
}

#[test]
fn load_from_path_rejects_missing_corrupt_and_empty_snapshots() {
    let dir = TempDir::new("bad-snapshot");
    assert!(dir.load().is_err(), "missing snapshot must error");

    std::fs::write(dir.snapshot_path(), "{not json").unwrap();
    assert!(dir.load().is_err(), "corrupt snapshot must error");

    std::fs::write(dir.snapshot_path(), "").unwrap();
    assert!(dir.load().is_err(), "empty snapshot must error");

    std::fs::write(dir.snapshot_path(), "{}").unwrap();
    assert!(dir.load().is_err(), "fieldless snapshot must error");
}

#[test]
fn journal_append_replays_messages_in_order_and_meta_wins() {
    let dir = TempDir::new("journal-order");
    let session = base_session();
    dir.write_snapshot(&session);

    let mut meta_source = base_session();
    meta_source.title = Some("Updated title".to_string());
    meta_source.model = Some("model-y".to_string());
    meta_source.status = SessionStatus::Compacted;
    let first = entry_line(
        &meta_source,
        vec![stored("m3", Role::User, "second question")],
    );
    let second = entry_line(
        &meta_source,
        vec![
            stored("m4", Role::Assistant, "second answer"),
            stored("m5", Role::User, "third question"),
        ],
    );
    dir.write_journal(&format!("{first}\n{second}\n"));

    let loaded = dir.load().expect("load with journal");
    assert_eq!(
        previews(&loaded),
        vec![
            "first question",
            "first answer",
            "second question",
            "second answer",
            "third question"
        ]
    );
    assert_eq!(loaded.title.as_deref(), Some("Updated title"));
    assert_eq!(loaded.model.as_deref(), Some("model-y"));
    assert_eq!(loaded.status, SessionStatus::Compacted);
    assert!(!loaded.has_unpersisted_changes());
}

#[test]
fn journal_replays_env_memory_and_replay_vectors() {
    let dir = TempDir::new("journal-vectors");
    let session = base_session();
    dir.write_snapshot(&session);

    let entry = SessionJournalEntry {
        meta: session.journal_meta(),
        append_messages: Vec::new(),
        append_env_snapshots: vec![env_snapshot("journal")],
        append_memory_injections: vec![StoredMemoryInjection {
            summary: "recalled".to_string(),
            content: "a fact".to_string(),
            count: 1,
            memory_ids: vec!["mem-1".to_string()],
            age_ms: Some(5),
            before_message: Some(2),
            timestamp: Utc::now(),
        }],
        append_replay_events: vec![StoredReplayEvent {
            timestamp: Utc::now(),
            kind: StoredReplayEventKind::DisplayMessage {
                role: "system".to_string(),
                title: None,
                content: "notice".to_string(),
            },
        }],
    };
    dir.write_journal(&format!("{}\n", serde_json::to_string(&entry).unwrap()));

    let loaded = dir.load().expect("load");
    assert_eq!(loaded.env_snapshots.len(), 1);
    assert_eq!(loaded.env_snapshots[0].reason, "journal");
    assert_eq!(loaded.memory_injections.len(), 1);
    assert_eq!(loaded.injected_memory_ids(), vec!["mem-1".to_string()]);
    assert_eq!(loaded.replay_events.len(), 1);
}

#[test]
fn corrupt_journal_line_is_quarantined_and_later_entries_survive() {
    let dir = TempDir::new("journal-corrupt");
    let session = base_session();
    dir.write_snapshot(&session);
    let first = entry_line(&session, vec![stored("m3", Role::User, "kept one")]);
    let second = entry_line(&session, vec![stored("m4", Role::User, "kept two")]);
    dir.write_journal(&format!("{first}\nthis is not json\n{second}\n"));

    let loaded = dir.load().expect("corrupt line must not fail the load");
    assert_eq!(
        previews(&loaded),
        vec!["first question", "first answer", "kept one", "kept two"]
    );
    // The corrupt journal is backed up for forensics...
    let backup = dir.path.join("session_depth.journal.corrupt.jsonl");
    assert!(backup.exists(), "expected quarantine backup at {backup:?}");
    assert!(
        std::fs::read_to_string(&backup)
            .unwrap()
            .contains("this is not json")
    );
    // ...and the next save is forced to checkpoint the salvaged state.
    assert!(loaded.has_unpersisted_changes());
}

#[test]
fn torn_final_journal_line_is_dropped_without_losing_earlier_entries() {
    let dir = TempDir::new("journal-torn");
    let session = base_session();
    dir.write_snapshot(&session);
    let first = entry_line(&session, vec![stored("m3", Role::User, "complete")]);
    let second = entry_line(&session, vec![stored("m4", Role::User, "torn away")]);
    // Writer died mid-append: no trailing newline, truncated JSON.
    dir.write_journal(&format!("{first}\n{}", &second[..second.len() / 2]));

    let loaded = dir.load().expect("load");
    assert_eq!(
        previews(&loaded),
        vec!["first question", "first answer", "complete"]
    );
    assert!(loaded.has_unpersisted_changes());
}

#[test]
fn glued_journal_entries_on_one_line_are_both_salvaged() {
    let dir = TempDir::new("journal-glued");
    let session = base_session();
    dir.write_snapshot(&session);
    let first = entry_line(&session, vec![stored("m3", Role::User, "glued one")]);
    let second = entry_line(&session, vec![stored("m4", Role::User, "glued two")]);
    // A torn append left no newline, so the next entry landed on the same line.
    dir.write_journal(&format!("{first}{second}\n"));

    let loaded = dir.load().expect("load");
    assert_eq!(
        previews(&loaded),
        vec!["first question", "first answer", "glued one", "glued two"]
    );
}

#[test]
fn torn_fragment_glued_to_complete_entry_salvages_the_complete_one() {
    let dir = TempDir::new("journal-torn-glued");
    let session = base_session();
    dir.write_snapshot(&session);
    let complete = entry_line(&session, vec![stored("m3", Role::User, "survivor")]);
    dir.write_journal(&format!("{{\"meta\":{{\"title\":\"tor{complete}\n"));

    let loaded = dir.load().expect("load");
    assert_eq!(
        previews(&loaded),
        vec!["first question", "first answer", "survivor"]
    );
}

#[test]
fn blank_journal_lines_are_not_corruption() {
    let dir = TempDir::new("journal-blank");
    let session = base_session();
    dir.write_snapshot(&session);
    let entry = entry_line(&session, vec![stored("m3", Role::User, "after blanks")]);
    dir.write_journal(&format!("\n\n{entry}\n\n   \n"));

    let loaded = dir.load().expect("load");
    assert_eq!(previews(&loaded).len(), 3);
    assert!(
        !dir.path
            .join("session_depth.journal.corrupt.jsonl")
            .exists()
    );
    assert!(!loaded.has_unpersisted_changes());
}

#[test]
fn missing_journal_file_loads_snapshot_only() {
    let dir = TempDir::new("journal-missing");
    dir.write_snapshot(&base_session());
    assert!(!dir.journal_path().exists());
    let loaded = dir.load().expect("load");
    assert_eq!(loaded.messages.len(), 2);
}

#[test]
fn journal_route_api_method_distinguishes_omitted_from_cleared() {
    let dir = TempDir::new("journal-route");
    let mut session = base_session();
    session.route_api_method = Some("route-a".to_string());
    dir.write_snapshot(&session);

    let line = entry_line(&session, Vec::new());
    let mut value: serde_json::Value = serde_json::from_str(&line).unwrap();

    // Legacy entry without the field: snapshot route is preserved.
    value["meta"]
        .as_object_mut()
        .unwrap()
        .remove("route_api_method");
    dir.write_journal(&format!("{value}\n"));
    assert_eq!(
        dir.load().unwrap().route_api_method.as_deref(),
        Some("route-a")
    );

    // Explicit null: the route was cleared and must replace the snapshot.
    value["meta"]["route_api_method"] = serde_json::Value::Null;
    dir.write_journal(&format!("{value}\n"));
    assert_eq!(dir.load().unwrap().route_api_method, None);

    // A new route replaces the old one.
    value["meta"]["route_api_method"] = serde_json::json!("route-b");
    dir.write_journal(&format!("{value}\n"));
    assert_eq!(
        dir.load().unwrap().route_api_method.as_deref(),
        Some("route-b")
    );
}

#[test]
fn journal_schema_version_legacy_zero_and_newer_refusal() {
    let dir = TempDir::new("journal-schema");
    let session = base_session();
    dir.write_snapshot(&session);
    let line = entry_line(&session, Vec::new());
    let mut value: serde_json::Value = serde_json::from_str(&line).unwrap();

    // Legacy journal entries (version 0) must not downgrade the snapshot.
    value["meta"]["schema_version"] = serde_json::json!(0);
    dir.write_journal(&format!("{value}\n"));
    assert_eq!(dir.load().unwrap().schema_version, SESSION_SCHEMA_VERSION);

    // A journal written by a newer build is refused.
    value["meta"]["schema_version"] = serde_json::json!(SESSION_SCHEMA_VERSION + 1);
    dir.write_journal(&format!("{value}\n"));
    let error = dir
        .load()
        .expect_err("newer journal schema must be refused");
    assert!(
        error.to_string().contains("newer"),
        "unexpected error: {error}"
    );
}

#[test]
fn newer_snapshot_schema_is_refused_and_file_left_untouched() {
    let dir = TempDir::new("snapshot-schema");
    let mut session = base_session();
    session.schema_version = SESSION_SCHEMA_VERSION + 1;
    dir.write_snapshot(&session);
    let before = std::fs::read(dir.snapshot_path()).unwrap();

    assert!(dir.load().is_err());
    assert_eq!(std::fs::read(dir.snapshot_path()).unwrap(), before);

    // Saving such a session is refused before anything touches disk.
    let mut session = base_session();
    session.schema_version = SESSION_SCHEMA_VERSION + 1;
    assert!(session.save().is_err());
}

#[test]
fn journal_entry_wire_format_omits_empty_vectors_and_puts_meta_first() {
    let session = base_session();
    let owned = SessionJournalEntry {
        meta: session.journal_meta(),
        append_messages: vec![stored("m3", Role::User, "hello")],
        append_env_snapshots: Vec::new(),
        append_memory_injections: Vec::new(),
        append_replay_events: Vec::new(),
    };
    let bytes = serde_json::to_vec(&owned).unwrap();
    assert!(bytes.starts_with(b"{\"meta\":"));
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(!text.contains("append_env_snapshots"), "{text}");
    assert!(!text.contains("append_memory_injections"), "{text}");
    assert!(!text.contains("append_replay_events"), "{text}");
    assert!(text.contains("append_messages"), "{text}");

    // The borrowed append serializer produces identical bytes when populated.
    let borrowed = JournalAppend {
        meta: &owned.meta,
        append_messages: &owned.append_messages,
        append_env_snapshots: &owned.append_env_snapshots,
        append_memory_injections: &owned.append_memory_injections,
        append_replay_events: &owned.append_replay_events,
    };
    assert_eq!(serde_json::to_vec(&borrowed).unwrap(), bytes);
}

#[test]
fn startup_journal_entry_skips_heavy_vectors() {
    let session = base_session();
    let owned = SessionJournalEntry {
        meta: session.journal_meta(),
        append_messages: vec![stored("m3", Role::User, "hello")],
        append_env_snapshots: vec![env_snapshot("heavy")],
        append_memory_injections: vec![StoredMemoryInjection {
            summary: "s".to_string(),
            content: "c".to_string(),
            count: 1,
            memory_ids: Vec::new(),
            age_ms: None,
            before_message: None,
            timestamp: Utc::now(),
        }],
        append_replay_events: Vec::new(),
    };
    let bytes = serde_json::to_vec(&owned).unwrap();
    let startup: StartupJournalEntry = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(startup.append_messages.len(), 1);
    assert!(startup.append_replay_events.is_empty());
    assert_eq!(startup.meta.title, owned.meta.title);
}

#[test]
fn metadata_requires_snapshot_field_table() {
    let session = base_session();
    let base = session.journal_meta();

    let requiring: MetaMutationCases<'_> = vec![
        ("parent_id", Box::new(|m| m.parent_id = Some("p".into()))),
        ("title", Box::new(|m| m.title = Some("t".into()))),
        (
            "custom_title",
            Box::new(|m| m.custom_title = Some("t".into())),
        ),
        (
            "provider_key",
            Box::new(|m| m.provider_key = Some("k".into())),
        ),
        (
            "route_api_method",
            Box::new(|m| m.route_api_method = Some(Some("r".into()))),
        ),
        (
            "reasoning_effort",
            Box::new(|m| m.reasoning_effort = Some("high".into())),
        ),
        (
            "subagent_model",
            Box::new(|m| m.subagent_model = Some("m".into())),
        ),
        (
            "improve_mode",
            Box::new(|m| m.improve_mode = Some(SessionImproveMode::ImproveRun)),
        ),
        (
            "autoreview",
            Box::new(|m| m.autoreview_enabled = Some(true)),
        ),
        ("autojudge", Box::new(|m| m.autojudge_enabled = Some(true))),
        ("is_canary", Box::new(|m| m.is_canary = true)),
        (
            "testing_build",
            Box::new(|m| m.testing_build = Some("b".into())),
        ),
        (
            "working_dir",
            Box::new(|m| m.working_dir = Some("/x".into())),
        ),
        (
            "short_name",
            Box::new(|m| m.short_name = Some("fox".into())),
        ),
        ("status", Box::new(|m| m.status = SessionStatus::Closed)),
        ("is_debug", Box::new(|m| m.is_debug = true)),
        ("saved", Box::new(|m| m.saved = true)),
        ("save_label", Box::new(|m| m.save_label = Some("l".into()))),
    ];
    for (name, mutate) in requiring {
        let mut changed = base.clone();
        mutate(&mut changed);
        assert!(
            metadata_requires_snapshot(&base, &changed),
            "{name} should require a snapshot"
        );
    }

    // Fields carried fully by journal meta (or volatile) do not force one.
    let benign: MetaMutationCases<'_> = vec![
        (
            "updated_at",
            Box::new(|m| m.updated_at += chrono::Duration::seconds(5)),
        ),
        (
            "last_active_at",
            Box::new(|m| m.last_active_at = Some(Utc::now())),
        ),
        (
            "compaction",
            Box::new(|m| {
                m.compaction = Some(StoredCompactionState {
                    summary_text: "s".into(),
                    openai_encrypted_content: None,
                    covers_up_to_turn: 1,
                    original_turn_count: 2,
                    compacted_count: 1,
                })
            }),
        ),
        (
            "provider_session_id",
            Box::new(|m| m.provider_session_id = Some("p".into())),
        ),
        ("model", Box::new(|m| m.model = Some("m".into()))),
        ("last_pid", Box::new(|m| m.last_pid = Some(99))),
        ("schema_version", Box::new(|m| m.schema_version += 1)),
        (
            "output_language",
            Box::new(|m| m.output_language = Some("en".into())),
        ),
    ];
    for (name, mutate) in benign {
        let mut changed = base.clone();
        mutate(&mut changed);
        assert!(
            !metadata_requires_snapshot(&base, &changed),
            "{name} should not require a snapshot"
        );
    }
    assert!(!metadata_requires_snapshot(&base, &base.clone()));
}

#[test]
fn meta_equal_ignoring_timestamps_covers_both_timestamp_fields() {
    let session = base_session();
    let base = session.journal_meta();
    let mut changed = base.clone();
    changed.updated_at += chrono::Duration::hours(1);
    changed.last_active_at = Some(Utc::now());
    assert!(meta_equal_ignoring_timestamps(&base, &changed));
    changed.model = Some("other".to_string());
    assert!(!meta_equal_ignoring_timestamps(&base, &changed));
    assert!(meta_equal_ignoring_timestamps(&base, &base.clone()));
}

#[test]
fn persist_state_dirty_tracking_lifecycle() {
    let mut session = base_session();
    session.reset_persist_state(true);
    assert!(!session.has_unpersisted_changes());

    session.add_message(Role::User, vec![text_block("new")]);
    assert!(session.has_unpersisted_changes());
    session.reset_persist_state(true);
    assert!(!session.has_unpersisted_changes());

    // Metadata-only changes count as unpersisted.
    session.rename_title(Some("New name".to_string()));
    assert!(session.has_unpersisted_changes());
    session.reset_persist_state(true);

    // Truncating to the current length is a no-op; shrinking is not.
    let len = session.messages.len();
    session.truncate_messages(len);
    session.truncate_messages(len + 10);
    assert!(!session.has_unpersisted_changes());
    session.truncate_messages(len - 1);
    assert!(session.has_unpersisted_changes());
    session.reset_persist_state(true);

    session.insert_message(0, stored("mx", Role::User, "inserted"));
    assert!(session.has_unpersisted_changes());
    session.reset_persist_state(true);

    session.replace_messages(vec![stored("only", Role::User, "only")]);
    assert!(session.has_unpersisted_changes());
}

#[test]
fn title_derivation_precedence_and_trimming() {
    let mut session = Session::create_with_id(
        "session_fox_123".to_string(),
        None,
        Some("Generated".to_string()),
    );
    assert_eq!(session.display_title(), Some("Generated"));
    assert_eq!(session.display_title_or_name(), "Generated");

    session.rename_title(Some("  Custom name  ".to_string()));
    assert_eq!(session.display_title(), Some("Custom name"));
    // Regenerating the title never overrides an explicit rename.
    session.set_generated_title(Some("Regenerated".to_string()));
    assert_eq!(session.display_title(), Some("Custom name"));
    assert_eq!(session.title.as_deref(), Some("Regenerated"));

    // Clearing the rename falls back to the generated title.
    session.rename_title(Some("   ".to_string()));
    assert_eq!(session.custom_title, None);
    assert_eq!(session.display_title(), Some("Regenerated"));

    session.set_generated_title(None);
    assert_eq!(session.display_title(), None);
    // With no title at all the memorable name is the label.
    assert_eq!(session.display_title_or_name(), "fox");

    // Whitespace-only titles loaded from disk are treated as absent.
    session.custom_title = Some("  ".to_string());
    session.title = Some("Real".to_string());
    assert_eq!(session.display_title(), Some("Real"));
}

#[test]
fn display_name_derivation_from_id_shapes() {
    let memorable = Session::create_with_id("session_fox_123".to_string(), None, None);
    assert_eq!(memorable.short_name.as_deref(), Some("fox"));
    assert_eq!(memorable.display_name(), "fox");

    let bare = Session::create_with_id("plain-id".to_string(), None, None);
    assert_eq!(bare.short_name, None);
    assert_eq!(bare.display_name(), "plain-id");

    let mut renamed = Session::create_with_id("session_fox_123".to_string(), None, None);
    renamed.short_name = Some("owl".to_string());
    assert_eq!(renamed.display_name(), "owl");

    let empty_suffix = Session::create_with_id("session_".to_string(), None, None);
    assert_eq!(empty_suffix.display_name(), "session_");
}

#[test]
fn create_with_id_defaults_are_sane() {
    let session = Session::create_with_id(
        "session_owl_9".to_string(),
        Some("parent-1".to_string()),
        None,
    );
    assert_eq!(session.parent_id.as_deref(), Some("parent-1"));
    assert_eq!(session.schema_version, SESSION_SCHEMA_VERSION);
    assert_eq!(session.status, SessionStatus::Active);
    assert!(session.messages.is_empty());
    assert_eq!(session.last_pid, Some(std::process::id()));
    assert!(session.last_active_at.is_some());
    assert!(!session.saved);
    assert!(!session.is_canary);
    assert!(session.created_at <= session.updated_at);
}

#[test]
fn provider_key_derivation_mappings() {
    let _lock = crate::storage::lock_test_env();
    let keys = [
        "ALPHACODE_RUNTIME_PROVIDER",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
        "ALPHACODE_ACTIVE_PROVIDER",
    ];
    let saved: Vec<(&str, Option<std::ffi::OsString>)> = keys
        .iter()
        .map(|key| (*key, std::env::var_os(key)))
        .collect();
    for key in keys {
        crate::alphacode_core::env::remove_var(key);
    }

    assert_eq!(
        derive_session_provider_key(" AlphaCode "),
        Some("alphacode".into())
    );
    assert_eq!(derive_session_provider_key(""), None);
    assert_eq!(derive_session_provider_key("   "), None);
    assert_eq!(derive_session_provider_key("Claude"), Some("claude".into()));
    assert_eq!(
        derive_session_provider_key("Claude CLI"),
        Some("claude".into())
    );
    assert_eq!(
        derive_session_provider_key("GitHub Copilot"),
        Some("copilot".into())
    );
    assert_eq!(
        derive_session_provider_key("Some New Provider"),
        Some("some new provider".into())
    );

    // A runtime provider in the environment wins over the display name,
    // except the generic compatible marker which falls through.
    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "Runtime-X");
    assert_eq!(
        derive_session_provider_key("Claude"),
        Some("runtime-x".into())
    );
    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "openai-compatible");
    assert_eq!(derive_session_provider_key("Claude"), Some("claude".into()));

    for (key, value) in saved {
        match value {
            Some(value) => crate::alphacode_core::env::set_var(key, value),
            None => crate::alphacode_core::env::remove_var(key),
        }
    }
}

#[test]
fn visible_conversation_filtering_and_stored_len_mapping() {
    let mut session = Session::create_with_id("session_vis".to_string(), None, None);
    session.add_message_with_display_role(
        Role::User,
        vec![text_block(
            "<system-reminder>\ninternal\n</system-reminder>",
        )],
        Some(StoredDisplayRole::System),
    );
    session.add_message(Role::User, vec![text_block("real question")]);
    session.add_message_with_display_role(
        Role::Assistant,
        vec![text_block("background note")],
        Some(StoredDisplayRole::BackgroundTask),
    );
    session.add_message(Role::Assistant, vec![text_block("real answer")]);
    // An injected reminder without a display role is still internal.
    session.add_message(
        Role::User,
        vec![text_block(
            "  <system-reminder>\nsneaky\n</system-reminder>",
        )],
    );

    assert_eq!(session.messages.len(), 5);
    assert_eq!(session.visible_conversation_message_count(), 2);
    let visible: Vec<String> = session
        .visible_conversation_messages()
        .iter()
        .map(|message| message.content_preview())
        .collect();
    assert_eq!(visible, vec!["real question", "real answer"]);

    assert!(is_internal_system_reminder_message(&session.messages[0]));
    assert!(is_internal_system_reminder_message(&session.messages[4]));
    assert!(!is_visible_conversation_message(&session.messages[2]));

    assert_eq!(session.stored_len_for_visible_conversation_message(0), None);
    assert_eq!(
        session.stored_len_for_visible_conversation_message(1),
        Some(2)
    );
    assert_eq!(
        session.stored_len_for_visible_conversation_message(2),
        Some(4)
    );
    assert_eq!(session.stored_len_for_visible_conversation_message(3), None);
}

#[test]
fn rewind_targets_follow_rendered_user_and_assistant_entries() {
    let mut session = Session::create_with_id("session_rewind".to_string(), None, None);
    session.add_message(Role::User, vec![text_block("question one")]);
    session.add_message(Role::Assistant, vec![text_block("answer one")]);
    session.add_message(Role::User, vec![text_block("question two")]);
    assert_eq!(session.rewind_target_stored_indices(), vec![0, 1, 2]);
    assert_eq!(session.rewind_target_count(), 3);

    let empty = Session::create_with_id("session_empty".to_string(), None, None);
    assert!(empty.rewind_target_stored_indices().is_empty());
    assert_eq!(empty.rewind_target_count(), 0);
}

#[test]
fn token_usage_totals_sum_and_saturate() {
    let mut session = base_session();
    assert_eq!(session.token_usage_totals().messages_with_token_usage, 0);

    session.messages[0].token_usage = Some(StoredTokenUsage {
        input_tokens: 100,
        output_tokens: 10,
        cache_read_input_tokens: Some(40),
        cache_creation_input_tokens: None,
    });
    session.messages[1].token_usage = Some(StoredTokenUsage {
        input_tokens: u64::MAX,
        output_tokens: 5,
        cache_read_input_tokens: None,
        cache_creation_input_tokens: None,
    });
    let totals = session.token_usage_totals();
    assert_eq!(totals.messages_with_token_usage, 2);
    assert_eq!(
        totals.input_tokens,
        u64::MAX,
        "saturates instead of wrapping"
    );
    assert_eq!(totals.output_tokens, 15);
    assert_eq!(totals.cache_read_input_tokens, 40);
    assert_eq!(totals.cache_creation_input_tokens, 0);
    // Only the cache-reporting message counts toward the reported-input total.
    assert_eq!(totals.cache_reported_input_tokens, 100);
}

#[test]
fn add_message_variants_assign_unique_ids_and_metadata() {
    let mut session = Session::create_with_id("session_ids".to_string(), None, None);
    let first = session.add_message(Role::User, vec![text_block("a")]);
    let second =
        session.add_message_with_duration(Role::Assistant, vec![text_block("b")], Some(250));
    let third = session.add_message_ext(
        Role::Assistant,
        vec![text_block("c")],
        None,
        Some(StoredTokenUsage {
            input_tokens: 1,
            output_tokens: 2,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
        }),
    );
    let ids: std::collections::HashSet<&String> = [&first, &second, &third].into_iter().collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(session.messages[0].id, first);
    assert!(session.messages[0].timestamp.is_some());
    assert_eq!(session.messages[1].tool_duration_ms, Some(250));
    assert_eq!(
        session.messages[2]
            .token_usage
            .as_ref()
            .map(|usage| usage.output_tokens),
        Some(2)
    );
    // Many appends keep ids unique.
    let mut all = std::collections::HashSet::new();
    for i in 0..200 {
        assert!(all.insert(session.add_message(Role::User, vec![text_block(&format!("m{i}"))])));
    }
}

fn env_snapshot(reason: &str) -> EnvSnapshot {
    EnvSnapshot {
        captured_at: Utc::now(),
        reason: reason.to_string(),
        session_id: "session_depth".to_string(),
        working_dir: None,
        provider: "example".to_string(),
        model: "model-x".to_string(),
        alphacode_version: "0.0.0".to_string(),
        alphacode_git_hash: None,
        alphacode_git_dirty: None,
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        pid: 1,
        is_selfdev: false,
        is_debug: false,
        is_canary: false,
        testing_build: None,
        working_git: None,
    }
}

#[test]
fn env_snapshots_are_capped_with_oldest_drained() {
    let mut session = base_session();
    for i in 0..10 {
        session.record_env_snapshot(env_snapshot(&format!("r{i}")));
    }
    assert_eq!(session.env_snapshots.len(), MAX_ENV_SNAPSHOTS);
    assert_eq!(session.env_snapshots[0].reason, "r2");
    assert_eq!(session.env_snapshots.last().unwrap().reason, "r9");
}

#[test]
fn memory_injection_recording_bounds_and_id_dedup() {
    let mut session = base_session();
    session.record_memory_injection(
        "first".to_string(),
        "content".to_string(),
        2,
        10,
        vec!["a".to_string(), "b".to_string()],
    );
    assert_eq!(session.memory_injections[0].before_message, Some(2));
    assert_eq!(session.memory_injections[0].age_ms, Some(10));

    session.record_memory_injection(
        "second".to_string(),
        "content".to_string(),
        1,
        10,
        vec!["b".to_string(), "c".to_string()],
    );
    let mut ids = session.injected_memory_ids();
    ids.sort();
    assert_eq!(ids, vec!["a", "b", "c"]);

    for i in 0..300 {
        session.record_memory_injection(format!("bulk-{i}"), "x".to_string(), 1, 1, Vec::new());
    }
    assert_eq!(session.memory_injections.len(), MAX_MEMORY_INJECTIONS);
    assert!(
        session.memory_injections[0].summary.starts_with("bulk-"),
        "oldest drained first: {}",
        session.memory_injections[0].summary
    );
}

#[test]
fn replay_event_recording_dedups_consecutive_status_and_plan() {
    let mut session = base_session();
    session.record_replay_display_message("system", None, "notice");
    session.record_replay_display_message("system", None, "notice");
    assert_eq!(
        session.replay_events.len(),
        2,
        "display messages always append"
    );

    session.record_swarm_status_event(Vec::new());
    session.record_swarm_status_event(Vec::new());
    assert_eq!(session.replay_events.len(), 3, "identical status deduped");

    session.record_swarm_plan_event("swarm-1".to_string(), 1, Vec::new(), Vec::new(), None);
    session.record_swarm_plan_event("swarm-1".to_string(), 1, Vec::new(), Vec::new(), None);
    assert_eq!(session.replay_events.len(), 4, "identical plan deduped");
    session.record_swarm_plan_event("swarm-1".to_string(), 2, Vec::new(), Vec::new(), None);
    assert_eq!(session.replay_events.len(), 5, "new plan version appends");

    for i in 0..1_100 {
        session.record_replay_display_message("system", None, format!("event-{i}"));
    }
    assert_eq!(session.replay_events.len(), MAX_REPLAY_EVENTS);
}

#[test]
fn fork_notice_is_hidden_from_visible_conversation() {
    let mut session = base_session();
    let visible_before = session.visible_conversation_message_count();
    session.append_fork_notice("session_parent_1", "parent-fox");
    assert_eq!(session.messages.len(), 3);
    assert_eq!(session.visible_conversation_message_count(), visible_before);
    let notice = &session.messages[2];
    assert_eq!(notice.display_role, Some(StoredDisplayRole::System));
    assert!(notice.content_preview().contains("parent-fox"));
    assert!(notice.content_preview().contains("session_parent_1"));
}

#[test]
fn saved_and_canary_flag_transitions() {
    let mut session = base_session();
    session.mark_saved(Some("important".to_string()));
    assert!(session.saved);
    assert_eq!(session.save_label.as_deref(), Some("important"));
    // Re-marking without a label keeps the existing one.
    session.mark_saved(None);
    assert_eq!(session.save_label.as_deref(), Some("important"));
    session.unmark_saved();
    assert!(!session.saved);
    assert_eq!(session.save_label, None);

    session.set_canary("build-42");
    assert!(session.is_canary);
    assert_eq!(session.testing_build.as_deref(), Some("build-42"));
    session.clear_canary();
    assert!(!session.is_canary);
    assert_eq!(session.testing_build, None);
}

#[test]
fn detect_crash_only_for_stale_or_dead_active_sessions() {
    let mut closed = base_session();
    closed.set_status(SessionStatus::Closed);
    closed.last_pid = None;
    closed.updated_at = Utc::now() - chrono::Duration::hours(2);
    assert!(!closed.detect_crash());
    assert_eq!(closed.status, SessionStatus::Closed);

    let mut alive = base_session();
    alive.set_status(SessionStatus::Active);
    alive.last_pid = Some(std::process::id());
    assert!(!alive.detect_crash());
    assert_eq!(alive.status, SessionStatus::Active);

    // No PID recorded and long stale: age heuristic marks it crashed.
    let mut stale = base_session();
    stale.id = "session_depth_stale_probe".to_string();
    stale.set_status(SessionStatus::Active);
    stale.last_pid = None;
    stale.updated_at = Utc::now() - chrono::Duration::hours(2);
    assert!(stale.detect_crash());
    assert!(matches!(stale.status, SessionStatus::Crashed { .. }));

    // No PID but recently updated: left alone.
    let mut fresh = base_session();
    fresh.set_status(SessionStatus::Active);
    fresh.last_pid = None;
    fresh.updated_at = Utc::now();
    assert!(!fresh.detect_crash());
}

#[test]
fn strip_oversized_images_at_session_level_drops_oldest_first() {
    let mut session = Session::create_with_id("session_images".to_string(), None, None);
    for len in [300usize, 300, 300] {
        session.append_stored_message(StoredMessage {
            id: format!("img-{len}-{}", session.messages.len()),
            role: Role::User,
            content: vec![ContentBlock::Image {
                media_type: "image/png".to_string(),
                data: "A".repeat(len),
            }],
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        });
    }
    session.reset_persist_state(true);
    assert_eq!(session.strip_oversized_images(900), 0);
    assert!(!session.has_unpersisted_changes());
    assert_eq!(session.strip_oversized_images(600), 1);
    assert!(matches!(
        session.messages[0].content[0],
        ContentBlock::Text { .. }
    ));
    assert!(matches!(
        session.messages[1].content[0],
        ContentBlock::Image { .. }
    ));
    assert!(session.has_unpersisted_changes(), "stripping must persist");
}

#[test]
fn session_path_helpers_derive_journal_names() {
    assert_eq!(
        session_journal_path_from_snapshot(Path::new("/data/sessions/abc.json")),
        PathBuf::from("/data/sessions/abc.journal.jsonl")
    );
    assert_eq!(
        session_journal_path_from_snapshot(Path::new("/data/sessions/a.b.c.json")),
        PathBuf::from("/data/sessions/a.b.c.journal.jsonl")
    );
    assert_eq!(
        session_journal_path_from_snapshot(Path::new("relative.json")),
        PathBuf::from("relative.journal.jsonl")
    );
    assert_eq!(
        session_path_in_dir(Path::new("/base"), "session_fox"),
        PathBuf::from("/base/sessions/session_fox.json")
    );
}

#[test]
fn debug_memory_profile_reports_counts() {
    let mut session = base_session();
    session.record_env_snapshot(env_snapshot("profile"));
    session.compaction = Some(StoredCompactionState {
        summary_text: "12345".to_string(),
        openai_encrypted_content: Some("123".to_string()),
        covers_up_to_turn: 1,
        original_turn_count: 2,
        compacted_count: 1,
    });
    let profile = session.debug_memory_profile();
    assert_eq!(profile["session_id"], "session_depth");
    assert_eq!(profile["messages"]["count"], 2);
    assert_eq!(profile["env_snapshots"]["count"], 1);
    assert_eq!(profile["compaction"]["present"], true);
    assert_eq!(profile["compaction"]["summary_text_bytes"], 5);
    assert_eq!(profile["compaction"]["encrypted_content_bytes"], 3);
    assert!(profile["totals"]["json_bytes"].as_u64().unwrap() > 0);
}

#[test]
fn large_transcript_snapshot_and_journal_round_trip() {
    let dir = TempDir::new("large");
    let mut session = Session::create_with_id("session_large".to_string(), None, None);
    for i in 0..500 {
        session.append_stored_message(stored(
            &format!("m{i}"),
            if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            },
            &format!("message {i} {}", "padding ".repeat(20)),
        ));
    }
    dir.write_snapshot(&session);
    let tail: Vec<StoredMessage> = (500..550)
        .map(|i| stored(&format!("m{i}"), Role::User, &format!("tail {i}")))
        .collect();
    dir.write_journal(&format!("{}\n", entry_line(&session, tail)));

    let loaded = dir.load().expect("load large");
    assert_eq!(loaded.messages.len(), 550);
    assert_eq!(loaded.messages[0].id, "m0");
    assert_eq!(loaded.messages[549].id, "m549");
    assert!(
        loaded.messages[250]
            .content_preview()
            .contains("message 250")
    );
}
