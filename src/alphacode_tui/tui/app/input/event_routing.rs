//! Event routing.
use super::*;

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_key_event(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) {
        // Record the event if recording is active
        use crate::alphacode_tui::tui::test_harness::{TestEvent, record_event_lazy};
        record_event_lazy(|| {
            let mut modifiers = Vec::with_capacity(3);
            if event.modifiers.contains(KeyModifiers::CONTROL) {
                modifiers.push("ctrl".to_string());
            }
            if event.modifiers.contains(KeyModifiers::ALT) {
                modifiers.push("alt".to_string());
            }
            if event.modifiers.contains(KeyModifiers::SHIFT) {
                modifiers.push("shift".to_string());
            }
            TestEvent::Key {
                code: format!("{:?}", event.code),
                modifiers,
            }
        });

        self.update_copy_badge_key_event(event);
        if matches!(
            event.kind,
            crossterm::event::KeyEventKind::Press | crossterm::event::KeyEventKind::Repeat
        ) {
            // A failed key action (picker, clipboard, overlay handler) must
            // not vanish silently: log it and surface it on the status line
            // so the user can see that the keypress did not take effect.
            if let Err(err) = self.handle_key_press_event(event) {
                crate::logging::warn(&format!("key handling failed: {err}"));
                self.set_status_notice(format!("Key action failed: {err}"));
            }
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_key_press_event(
        &mut self,
        event: KeyEvent,
    ) -> Result<()> {
        self.handle_key_core(
            event.code,
            event.modifiers,
            text_input_for_key_event(&event),
        )
    }
}

impl App {
    #[cfg(test)]
    pub(in crate::alphacode_tui::tui::app) fn handle_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> Result<()> {
        self.handle_key_core(code, modifiers, None)
    }
}

impl App {
    pub(super) fn handle_key_core(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
        text_input: Option<String>,
    ) -> Result<()> {
        let mut code = code;
        let mut modifiers = modifiers;
        ctrl_bracket_fallback_to_esc(&mut code, &mut modifiers);

        // Alt+5 always starts the onboarding simulator from a pristine first
        // screen, even when another modal or a previous sim screen is active.
        if self.handle_onboarding_sim_reset_shortcut(code, modifiers) {
            return Ok(());
        }

        // The onboarding simulator owns all key handling while active so the
        // real onboarding handlers and simulated modal overlays never fire (no
        // real logins/imports or action selection).
        if self.handle_onboarding_sim_key(code, modifiers) {
            return Ok(());
        }

        if handle_modal_key(self, code, modifiers)? {
            return Ok(());
        }

        // Vim modal editing (display.vim_mode): after overlays, before
        // composer chords/suggestions, so normal-mode keys are motions
        // rather than text or suggestion navigation. Insert mode only
        // intercepts Esc; everything else falls through unchanged.
        if handle_vim_composer_key(self, code, modifiers) {
            return Ok(());
        }

        // Handle toast details before generic hotkey feedback, which would
        // otherwise report this app shortcut as unrecognized. Open modals
        // retain priority through the handler above.
        if code == KeyCode::Char('e')
            && modifiers == KeyModifiers::ALT
            && crate::alphacode_tui::tui::ui_error_toast::toggle_latest_expand().is_some()
        {
            return Ok(());
        }

        // F1 is the standard, terminal-friendly way to reach help. The modal
        // check above gives an open overlay first refusal, so the same key
        // closes help instead of stacking another overlay over it.
        if code == KeyCode::F(1) && modifiers.is_empty() {
            self.open_help();
            return Ok(());
        }

        if self.handle_onboarding_continue_prompt_key(code) {
            return Ok(());
        }

        // Inline hotkey feedback: when a known-but-rarely-used chord is pressed,
        // show "you just pressed X → does Y". Placed after the modal/overlay
        // handlers so overlay-local keys stay silent. Unknown chords are
        // reported at the fall-through points below.
        self.observe_known_hotkey(code, modifiers, false);

        if code == KeyCode::BackTab {
            self.cycle_model_favorite_hotkey();
            return Ok(());
        }

        // While the model picker preview is visible, route its favorite/default
        // hotkeys (Ctrl+O set default, Ctrl+N toggle favorite) to the focused
        // picker handler before the global control shortcuts can claim them. This
        // makes the hotkeys work directly in the preview list the user always
        // sees, without colliding with the readline/tmux keys (Ctrl+B/Ctrl+F).
        if self.model_picker_preview_hotkey(code, modifiers)? {
            return Ok(());
        }

        if self.pending_provider_failover.is_some() && !self.is_processing {
            if code == KeyCode::Esc {
                self.cancel_pending_provider_failover("Provider auto-switch canceled");
                return Ok(());
            }
            if !is_scroll_only_key(self, code, modifiers) {
                self.cancel_pending_provider_failover("Provider auto-switch canceled");
            }
        }

        // Accept an armed post-error fallback offer: switch to the next best
        // model/auth-method and resend the failed turn.
        if self.pending_fallback_offer.is_some()
            && !self.is_processing
            && self.fallback_switch_key_matches(code, modifiers)
        {
            self.apply_pending_fallback_offer();
            return Ok(());
        }

        // One-key resume of a terminally failed turn (P-2): the same accept
        // key as the fallback offer, used when no offer is armed. The failed
        // turn's state is already preserved in the session, so this continues
        // it in place on the current route.
        if self.failed_turn_resume.is_some()
            && !self.is_processing
            && self.fallback_switch_key_matches(code, modifiers)
            && self.resume_failed_turn()?
        {
            return Ok(());
        }

        // Accept an armed "merge the diverged update" offer: spawn a alphacode agent
        // to reconcile the branches. Shares the fallback-switch accept key.
        if self.merge_offer_key_matches(code, modifiers) {
            self.accept_update_merge_offer();
            return Ok(());
        }

        if is_next_prompt_new_session_hotkey(code, modifiers) {
            self.toggle_next_prompt_new_session_routing();
            return Ok(());
        }

        if self.handle_command_suggestion_key(code, modifiers) {
            return Ok(());
        }

        // Keyboard text selection in the composer. This runs before the Alt /
        // Ctrl chord handlers so `Alt+Shift+Left` extends the selection by word
        // instead of being swallowed by the plain word-movement binding.
        if handle_input_selection_key(self, code, modifiers) {
            return Ok(());
        }

        // `Ctrl+C` with a live composer selection copies it (universal muscle
        // memory) instead of quitting the app. Without a selection the chord
        // keeps its interrupt/quit meaning.
        if code == KeyCode::Char('c')
            && modifiers.contains(KeyModifiers::CONTROL)
            && !modifiers.contains(KeyModifiers::SUPER)
            && self.has_input_selection()
        {
            self.copy_input_selection_to_clipboard();
            return Ok(());
        }

        if handle_pre_control_shortcuts(self, code, modifiers) {
            return Ok(());
        }

        self.normalize_diagram_state();
        let diagram_available = self.diagram_available();

        // Ctrl / Alt(Option) / Cmd(Super) + Up all recall queued/pending messages
        // for editing and then walk prompt history. We accept any of the three
        // single modifiers so the gesture works regardless of which one a given
        // terminal forwards (some send Option as Alt, some forward Command as
        // Super), without the user having to rebind anything.
        if code == KeyCode::Up && is_prompt_recall_modifier(modifiers) {
            if retrieve_pending_message_for_edit(self) {
                return Ok(());
            }
            // Normalize to CONTROL so handle_prompt_history_navigation takes its
            // explicit-history path (jump straight into history even mid-draft).
            handle_prompt_history_navigation(self, KeyCode::Up, KeyModifiers::CONTROL);
            return Ok(());
        }

        if code == KeyCode::Down && is_prompt_recall_modifier(modifiers) {
            handle_prompt_history_navigation(self, KeyCode::Down, KeyModifiers::CONTROL);
            return Ok(());
        }

        // Ctrl+F opens find-in-page over the rendered transcript. This is the
        // chord every editor and browser uses for "find", so it is worth the
        // one binding it takes from the composer: word-forward stays
        // available on Alt+F and Ctrl+Right.
        if code == KeyCode::Char('f') && modifiers.contains(KeyModifiers::CONTROL) {
            self.open_transcript_search();
            return Ok(());
        }

        // Handle ctrl combos regardless of processing state
        if modifiers.contains(KeyModifiers::CONTROL)
            && handle_global_control_shortcuts(self, code, diagram_available)
        {
            return Ok(());
        }

        // Ctrl+Enter / Cmd+Enter: alternate send during processing
        if code == KeyCode::Enter
            && modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
        {
            handle_alternate_enter(self);
            return Ok(());
        }

        // Shift+Enter, Alt/Option+Enter, and the trailing-backslash fallback all
        // insert a newline in the input box.
        if newline::enter_inserts_newline(self, code, modifiers) {
            return Ok(());
        }

        // When the model picker preview is visible, arrow keys navigate the picker list
        if self
            .inline_interactive_state
            .as_ref()
            .map(|p| p.preview)
            .unwrap_or(false)
        {
            match code {
                KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                    return self.handle_inline_interactive_key(code, modifiers);
                }
                _ => {}
            }
        }

        if handle_multiline_input_navigation(self, code, modifiers)
            || handle_prompt_history_navigation(self, code, modifiers)
        {
            return Ok(());
        }

        if let Some(text) = text_input.or_else(|| text_input_for_key(code, modifiers)) {
            handle_text_input(self, &text);
            return Ok(());
        }

        // Never fall through and insert literal text for unhandled Ctrl+key chords. This stays
        // after text_input so Ctrl+Alt/AltGr symbols delivered as final printable text still work.
        if modifiers.contains(KeyModifiers::CONTROL) {
            self.note_unrecognized_hotkey(code, modifiers, false);
            return Ok(());
        }

        if code == KeyCode::Enter {
            // Stray post-paste Enter from some terminals is not a submit (#544).
            if paste_guard::consume_paste_trailing_enter() {
                self.set_status_notice("Paste protected · press Enter again to send");
                return Ok(());
            }
            // During the onboarding model-selection phase, Enter on an empty
            // prompt opens the model picker instead of submitting nothing.
            if self.input.trim().is_empty()
                && matches!(
                    self.onboarding_phase(),
                    Some(crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase::ModelSelect)
                )
            {
                self.open_model_picker();
                return Ok(());
            }
            handle_enter(self);
            return Ok(());
        }

        // A modified chord (or function key) that reached this point is not
        // bound to anything; tell the user instead of silently swallowing it or
        // inserting a surprise character.
        self.note_unrecognized_hotkey(code, modifiers, false);

        if handle_basic_key(self, code) {
            return Ok(());
        }

        Ok(())
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn request_full_redraw(&mut self) {
        self.force_full_redraw = true;
    }
}

impl App {
    /// Arm a full re-emit of every cell on the next frame without an
    /// intermediate ED2 clear escape. Prefer this over `request_full_redraw`
    /// when the real screen has not diverged from ratatui's model (e.g. chat
    /// scrolling), so image placeholder cells do not flash blank (issue #404).
    pub(in crate::alphacode_tui::tui::app) fn request_full_repaint(&mut self) {
        self.force_full_repaint = true;
    }
}

impl App {
    pub(super) fn commit_resize_redraw(&mut self, now: std::time::Instant) -> bool {
        self.last_resize_redraw = Some(now);
        self.resize_redraw_pending = false;
        self.handle_diagram_geometry_change();
        true
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn should_redraw_after_resize(&mut self) -> bool {
        let now = std::time::Instant::now();
        match self.last_resize_redraw {
            Some(last) if now.duration_since(last) < Self::RESIZE_REDRAW_MIN_INTERVAL => {
                self.resize_redraw_pending = true;
                false
            }
            _ => self.commit_resize_redraw(now),
        }
    }
}

impl App {
    /// Flush the trailing edge of a debounced resize burst. Without this, the
    /// last resize event can be suppressed after an intermediate frame, leaving
    /// width/height-sensitive Mermaid placeholders and image state stale until
    /// some unrelated UI event happens to redraw the terminal.
    pub(in crate::alphacode_tui::tui::app) fn flush_pending_resize_redraw(&mut self) -> bool {
        if !self.resize_redraw_pending {
            return false;
        }
        let now = std::time::Instant::now();
        match self.last_resize_redraw {
            Some(last) if now.duration_since(last) < Self::RESIZE_REDRAW_MIN_INTERVAL => false,
            _ => self.commit_resize_redraw(now),
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn update_copy_badge_key_event(
        &mut self,
        event: crossterm::event::KeyEvent,
    ) {
        use crossterm::event::{KeyCode, KeyEventKind, ModifierKeyCode};

        self.prune_copy_badge_ui();
        let pulse_until = std::time::Instant::now() + std::time::Duration::from_millis(240);

        match (event.kind, event.code) {
            (KeyEventKind::Press | KeyEventKind::Repeat, KeyCode::Modifier(modifier)) => {
                match modifier {
                    ModifierKeyCode::LeftAlt | ModifierKeyCode::RightAlt => {
                        self.copy_badge_ui.alt_active = true;
                        self.copy_badge_ui.alt_pulse_until = Some(pulse_until);
                    }
                    ModifierKeyCode::LeftShift | ModifierKeyCode::RightShift => {
                        self.copy_badge_ui.shift_active = true;
                        self.copy_badge_ui.shift_pulse_until = Some(pulse_until);
                    }
                    _ => {}
                }
            }
            (KeyEventKind::Release, KeyCode::Modifier(modifier)) => match modifier {
                ModifierKeyCode::LeftAlt | ModifierKeyCode::RightAlt => {
                    self.copy_badge_ui.alt_active = false;
                }
                ModifierKeyCode::LeftShift | ModifierKeyCode::RightShift => {
                    self.copy_badge_ui.shift_active = false;
                }
                _ => {}
            },
            (KeyEventKind::Press | KeyEventKind::Repeat, KeyCode::Char(c)) => {
                if event.modifiers.contains(KeyModifiers::ALT) {
                    self.copy_badge_ui.alt_pulse_until = Some(pulse_until);
                }
                if event.modifiers.contains(KeyModifiers::SHIFT) || c.is_ascii_uppercase() {
                    self.copy_badge_ui.shift_pulse_until = Some(pulse_until);
                }
                self.record_copy_badge_key_press(c);
            }
            (KeyEventKind::Release, KeyCode::Char(c)) => {
                if let Some((active, _)) = self.copy_badge_ui.key_active
                    && active.eq_ignore_ascii_case(&c)
                {
                    self.copy_badge_ui.key_active = None;
                }
                if !event.modifiers.contains(KeyModifiers::ALT) {
                    self.copy_badge_ui.alt_active = false;
                }
                if !event.modifiers.contains(KeyModifiers::SHIFT) {
                    self.copy_badge_ui.shift_active = false;
                }
            }
            _ => {}
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn record_copy_badge_key_press(&mut self, key: char) {
        let expiry = std::time::Instant::now() + std::time::Duration::from_millis(240);
        self.copy_badge_ui.key_active = Some((key, expiry));
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn record_copy_badge_feedback(
        &mut self,
        key: char,
        success: bool,
    ) {
        self.copy_badge_ui.copied_feedback =
            Some(crate::alphacode_tui::tui::app::CopyBadgeFeedback {
                key,
                success,
                expires_at: std::time::Instant::now() + std::time::Duration::from_millis(1100),
            });
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn prune_copy_badge_ui(&mut self) {
        let now = std::time::Instant::now();
        if self
            .copy_badge_ui
            .alt_pulse_until
            .map(|expires_at| expires_at <= now)
            .unwrap_or(false)
        {
            self.copy_badge_ui.alt_pulse_until = None;
        }
        if self
            .copy_badge_ui
            .shift_pulse_until
            .map(|expires_at| expires_at <= now)
            .unwrap_or(false)
        {
            self.copy_badge_ui.shift_pulse_until = None;
        }
        if self
            .copy_badge_ui
            .key_active
            .as_ref()
            .map(|(_, expires_at)| *expires_at <= now)
            .unwrap_or(false)
        {
            self.copy_badge_ui.key_active = None;
        }
        if self
            .copy_badge_ui
            .copied_feedback
            .as_ref()
            .map(|feedback| feedback.expires_at <= now)
            .unwrap_or(false)
        {
            self.copy_badge_ui.copied_feedback = None;
        }
        if self
            .copy_badge_ui
            .expand_feedback_until
            .map(|expires_at| expires_at <= now)
            .unwrap_or(false)
        {
            self.copy_badge_ui.expand_feedback_until = None;
            self.copy_badge_ui.expand_feedback_line = None;
        }
    }
}
