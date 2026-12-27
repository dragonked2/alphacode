//! Session management from the picker: rename and delete.
//!
//! The GUI sidebar has had rename/delete for a while; the TUI picker (the
//! place users actually notice junk sessions) had neither. Keys:
//!
//! - `F2` renames the highlighted session inline (Enter commits, Esc
//!   cancels, empty text clears the custom name).
//! - `x` (or Delete) asks for confirmation, then deletes the stored
//!   session. Only `y` confirms; every other key cancels or is ignored, so
//!   resume muscle-memory (Enter) can never delete.
//!
//! `d`/`r` were the obvious mnemonics but are already bound in this picker
//! (debug-session toggle / preview retry), so they keep their meanings.
//!
//! Safety rules mirror the GUI delete path: only native AlphaCode sessions
//! can be managed here (external transcripts belong to their own CLI), the
//! session the picker was opened from cannot be deleted, and a session
//! with a live process in another window must be closed there first —
//! deleting its files underneath it would just be rewritten on exit.

use super::*;

/// A delete awaiting explicit `y` confirmation.
pub(super) struct PendingSessionDelete {
    session_id: String,
    title: String,
}

/// An in-progress inline rename.
pub(super) struct SessionRenameEdit {
    session_id: String,
    text: String,
}

const MAX_RENAME_CHARS: usize = 120;

/// Why a session cannot be renamed/deleted from the picker, if it cannot.
fn manage_block_reason(picker: &SessionPicker, session: &SessionInfo) -> Option<&'static str> {
    if session.source != SessionSource::Alphacode
        || !matches!(
            &session.resume_target,
            ResumeTarget::AlphacodeSession { session_id } if session_id == &session.id
        )
    {
        return Some("Only AlphaCode sessions can be renamed or deleted here");
    }
    if picker.session_is_current(session) {
        return Some("This is your current session — switch away before deleting it");
    }
    if picker.session_is_live(session) {
        return Some("Close this session in its other window first");
    }
    None
}

/// Delete a stored session's snapshot + journal. Returns whether anything
/// was removed; missing files are not an error (the entry may already be
/// gone, and dropping it from the list is still the right outcome).
fn delete_stored_session(session_id: &str) -> Result<bool> {
    let snapshot = crate::session::session_path(session_id)?;
    let journal = crate::session::session_journal_path(session_id)?;
    let mut removed = false;
    for path in [journal, snapshot] {
        match std::fs::remove_file(&path) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(removed)
}

/// Rename a stored session (empty title clears the custom name), using the
/// same load/rename/save path as `alphacode session rename`.
fn rename_stored_session(session_id: &str, title: &str) -> Result<()> {
    let mut session = crate::session::Session::load(session_id)?;
    let trimmed = title.trim();
    if trimmed.is_empty() {
        session.rename_title(None);
    } else {
        session.rename_title(Some(trimmed.to_string()));
    }
    session.save()?;
    Ok(())
}

impl SessionPicker {
    /// Footer text while a manage action is in flight (confirm prompt,
    /// rename editor, or a one-line outcome notice). `None` shows the
    /// normal key hints.
    pub(super) fn manage_footer_text(&self) -> Option<String> {
        if let Some(pending) = &self.pending_delete {
            return Some(format!(
                "Delete \"{}\"?  y delete · n/Esc keep",
                pending.title
            ));
        }
        if let Some(edit) = &self.rename_edit {
            return Some(format!(
                "Rename: {}▎  Enter save · Esc cancel · empty clears name",
                edit.text
            ));
        }
        self.manage_notice.clone()
    }

    /// Handle rename/delete keys. Returns `Some(action)` when the key was
    /// consumed by a manage state or started one.
    pub(super) fn handle_manage_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> Option<OverlayAction> {
        if self.pending_delete.is_some() {
            return Some(self.handle_delete_confirm_key(code, modifiers));
        }
        if self.rename_edit.is_some() {
            return Some(self.handle_rename_edit_key(code, modifiers));
        }
        // Onboarding action rows are not sessions; never manage from there.
        if self.onboarding_banner.is_some() || self.search_active {
            return None;
        }
        // An outcome notice replaces the footer hints only until the next
        // ordinary key, so the hints always come back.
        if !matches!(code, KeyCode::F(2) | KeyCode::Char('x') | KeyCode::Delete) {
            self.manage_notice = None;
        }
        match code {
            KeyCode::F(2) => {
                self.begin_rename();
                Some(OverlayAction::Continue)
            }
            KeyCode::Char('x') | KeyCode::Delete if !modifiers.contains(KeyModifiers::CONTROL) => {
                self.begin_delete();
                Some(OverlayAction::Continue)
            }
            _ => None,
        }
    }

    fn begin_delete(&mut self) {
        let (session_id, title, block_notice) = {
            let Some(session) = self.selected_session() else {
                return;
            };
            let block_notice = manage_block_reason(self, session).map(|reason| {
                // The current session may still be renamed, just not deleted.
                if self.session_is_current(session) && session.source == SessionSource::Alphacode {
                    "Current session can't be deleted here — F2 renames it".to_string()
                } else {
                    reason.to_string()
                }
            });
            (session.id.clone(), session.title.clone(), block_notice)
        };
        if let Some(notice) = block_notice {
            self.manage_notice = Some(notice);
            return;
        }
        self.manage_notice = None;
        self.pending_delete = Some(PendingSessionDelete { session_id, title });
    }

    fn begin_rename(&mut self) {
        let (session_id, title, block_notice) = {
            let Some(session) = self.selected_session() else {
                return;
            };
            // Renaming the current session is fine; only external/live rules
            // apply (a live other-window session would overwrite the rename).
            let block_notice = if session.source != SessionSource::Alphacode {
                Some("Only AlphaCode sessions can be renamed or deleted here".to_string())
            } else if self.session_is_live(session) && !self.session_is_current(session) {
                Some("Close this session in its other window first".to_string())
            } else {
                None
            };
            (session.id.clone(), session.title.clone(), block_notice)
        };
        if let Some(notice) = block_notice {
            self.manage_notice = Some(notice);
            return;
        }
        self.manage_notice = None;
        self.rename_edit = Some(SessionRenameEdit {
            session_id,
            text: title,
        });
    }

    fn handle_delete_confirm_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> OverlayAction {
        match code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                let Some(pending) = self.pending_delete.take() else {
                    return OverlayAction::Continue;
                };
                match delete_stored_session(&pending.session_id) {
                    Ok(_) => {
                        crate::alphacode_tui::tui::app::clear_stored_draft_for_session(
                            &pending.session_id,
                        );
                        self.remove_session_from_lists(&pending.session_id);
                        invalidate_session_list_cache();
                        self.manage_notice = Some(format!("Deleted \"{}\"", pending.title));
                    }
                    Err(error) => {
                        self.manage_notice = Some(format!("Could not delete session: {error}"));
                    }
                }
                OverlayAction::Continue
            }
            KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
                self.pending_delete = None;
                OverlayAction::Close
            }
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                self.pending_delete = None;
                self.manage_notice = Some("Delete cancelled".to_string());
                OverlayAction::Continue
            }
            // Everything else (including Enter) is ignored while the
            // confirmation is up: no accidental resume, no accidental delete.
            _ => OverlayAction::Continue,
        }
    }

    fn handle_rename_edit_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> OverlayAction {
        let ctrl = modifiers.contains(KeyModifiers::CONTROL);
        match code {
            KeyCode::Esc => {
                self.rename_edit = None;
                self.manage_notice = Some("Rename cancelled".to_string());
            }
            KeyCode::Enter => {
                let Some(edit) = self.rename_edit.take() else {
                    return OverlayAction::Continue;
                };
                match rename_stored_session(&edit.session_id, &edit.text) {
                    Ok(()) => {
                        let trimmed = edit.text.trim();
                        self.apply_renamed_title(&edit.session_id, trimmed);
                        invalidate_session_list_cache();
                        self.manage_notice = Some(if trimmed.is_empty() {
                            "Custom name cleared".to_string()
                        } else {
                            format!("Renamed to \"{trimmed}\"")
                        });
                    }
                    Err(error) => {
                        self.manage_notice = Some(format!("Could not rename session: {error}"));
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(edit) = self.rename_edit.as_mut() {
                    let end =
                        super::super::core::prev_grapheme_boundary(&edit.text, edit.text.len());
                    edit.text.truncate(end);
                }
            }
            KeyCode::Char('u') if ctrl => {
                if let Some(edit) = self.rename_edit.as_mut() {
                    edit.text.clear();
                }
            }
            KeyCode::Char('c') if ctrl => {
                self.rename_edit = None;
                return OverlayAction::Close;
            }
            KeyCode::Char(c) if !ctrl && !modifiers.contains(KeyModifiers::ALT) => {
                if let Some(edit) = self.rename_edit.as_mut()
                    && edit.text.chars().count() < MAX_RENAME_CHARS
                {
                    edit.text.push(c);
                }
            }
            _ => {}
        }
        OverlayAction::Continue
    }

    /// Reflect a committed rename in every in-memory copy of the session so
    /// the list/preview update without a full rescan.
    fn apply_renamed_title(&mut self, session_id: &str, title: &str) {
        let apply = |session: &mut SessionInfo| {
            if session.id == session_id {
                session.title = if title.is_empty() {
                    session.short_name.clone()
                } else {
                    title.to_string()
                };
            }
        };
        for session in &mut self.all_sessions {
            apply(session);
        }
        for group in &mut self.all_server_groups {
            for session in &mut group.sessions {
                apply(session);
            }
        }
        for session in &mut self.all_orphan_sessions {
            apply(session);
        }
        self.preview_cache = None;
        self.rebuild_items();
    }

    fn remove_session_from_lists(&mut self, session_id: &str) {
        self.all_sessions.retain(|session| session.id != session_id);
        for group in &mut self.all_server_groups {
            group.sessions.retain(|session| session.id != session_id);
        }
        self.all_orphan_sessions
            .retain(|session| session.id != session_id);
        self.selected_session_ids.remove(session_id);
        self.live_presence.remove(session_id);
        self.preview_cache = None;
        self.rebuild_items();
    }
}

#[cfg(test)]
mod tests {
    use super::super::responsive_render_tests::sample_sessions_for_manage_tests;
    use super::*;

    fn press(picker: &mut SessionPicker, code: KeyCode) -> OverlayAction {
        picker
            .handle_overlay_key(code, KeyModifiers::NONE)
            .expect("picker key")
    }

    fn seed_stored_session(session_id: &str) {
        let mut session = crate::session::Session::create_with_id(
            session_id.to_string(),
            None,
            Some("Generated title".to_string()),
        );
        session.status = SessionStatus::Closed;
        session.save().expect("seed stored session");
    }

    #[test]
    fn delete_requires_explicit_y_and_enter_never_deletes() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().expect("tempdir");
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        seed_stored_session("session-0");

        let mut picker = sample_sessions_for_manage_tests();
        assert_eq!(
            picker.selected_session().map(|s| s.id.as_str()),
            Some("session-0")
        );
        press(&mut picker, KeyCode::Char('x'));
        let footer = picker.manage_footer_text().expect("confirm footer");
        assert!(footer.contains("y delete"), "{footer}");

        // Enter (resume muscle memory) must not confirm or resume.
        let action = press(&mut picker, KeyCode::Enter);
        assert!(matches!(action, OverlayAction::Continue));
        assert!(picker.pending_delete.is_some());
        assert!(crate::session::session_exists("session-0"));

        press(&mut picker, KeyCode::Char('y'));
        assert!(picker.pending_delete.is_none());
        assert!(!crate::session::session_exists("session-0"));
        assert!(
            picker
                .all_sessions
                .iter()
                .all(|session| session.id != "session-0")
        );
        assert!(
            picker
                .manage_footer_text()
                .is_some_and(|text| text.contains("Deleted"))
        );
        // Restore, not remove: deleting a pre-existing ALPHACODE_HOME
        // leaks into every later test in this process.
        match previous_home {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
        }
    }

    #[test]
    fn delete_cancel_keeps_the_session() {
        let mut picker = sample_sessions_for_manage_tests();
        press(&mut picker, KeyCode::Char('x'));
        press(&mut picker, KeyCode::Esc);
        assert!(picker.pending_delete.is_none());
        assert_eq!(picker.all_sessions.len(), 8);
        assert!(
            picker
                .manage_footer_text()
                .is_some_and(|text| text.contains("cancelled"))
        );
    }

    #[test]
    fn current_and_external_sessions_cannot_be_deleted() {
        let mut picker = sample_sessions_for_manage_tests();
        picker.set_current_session_id(Some("session-0".to_string()));
        press(&mut picker, KeyCode::Char('x'));
        assert!(picker.pending_delete.is_none());
        assert!(
            picker
                .manage_footer_text()
                .is_some_and(|text| text.contains("Current session"))
        );

        let mut picker = sample_sessions_for_manage_tests();
        picker.all_sessions[0].source = SessionSource::Codex;
        picker.rebuild_items();
        press(&mut picker, KeyCode::Char('x'));
        assert!(picker.pending_delete.is_none());
        assert!(
            picker
                .manage_footer_text()
                .is_some_and(|text| text.contains("Only AlphaCode sessions"))
        );
    }

    #[test]
    fn rename_inline_commit_and_cancel() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().expect("tempdir");
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        seed_stored_session("session-0");

        let mut picker = sample_sessions_for_manage_tests();
        // Cancel path leaves the title untouched.
        press(&mut picker, KeyCode::F(2));
        assert!(picker.rename_edit.is_some());
        press(&mut picker, KeyCode::Esc);
        assert!(picker.rename_edit.is_none());
        assert!(
            picker.all_sessions[0].title.starts_with("Session 0"),
            "{}",
            picker.all_sessions[0].title
        );

        // Commit path: clear the prefilled title, type a new one, Enter.
        press(&mut picker, KeyCode::F(2));
        picker
            .handle_overlay_key(KeyCode::Char('u'), KeyModifiers::CONTROL)
            .expect("ctrl+u");
        for c in "Parser work".chars() {
            press(&mut picker, KeyCode::Char(c));
        }
        let footer = picker.manage_footer_text().expect("rename footer");
        assert!(footer.contains("Parser work"), "{footer}");
        press(&mut picker, KeyCode::Enter);
        assert!(picker.rename_edit.is_none());
        assert_eq!(picker.all_sessions[0].title, "Parser work");
        let reloaded = crate::session::Session::load("session-0").expect("reload renamed");
        assert_eq!(reloaded.custom_title.as_deref(), Some("Parser work"));
        // Restore, not remove: deleting a pre-existing ALPHACODE_HOME
        // leaks into every later test in this process.
        match previous_home {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
        }
    }

    #[test]
    fn rename_empty_clears_the_custom_name() {
        let _guard = crate::storage::lock_test_env();
        let temp = tempfile::tempdir().expect("tempdir");
        let previous_home = std::env::var_os("ALPHACODE_HOME");
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
        seed_stored_session("session-0");
        rename_stored_session("session-0", "Named").expect("rename");
        rename_stored_session("session-0", "  ").expect("clear");
        let reloaded = crate::session::Session::load("session-0").expect("reload");
        assert_eq!(reloaded.custom_title, None);
        // Restore, not remove: deleting a pre-existing ALPHACODE_HOME
        // leaks into every later test in this process.
        match previous_home {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_HOME", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_HOME"),
        }
    }
}
