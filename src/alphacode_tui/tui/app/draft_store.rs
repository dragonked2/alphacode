//! Per-session composer draft persistence.
//!
//! The GUI keeps an unsent draft per chat; the TUI used to lose a long
//! composed prompt on crash, restart, or `/reload`. This module mirrors the
//! GUI behavior for the terminal composer:
//!
//! - The unsent input is saved per session id to
//!   `~/.alphacode/composer-drafts.json`, debounced so typing does not hit
//!   the disk on every keystroke.
//! - Resuming (or switching to) a session restores its draft with the cursor
//!   at the end; submitting clears the stored draft immediately.
//! - Drafts are capped in size and count, written atomically, and kept out
//!   of session files/exports (this is a local UI convenience store only).
//! - Inputs that cannot be restored faithfully are never stored: secret
//!   interception prompts (login/account/ssh), paste-placeholder drafts
//!   (the payload lives in a separate in-memory buffer), and oversized
//!   drafts. Storing any of those would resurrect a broken or sensitive
//!   prompt on the next launch.

use super::App;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long input must be stable before it is written to disk. Long enough
/// to coalesce a typing burst, short enough that a crash loses at most the
/// last fraction of a second of typing.
pub(super) const DRAFT_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
/// Drafts larger than this are not persisted (they are almost always giant
/// pastes; prompt history applies the same reasoning at a smaller cap).
pub(super) const MAX_DRAFT_BYTES: usize = 64 * 1024;
/// Upper bound on stored drafts; the oldest are evicted first.
pub(super) const MAX_STORED_DRAFTS: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredDraft {
    text: String,
    updated_at_ms: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct DraftFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    drafts: BTreeMap<String, StoredDraft>,
}

pub(super) fn draft_file_path() -> Option<PathBuf> {
    crate::storage::alphacode_dir()
        .ok()
        .map(|dir| dir.join("composer-drafts.json"))
}

/// Session ids are JSON keys here, never path components, but still refuse
/// anything that could not have come from a real session record.
fn is_valid_draft_session_id(session_id: &str) -> bool {
    !session_id.is_empty() && session_id.len() <= 200 && !session_id.chars().any(char::is_control)
}

fn load_draft_file(path: &Path) -> DraftFile {
    let Ok(content) = std::fs::read_to_string(path) else {
        return DraftFile::default();
    };
    // A corrupt store must never break startup: treat it as empty and let
    // the next save rewrite it.
    serde_json::from_str(&content).unwrap_or_default()
}

fn save_draft_file(path: &Path, file: &DraftFile) {
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        crate::logging::warn(&format!(
            "composer draft: failed to create {}: {}",
            parent.display(),
            error
        ));
        return;
    }
    let Ok(content) = serde_json::to_string(file) else {
        return;
    };
    // Write-then-rename so a crash mid-write cannot leave a torn file that
    // the next launch would have to discard wholesale.
    let tmp_path = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    if let Err(error) = std::fs::write(&tmp_path, content) {
        crate::logging::warn(&format!("composer draft: write failed: {}", error));
        return;
    }
    let _ = crate::platform::set_permissions_owner_only(&tmp_path);
    if let Err(error) = crate::alphacode_storage::rename_replacing(&tmp_path, path) {
        crate::logging::warn(&format!("composer draft: rename failed: {}", error));
        let _ = std::fs::remove_file(&tmp_path);
    }
}

/// Load the stored draft for one session, if any.
pub(super) fn load_draft_from_path(path: &Path, session_id: &str) -> Option<String> {
    if !is_valid_draft_session_id(session_id) {
        return None;
    }
    load_draft_file(path)
        .drafts
        .get(session_id)
        .map(|draft| draft.text.clone())
        .filter(|text| !text.is_empty() && text.len() <= MAX_DRAFT_BYTES)
}

/// Insert/replace one session's draft, evicting the oldest entries past the
/// cap. Empty or oversized text removes the entry instead of storing it.
pub(super) fn store_draft_at_path(path: &Path, session_id: &str, text: &str, now_ms: i64) {
    if !is_valid_draft_session_id(session_id) {
        return;
    }
    let mut file = load_draft_file(path);
    file.version = 1;
    if text.is_empty() || text.len() > MAX_DRAFT_BYTES {
        if file.drafts.remove(session_id).is_none() {
            return;
        }
    } else {
        file.drafts.insert(
            session_id.to_string(),
            StoredDraft {
                text: text.to_string(),
                updated_at_ms: now_ms,
            },
        );
        while file.drafts.len() > MAX_STORED_DRAFTS {
            let Some(oldest) = file
                .drafts
                .iter()
                .min_by_key(|(_, draft)| draft.updated_at_ms)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            file.drafts.remove(&oldest);
        }
    }
    save_draft_file(path, &file);
}

/// Remove one session's draft (send, manual clear, session deleted).
pub(super) fn clear_draft_at_path(path: &Path, session_id: &str) {
    store_draft_at_path(path, session_id, "", 0);
}

/// Drop a session's stored draft from outside the composer (session
/// deleted in the picker): a deleted session must not leave a draft behind
/// that a future session reusing the id would resurrect.
pub(crate) fn clear_stored_draft_for_session(session_id: &str) {
    if cfg!(test) {
        return;
    }
    if let Some(path) = draft_file_path() {
        clear_draft_at_path(&path, session_id);
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn input_fingerprint(text: &str) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    (text.len(), hasher.finish())
}

/// Whether a pending (changed but not yet saved) draft has been stable long
/// enough to flush. Pure so the debounce policy is unit-testable without a
/// clock or a filesystem.
fn draft_flush_due(pending_since: Option<Instant>, now: Instant) -> bool {
    pending_since.is_some_and(|since| now.duration_since(since) >= DRAFT_SAVE_DEBOUNCE)
}

/// Sync state for the composer draft of the session currently on screen.
#[derive(Debug, Default)]
pub(super) struct DraftSyncState {
    /// Session the composer currently belongs to. `None` until the first
    /// poll adopts the startup session and restores its draft.
    session_id: Option<String>,
    /// Fingerprint of the input as last written to (or loaded from) disk.
    synced_fingerprint: Option<(usize, u64)>,
    /// When the input first diverged from the synced fingerprint.
    pending_since: Option<Instant>,
    pending_fingerprint: Option<(usize, u64)>,
}

impl App {
    /// Whether the current composer contents may be persisted as a draft.
    /// Secret interception prompts and paste placeholders must never reach
    /// the draft store (see module docs).
    fn composer_draft_is_storable(&self) -> bool {
        self.pending_login.is_none()
            && self.pending_account_input.is_none()
            && self.pending_ssh_remote_name.is_none()
            && self.pasted_contents.is_empty()
            && !super::prompt_history::contains_paste_placeholder(&self.input)
    }

    /// Tick hook: restore the draft when the visible session changes, and
    /// debounce-save edits to the current session's draft. Returns true
    /// when a restore changed the composer (redraw needed).
    ///
    /// Disk access is skipped under `cfg(test)` (shared test home), matching
    /// prompt history; the store logic itself is tested against explicit
    /// temp paths.
    pub(super) fn poll_composer_draft(&mut self) -> bool {
        if cfg!(test) {
            return false;
        }
        let Some(path) = draft_file_path() else {
            return false;
        };
        self.poll_composer_draft_at(&path)
    }

    fn poll_composer_draft_at(&mut self, path: &Path) -> bool {
        let current_session = super::commands::active_session_id(self);

        if self.draft_sync.session_id.as_deref() != Some(current_session.as_str()) {
            self.draft_sync.session_id = Some(current_session.clone());
            self.draft_sync.pending_since = None;
            self.draft_sync.pending_fingerprint = None;
            // Restore only over an untouched composer. If the user already
            // typed (or a spawn prompt prefilled the input, or the session
            // id merely resolved from a placeholder while typing), keep
            // their text and let the debounce save it under this session.
            let untouched = self.input.is_empty()
                || Some(input_fingerprint(&self.input)) == self.draft_sync.synced_fingerprint;
            if untouched {
                let restored = load_draft_from_path(path, &current_session);
                let text = restored.clone().unwrap_or_default();
                let changed = text != self.input;
                self.input = text;
                self.cursor_pos = self.input.len();
                self.clear_input_selection();
                self.draft_sync.synced_fingerprint = Some(input_fingerprint(&self.input));
                if changed && restored.is_some() {
                    self.set_status_notice("Draft restored for this session");
                    return true;
                }
                return changed;
            }
            self.draft_sync.synced_fingerprint = None;
            return false;
        }

        if !self.composer_draft_is_storable() {
            // Never persist, and drop any earlier stored draft for this
            // session: the composer no longer holds restorable text, so a
            // stale draft must not resurrect on the next launch. Only do
            // this once per divergence to avoid rewriting the file per tick.
            if self.draft_sync.synced_fingerprint != Some(input_fingerprint("")) {
                clear_draft_at_path(path, &current_session);
                self.draft_sync.synced_fingerprint = Some(input_fingerprint(""));
                self.draft_sync.pending_since = None;
                self.draft_sync.pending_fingerprint = None;
            }
            return false;
        }

        let fingerprint = input_fingerprint(&self.input);
        if Some(fingerprint) == self.draft_sync.synced_fingerprint {
            self.draft_sync.pending_since = None;
            self.draft_sync.pending_fingerprint = None;
            return false;
        }
        if self.draft_sync.pending_fingerprint != Some(fingerprint) {
            self.draft_sync.pending_fingerprint = Some(fingerprint);
            self.draft_sync.pending_since = Some(Instant::now());
            return false;
        }
        if draft_flush_due(self.draft_sync.pending_since, Instant::now()) {
            store_draft_at_path(path, &current_session, &self.input, now_ms());
            self.draft_sync.synced_fingerprint = Some(fingerprint);
            self.draft_sync.pending_since = None;
            self.draft_sync.pending_fingerprint = None;
        }
        false
    }

    /// Clear the current session's stored draft immediately. Called on
    /// submit so a sent prompt can never resurrect as a draft, even if the
    /// process dies inside the debounce window.
    pub(super) fn clear_composer_draft(&mut self) {
        if cfg!(test) {
            return;
        }
        let current_session = super::commands::active_session_id(self);
        if let Some(path) = draft_file_path() {
            clear_draft_at_path(&path, &current_session);
        }
        self.draft_sync.session_id = Some(current_session);
        self.draft_sync.synced_fingerprint = Some(input_fingerprint(""));
        self.draft_sync.pending_since = None;
        self.draft_sync.pending_fingerprint = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_draft_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "alphacode-draft-store-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("composer-drafts.json")
    }

    #[test]
    fn draft_round_trips_per_session_and_clears_on_send() {
        let path = temp_draft_path("round-trip");
        let _ = std::fs::remove_file(&path);
        store_draft_at_path(&path, "session-a", "fix the parser", 100);
        store_draft_at_path(&path, "session-b", "write docs", 200);
        assert_eq!(
            load_draft_from_path(&path, "session-a").as_deref(),
            Some("fix the parser")
        );
        assert_eq!(
            load_draft_from_path(&path, "session-b").as_deref(),
            Some("write docs")
        );
        // Sending (clear) removes only that session's draft.
        clear_draft_at_path(&path, "session-a");
        assert_eq!(load_draft_from_path(&path, "session-a"), None);
        assert_eq!(
            load_draft_from_path(&path, "session-b").as_deref(),
            Some("write docs")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn empty_and_oversized_drafts_are_not_stored() {
        let path = temp_draft_path("caps");
        let _ = std::fs::remove_file(&path);
        store_draft_at_path(&path, "session-a", "keep me", 100);
        store_draft_at_path(&path, "session-a", "", 200);
        assert_eq!(load_draft_from_path(&path, "session-a"), None);

        let oversized = "x".repeat(MAX_DRAFT_BYTES + 1);
        store_draft_at_path(&path, "session-a", &oversized, 300);
        assert_eq!(load_draft_from_path(&path, "session-a"), None);

        let at_cap = "y".repeat(MAX_DRAFT_BYTES);
        store_draft_at_path(&path, "session-a", &at_cap, 400);
        assert_eq!(
            load_draft_from_path(&path, "session-a").map(|text| text.len()),
            Some(MAX_DRAFT_BYTES)
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn store_evicts_oldest_drafts_past_the_count_cap() {
        let path = temp_draft_path("evict");
        let _ = std::fs::remove_file(&path);
        for index in 0..(MAX_STORED_DRAFTS + 5) {
            store_draft_at_path(&path, &format!("session-{index}"), "draft", index as i64);
        }
        assert_eq!(load_draft_from_path(&path, "session-0"), None);
        assert_eq!(load_draft_from_path(&path, "session-4"), None);
        assert_eq!(
            load_draft_from_path(&path, &format!("session-{}", MAX_STORED_DRAFTS + 4)).as_deref(),
            Some("draft")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupt_store_reads_as_empty_and_recovers_on_save() {
        let path = temp_draft_path("corrupt");
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load_draft_from_path(&path, "session-a"), None);
        store_draft_at_path(&path, "session-a", "recovered", 100);
        assert_eq!(
            load_draft_from_path(&path, "session-a").as_deref(),
            Some("recovered")
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_session_ids_are_refused() {
        let path = temp_draft_path("invalid-id");
        let _ = std::fs::remove_file(&path);
        store_draft_at_path(&path, "", "draft", 100);
        store_draft_at_path(&path, "bad\nid", "draft", 100);
        assert_eq!(load_draft_from_path(&path, ""), None);
        assert_eq!(load_draft_from_path(&path, "bad\nid"), None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn flush_waits_for_the_debounce_window() {
        let start = Instant::now();
        assert!(!draft_flush_due(None, start + DRAFT_SAVE_DEBOUNCE));
        assert!(!draft_flush_due(
            Some(start),
            start + DRAFT_SAVE_DEBOUNCE - Duration::from_millis(1)
        ));
        assert!(draft_flush_due(Some(start), start + DRAFT_SAVE_DEBOUNCE));
    }
}
