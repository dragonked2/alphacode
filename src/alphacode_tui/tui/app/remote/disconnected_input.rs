//! Disconnected input.
use super::*;

pub(super) fn handle_terminal_event_while_disconnected(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    event: Option<std::result::Result<Event, std::io::Error>>,
) -> Result<bool> {
    let mut needs_redraw = false;

    match event {
        Some(Ok(Event::FocusGained)) => {
            needs_redraw |= app.set_client_focused(true);
            app.note_client_focus(true);
        }
        Some(Ok(Event::FocusLost)) => {
            app.set_client_focused(false);
        }
        Some(Ok(Event::Key(key))) => {
            app.note_client_interaction();
            app.update_copy_badge_key_event(key);
            if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
                handle_disconnected_key_event(app, key)?;
            }
            needs_redraw = true;
        }
        Some(Ok(Event::Paste(text))) => {
            app.note_client_interaction();
            app.handle_paste(text);
            needs_redraw = true;
        }
        Some(Ok(Event::Mouse(mouse))) => {
            if !matches!(mouse.kind, MouseEventKind::Moved) {
                app.note_client_interaction();
                handle_mouse_event(app, mouse);
                needs_redraw = true;
            }
        }
        Some(Ok(Event::Resize(_, _))) => {
            needs_redraw = app.should_redraw_after_resize();
        }
        None => {
            // Input EOF: if the controlling terminal is gone this client is an
            // orphan (window died without a deliverable SIGHUP). Quit instead
            // of reconnect-looping forever with no way to ever receive input.
            if super::super::terminal_liveness::terminal_abandoned() {
                crate::logging::warn(
                    "Terminal input closed and controlling terminal is gone while disconnected; exiting orphaned client",
                );
                app.should_quit = true;
            }
        }
        _ => {}
    }

    if needs_redraw {
        terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
    }

    Ok(app.should_quit)
}

pub(super) fn handle_disconnected_local_command(app: &mut App, trimmed: &str) -> bool {
    let handled = super::super::commands_dispatch::dispatch_local_command(app, trimmed);

    if handled {
        if trimmed.starts_with('/') {
            crate::telemetry::record_command_family(trimmed);
        }
        app.input.clear();
        app.cursor_pos = 0;
        app.reset_tab_completion();
        app.sync_model_picker_preview_from_input();
        app.clear_input_undo_history();
    }

    handled
}

pub(super) fn queue_message_for_reconnect(app: &mut App) {
    input::promote_dropped_images(app);
    let trimmed = app.input.trim().to_string();
    if trimmed.is_empty() {
        return;
    }

    if trimmed.starts_with('/') {
        if handle_disconnected_local_command(app, &trimmed) {
            return;
        }
        app.set_status_notice("This command requires a live connection");
        return;
    }

    let prepared = input::take_prepared_input(app);
    app.queued_messages.push(prepared.expanded);

    let queued_count = app.queued_messages.len();
    app.set_status_notice(format!(
        "Queued for send after reconnect ({} message{})",
        queued_count,
        if queued_count == 1 { "" } else { "s" }
    ));
}

#[cfg(test)]
pub(in crate::alphacode_tui::tui::app) fn handle_disconnected_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Result<()> {
    handle_disconnected_key_internal(app, code, modifiers, None)
}

pub(in crate::alphacode_tui::tui::app) fn handle_disconnected_key_event(
    app: &mut App,
    event: KeyEvent,
) -> Result<()> {
    handle_disconnected_key_internal(
        app,
        event.code,
        event.modifiers,
        input::text_input_for_key_event(&event),
    )
}

pub(super) fn handle_disconnected_key_internal(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
    text_input: Option<String>,
) -> Result<()> {
    let mut code = code;
    let mut modifiers = modifiers;
    ctrl_bracket_fallback_to_esc(&mut code, &mut modifiers);

    if input::handle_navigation_shortcuts(app, code, modifiers)
        || input::handle_workspace_widget_shortcut(app, code, modifiers)
    {
        return Ok(());
    }

    if input::is_clipboard_paste_shortcut(code, modifiers) {
        app.paste_from_clipboard();
        return Ok(());
    }

    if modifiers.contains(KeyModifiers::CONTROL) {
        match code {
            KeyCode::Char('c') | KeyCode::Char('d') => {
                app.handle_quit_request();
                return Ok(());
            }
            KeyCode::Char('l') if !app.diff_pane_visible() => {
                app.clear_view_keep_context();
                return Ok(());
            }
            _ => {
                if input::handle_control_key(app, code) {
                    return Ok(());
                }
            }
        }
    }

    let macos_option_shortcut =
        crate::alphacode_tui::tui::keybind::shortcut_char_for_macos_option_key(code, modifiers);
    if modifiers.contains(KeyModifiers::ALT) && input::handle_alt_key(app, code) {
        return Ok(());
    }
    if let Some(shortcut) = macos_option_shortcut
        && input::handle_alt_key(app, KeyCode::Char(shortcut))
    {
        return Ok(());
    }

    if modifiers.contains(KeyModifiers::SUPER) {
        match code {
            KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('\u{7f}') => {
                input::delete_input_to_start(app);
                return Ok(());
            }
            KeyCode::Left | KeyCode::Home | KeyCode::Char('a') => {
                app.cursor_pos = 0;
                return Ok(());
            }
            KeyCode::Right | KeyCode::End | KeyCode::Char('e') => {
                app.cursor_pos = app.input.len();
                return Ok(());
            }
            KeyCode::Char('z') => {
                app.undo_input_change();
                return Ok(());
            }
            KeyCode::Char('x') => {
                input::cut_input_line_to_clipboard(app);
                return Ok(());
            }
            KeyCode::Char('v') => {
                app.paste_from_clipboard();
                return Ok(());
            }
            _ => {}
        }
    }

    if code == KeyCode::Enter && modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) {
        queue_message_for_reconnect(app);
        return Ok(());
    }

    if app.new_terminal_key_matches(code, modifiers) {
        app.handle_new_terminal_hotkey();
        return Ok(());
    }

    if app.open_resume_key_matches(code, modifiers) {
        app.open_session_picker();
        return Ok(());
    }

    if crate::alphacode_tui::tui::app::input::newline::enter_inserts_newline(app, code, modifiers) {
        return Ok(());
    }

    if let Some(text) = text_input.or_else(|| input::text_input_for_key(code, modifiers)) {
        input::handle_text_input(app, &text);
        return Ok(());
    }

    // Never fall through and insert literal text for unhandled Ctrl+key chords. This stays after
    // text_input so Ctrl+Alt/AltGr symbols delivered as final printable text still work.
    if modifiers.contains(KeyModifiers::CONTROL) {
        return Ok(());
    }

    match code {
        KeyCode::Char(c) => handle_remote_char_input(app, c),
        KeyCode::Backspace => {
            if app.cursor_pos > 0 {
                let prev =
                    super::super::super::core::prev_grapheme_boundary(&app.input, app.cursor_pos);
                app.remember_input_undo_state();
                app.replace_input_range(prev..app.cursor_pos, "");
                app.cursor_pos = prev;
                app.reset_tab_completion();
                app.sync_model_picker_preview_from_input();
            }
        }
        KeyCode::Delete => {
            if app.cursor_pos < app.input.len() {
                let next =
                    super::super::super::core::next_grapheme_boundary(&app.input, app.cursor_pos);
                app.remember_input_undo_state();
                app.replace_input_range(app.cursor_pos..next, "");
                app.reset_tab_completion();
                app.sync_model_picker_preview_from_input();
            }
        }
        KeyCode::Left => {
            if app.cursor_pos > 0 {
                app.cursor_pos =
                    super::super::super::core::prev_grapheme_boundary(&app.input, app.cursor_pos);
            }
        }
        KeyCode::Right => {
            if app.cursor_pos < app.input.len() {
                app.cursor_pos =
                    super::super::super::core::next_grapheme_boundary(&app.input, app.cursor_pos);
            }
        }
        KeyCode::Home => app.cursor_pos = 0,
        KeyCode::End => app.cursor_pos = app.input.len(),
        KeyCode::Tab => {
            app.autocomplete();
        }
        KeyCode::Enter => {
            queue_message_for_reconnect(app);
        }
        KeyCode::Up | KeyCode::PageUp => {
            let inc = if code == KeyCode::PageUp { 10 } else { 1 };
            app.scroll_up(inc);
        }
        KeyCode::Down | KeyCode::PageDown => {
            let dec = if code == KeyCode::PageDown { 10 } else { 1 };
            app.scroll_down(dec);
        }
        KeyCode::Esc => {
            app.follow_chat_bottom();
            input::clear_input_for_escape(app);
        }
        _ => {}
    }

    Ok(())
}
