use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    EnvSnapshot, SessionImproveMode, SessionStatus, StoredCompactionState, StoredMemoryInjection,
    StoredMessage, StoredReplayEvent,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct SessionJournalMeta {
    /// Schema version of the writing build; `0` in legacy entries.
    #[serde(default)]
    pub(super) schema_version: u32,
    pub(super) parent_id: Option<String>,
    pub(super) title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) custom_title: Option<String>,
    pub(super) updated_at: DateTime<Utc>,
    pub(super) compaction: Option<StoredCompactionState>,
    pub(super) provider_session_id: Option<String>,
    pub(super) provider_key: Option<String>,
    pub(super) model: Option<String>,
    /// Outer `None` means an old journal omitted this field; `Some(None)` is
    /// an explicit route clear and must replace the snapshot value.
    #[serde(default, deserialize_with = "deserialize_route_api_method")]
    pub(super) route_api_method: Option<Option<String>>,
    #[serde(default)]
    pub(super) reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) output_language: Option<String>,
    pub(super) subagent_model: Option<String>,
    pub(super) improve_mode: Option<SessionImproveMode>,
    pub(super) autoreview_enabled: Option<bool>,
    pub(super) autojudge_enabled: Option<bool>,
    pub(super) is_canary: bool,
    pub(super) testing_build: Option<String>,
    pub(super) working_dir: Option<String>,
    pub(super) short_name: Option<String>,
    pub(super) status: SessionStatus,
    pub(super) last_pid: Option<u32>,
    pub(super) last_active_at: Option<DateTime<Utc>>,
    pub(super) is_debug: bool,
    pub(super) saved: bool,
    pub(super) save_label: Option<String>,
}

fn deserialize_route_api_method<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SessionJournalEntry {
    pub(super) meta: SessionJournalMeta,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_messages: Vec<StoredMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_env_snapshots: Vec<EnvSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_memory_injections: Vec<StoredMemoryInjection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_replay_events: Vec<StoredReplayEvent>,
}

/// Serialize directly from the session vectors. Keep field order and
/// omission rules identical to SessionJournalEntry, including meta first
/// because torn-line recovery uses it as the record boundary.
#[derive(Serialize)]
pub(super) struct JournalAppend<'a> {
    pub(super) meta: &'a SessionJournalMeta,
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(super) append_messages: &'a [StoredMessage],
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(super) append_env_snapshots: &'a [EnvSnapshot],
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(super) append_memory_injections: &'a [StoredMemoryInjection],
    #[serde(skip_serializing_if = "slice_is_empty")]
    pub(super) append_replay_events: &'a [StoredReplayEvent],
}

fn slice_is_empty<T>(values: &[T]) -> bool {
    values.is_empty()
}

/// Remote startup only consumes the transcript and replay events. Let
/// serde skip the contents of environment and memory records in place.
#[derive(Deserialize)]
pub(super) struct StartupJournalEntry {
    pub(super) meta: SessionJournalMeta,
    #[serde(default)]
    pub(super) append_messages: Vec<StoredMessage>,
    #[serde(default)]
    pub(super) append_replay_events: Vec<StoredReplayEvent>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PersistVectorMode {
    #[default]
    Clean,
    Append,
    Full,
}

/// How the provider-message cache must be rebuilt on the next access.
///
/// `Clean` and `Append` describe the *canonical* history: the cached
/// provider-facing transcript is up to date, or is up to date except for a
/// suffix that can be appended.
///
/// `Bodies` is the state left behind when the cached message **bodies** were
/// released to free memory but the per-message **prefix hashes** were kept.
/// The hashes are cheap (one `u64` per message) and are what the client-side
/// cache tracker compares against, so releasing them too would produce
/// spurious `CLIENT_CACHE_VIOLATION` reports. The bodies must still be
/// re-derived, but the re-derivation can reuse the retained prefix hashes
/// instead of recomputing the whole hash chain from scratch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ProviderMessagesCacheMode {
    /// The cached transcript is current.
    #[default]
    Clean,
    /// The cached transcript is current except for a suffix.
    Append,
    /// The cached transcript must be rebuilt in full.
    Full,
    /// The cached bodies were released; the prefix hashes are still valid.
    Bodies,
}

#[derive(Debug, Clone, Default)]
pub(super) struct SessionPersistState {
    pub(super) snapshot_exists: bool,
    pub(super) messages_len: usize,
    pub(super) env_snapshots_len: usize,
    pub(super) memory_injections_len: usize,
    pub(super) replay_events_len: usize,
    pub(super) messages_mode: PersistVectorMode,
    pub(super) env_snapshots_mode: PersistVectorMode,
    pub(super) memory_injections_mode: PersistVectorMode,
    pub(super) replay_events_mode: PersistVectorMode,
    pub(super) last_meta: Option<SessionJournalMeta>,
    /// Measured once per snapshot. Missing size information selects the
    /// minimum checkpoint interval.
    pub(super) snapshot_bytes: u64,
    /// Size of the session journal in bytes, tracked in memory.
    ///
    /// The append path used to `stat` the journal after every append purely
    /// to compare its size against the checkpoint threshold. The append
    /// already knows how many bytes it wrote, so the size can be maintained
    /// as a counter and the `stat` removed from the hot path. `None` means
    /// "not yet known" — the next save falls back to a `stat` to seed it.
    pub(super) journal_bytes: Option<u64>,
}

/// Whether two metas differ only in timestamps (`updated_at`,
/// `last_active_at`). A save that changes nothing else and appends no
/// records is a no-op: writing a journal entry for it only grows the
/// journal and moves the persisted `updated_at` for no state change.
pub(super) fn meta_equal_ignoring_timestamps(
    prev: &SessionJournalMeta,
    current: &SessionJournalMeta,
) -> bool {
    let mut normalized = current.clone();
    normalized.updated_at = prev.updated_at;
    normalized.last_active_at = prev.last_active_at;
    *prev == normalized
}

pub(super) fn metadata_requires_snapshot(
    prev: &SessionJournalMeta,
    current: &SessionJournalMeta,
) -> bool {
    prev.parent_id != current.parent_id
        || prev.title != current.title
        || prev.custom_title != current.custom_title
        || prev.provider_key != current.provider_key
        || prev.route_api_method != current.route_api_method
        || prev.reasoning_effort != current.reasoning_effort
        || prev.subagent_model != current.subagent_model
        || prev.improve_mode != current.improve_mode
        || prev.autoreview_enabled != current.autoreview_enabled
        || prev.autojudge_enabled != current.autojudge_enabled
        || prev.is_canary != current.is_canary
        || prev.testing_build != current.testing_build
        || prev.working_dir != current.working_dir
        || prev.short_name != current.short_name
        || prev.status != current.status
        || prev.is_debug != current.is_debug
        || prev.saved != current.saved
        || prev.save_label != current.save_label
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use crate::session::Session;

    #[test]
    fn borrowed_append_preserves_journal_bytes_and_empty_field_omission() {
        let session = Session::create_with_id("journal-format".into(), None, None);
        let owned = SessionJournalEntry {
            meta: session.journal_meta(),
            append_messages: Vec::new(),
            append_env_snapshots: Vec::new(),
            append_memory_injections: Vec::new(),
            append_replay_events: Vec::new(),
        };
        let borrowed = JournalAppend {
            meta: &owned.meta,
            append_messages: &owned.append_messages,
            append_env_snapshots: &owned.append_env_snapshots,
            append_memory_injections: &owned.append_memory_injections,
            append_replay_events: &owned.append_replay_events,
        };
        let bytes = serde_json::to_vec(&borrowed).unwrap();
        assert!(bytes.starts_with(b"{\"meta\":"));
        assert_eq!(bytes, serde_json::to_vec(&owned).unwrap());
        let startup: StartupJournalEntry = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(startup.meta, owned.meta);
        assert!(startup.append_messages.is_empty());
        assert!(startup.append_replay_events.is_empty());
    }

    #[test]
    fn meta_equal_ignoring_timestamps_only_ignores_timestamps() {
        let session = Session::create_with_id("journal-dirty".into(), None, None);
        let prev = session.journal_meta();
        let mut current = prev.clone();
        current.updated_at = prev.updated_at + chrono::Duration::seconds(30);
        assert!(meta_equal_ignoring_timestamps(&prev, &current));
        current.title = Some("changed".to_string());
        assert!(!meta_equal_ignoring_timestamps(&prev, &current));
    }
}
