//! Keybindings.
use super::*;

pub(in crate::alphacode_tui::tui::app) fn handle_control_key(app: &mut App, code: KeyCode) -> bool {
    match code {
        KeyCode::Char('u') => {
            delete_input_to_start(app);
            true
        }
        KeyCode::Char('k') => {
            delete_input_to_end(app);
            true
        }
        KeyCode::Char('z') => {
            app.undo_input_change();
            true
        }
        KeyCode::Char('x') => {
            // `Ctrl+X` cuts the selection when there is one, and the whole
            // draft otherwise (the historic behaviour).
            if app.has_input_selection() {
                app.cut_input_selection_to_clipboard();
            } else {
                cut_input_line_to_clipboard(app);
            }
            true
        }
        KeyCode::Char('a') => {
            app.cursor_pos = 0;
            true
        }
        KeyCode::Char('e') => {
            app.cursor_pos = app.input.len();
            true
        }
        KeyCode::Char('b') => {
            if app.cursor_pos > 0 {
                app.cursor_pos = app.find_word_boundary_back();
            }
            true
        }
        KeyCode::Char('f') => {
            if app.cursor_pos < app.input.len() {
                app.cursor_pos = app.find_word_boundary_forward();
            }
            true
        }
        KeyCode::Char('w') | KeyCode::Char('\u{8}') | KeyCode::Backspace => {
            delete_input_word_back(app);
            true
        }
        KeyCode::Char('s') => {
            app.toggle_input_stash();
            true
        }
        KeyCode::Char('p') => {
            super::super::commands::toggle_auto_poke_hotkey_local(app);
            true
        }
        KeyCode::Char('v') => {
            paste_from_clipboard(app);
            true
        }
        KeyCode::Tab | KeyCode::Char('t') => {
            // Queue mode was removed: mid-turn prompts now always interleave.
            true
        }
        KeyCode::Left => {
            if app.cursor_pos > 0 {
                app.cursor_pos = app.find_word_boundary_back();
            }
            true
        }
        KeyCode::Right => {
            if app.cursor_pos < app.input.len() {
                app.cursor_pos = app.find_word_boundary_forward();
            }
            true
        }
        KeyCode::Up => {
            retrieve_pending_message_for_edit(app);
            true
        }
        _ => false,
    }
}

pub(in crate::alphacode_tui::tui::app) fn delete_input_to_start(app: &mut App) {
    if app.cursor_pos > 0 {
        app.remember_input_undo_state();
    }
    app.replace_input_range(0..app.cursor_pos, "");
    app.cursor_pos = 0;
    app.sync_model_picker_preview_from_input();
}

pub(in crate::alphacode_tui::tui::app) fn delete_input_to_end(app: &mut App) {
    if app.cursor_pos < app.input.len() {
        app.remember_input_undo_state();
    }
    app.replace_input_range(app.cursor_pos..app.input.len(), "");
    app.sync_model_picker_preview_from_input();
}

pub(in crate::alphacode_tui::tui::app) fn handle_super_key(app: &mut App, code: KeyCode) -> bool {
    match code {
        // Cmd+5 toggles the onboarding simulator (a dev aid for walking through
        // every first-run onboarding screen without touching real auth state).
        KeyCode::Char('5') => {
            app.toggle_onboarding_simulator();
            true
        }
        // macOS terminals that forward Command may report Command+Delete as Super+Backspace,
        // Super+Delete, or Super+DEL. Treat all of them as delete-the-previous-word, matching
        // the requested Cmd+Backspace = delete-by-word behavior.
        KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('\u{7f}') => {
            delete_input_word_back(app);
            true
        }
        KeyCode::Left | KeyCode::Home | KeyCode::Char('a') => {
            app.cursor_pos = 0;
            true
        }
        KeyCode::Right | KeyCode::End | KeyCode::Char('e') => {
            app.cursor_pos = app.input.len();
            true
        }
        KeyCode::Char('z') => {
            app.undo_input_change();
            true
        }
        KeyCode::Char('x') => {
            // `Cmd+X` cuts the selection when there is one, and the whole
            // draft otherwise (the historic behaviour).
            if app.has_input_selection() {
                app.cut_input_selection_to_clipboard();
            } else {
                cut_input_line_to_clipboard(app);
            }
            true
        }
        KeyCode::Char('v') => {
            paste_from_clipboard(app);
            true
        }
        _ => false,
    }
}

pub(in crate::alphacode_tui::tui::app) fn delete_input_word_back(app: &mut App) {
    let start = app.find_word_boundary_back();
    if start < app.cursor_pos {
        app.remember_input_undo_state();
    }
    app.replace_input_range(start..app.cursor_pos, "");
    app.cursor_pos = start;
    app.sync_model_picker_preview_from_input();
}

pub(in crate::alphacode_tui::tui::app) fn handle_alt_key(app: &mut App, code: KeyCode) -> bool {
    match code {
        // Alt/Option+Left/Right move by word, matching Alt+B / Alt+F.
        KeyCode::Left | KeyCode::Char('b') => {
            app.cursor_pos = app.find_word_boundary_back();
            true
        }
        KeyCode::Right | KeyCode::Char('f') => {
            app.cursor_pos = app.find_word_boundary_forward();
            true
        }
        KeyCode::Char('d') => {
            let end = app.find_word_boundary_forward();
            if app.cursor_pos < end {
                app.remember_input_undo_state();
            }
            app.replace_input_range(app.cursor_pos..end, "");
            app.sync_model_picker_preview_from_input();
            true
        }
        // macOS terminals vary between Backspace, Delete, and DEL for Option+Delete.
        // Keep all aliases on word-delete-back so the documented Alt/Option+Backspace works.
        KeyCode::Backspace | KeyCode::Delete | KeyCode::Char('\u{7f}') => {
            delete_input_word_back(app);
            true
        }
        KeyCode::Char('v') => {
            paste_from_clipboard(app);
            true
        }
        KeyCode::Char('a') if app.input.is_empty() => {
            app.copy_chat_viewport_context_to_clipboard();
            true
        }
        _ => false,
    }
}

pub(in crate::alphacode_tui::tui::app) fn handle_navigation_shortcuts(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if let Some(amount) = app.scroll_keys.scroll_amount(code, modifiers) {
        if amount < 0 {
            app.scroll_up((-amount) as usize);
        } else {
            app.scroll_down(amount as usize);
        }
        return true;
    }

    if let Some(dir) = app.scroll_keys.prompt_jump(code, modifiers) {
        if dir < 0 {
            app.scroll_to_prev_prompt();
        } else {
            app.scroll_to_next_prompt();
        }
        return true;
    }

    if let Some(ratio) = App::ctrl_side_panel_ratio_preset(&code, modifiers) {
        app.set_side_panel_ratio_preset(ratio);
        return true;
    }

    if let Some(rank) = App::ctrl_prompt_rank(&code, modifiers) {
        app.scroll_to_recent_prompt_rank(rank);
        return true;
    }

    if app.scroll_keys.is_bookmark(code, modifiers) {
        app.toggle_scroll_bookmark();
        return true;
    }

    if app.toggle_keys.diff_mode_cycle.matches(code, modifiers) {
        app.diff_mode = app.diff_mode.cycle();
        if !app.diff_pane_visible() {
            app.diff_pane_focus = false;
        }
        let status = format!("Diffs: {}", app.diff_mode.label());
        app.set_status_notice(&status);
        return true;
    }

    false
}

pub(in crate::alphacode_tui::tui::app) fn handle_workspace_widget_shortcut(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let latest = code == KeyCode::End && modifiers == KeyModifiers::CONTROL;
    let overview =
        matches!(code, KeyCode::PageUp | KeyCode::PageDown) && modifiers == KeyModifiers::ALT;
    if !(latest || overview)
        || app.diff_pane_focus
        || app.diagram_focus
        || app.swarm_panel_focused
        || app.copy_selection_mode
        || app.config_overlay.is_some()
        || app.model_status_scroll.is_some()
        || app.help_scroll.is_some()
        || app.changelog_scroll.is_some()
        || app.transcript_search_is_open()
        || app.prompt_history_search.is_some()
        || app.session_picker_overlay.is_some()
        || app.login_picker_overlay.is_some()
        || app.account_picker_overlay.is_some()
        || app
            .inline_interactive_state
            .as_ref()
            .is_some_and(|picker| !picker.preview)
    {
        return false;
    }

    if latest {
        app.jump_to_latest_reply();
        return true;
    }
    if crate::alphacode_tui::tui::info_widget::cycle_overview_tab(code == KeyCode::PageDown) {
        app.request_full_repaint();
        return true;
    }
    false
}

pub(in crate::alphacode_tui::tui::app) fn is_scroll_only_key(
    app: &App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let mut code = code;
    let mut modifiers = modifiers;
    ctrl_bracket_fallback_to_esc(&mut code, &mut modifiers);

    if app.scroll_keys.scroll_amount(code, modifiers).is_some()
        || app.scroll_keys.prompt_jump(code, modifiers).is_some()
        || (code == KeyCode::End && modifiers == KeyModifiers::CONTROL)
        || App::ctrl_side_panel_ratio_preset(&code, modifiers).is_some()
        || App::ctrl_prompt_rank(&code, modifiers).is_some()
        || app.scroll_keys.is_bookmark(code, modifiers)
        || (modifiers.contains(KeyModifiers::ALT)
            && matches!(code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&'g')))
    {
        return true;
    }

    if app.diff_pane_focus && !modifiers.contains(KeyModifiers::CONTROL) {
        match code {
            KeyCode::Char('j')
            | KeyCode::Down
            | KeyCode::Char('k')
            | KeyCode::Up
            | KeyCode::Char('d')
            | KeyCode::PageDown
            | KeyCode::Char('u')
            | KeyCode::PageUp
            | KeyCode::Char('g')
            | KeyCode::Home
            | KeyCode::Char('G')
            | KeyCode::End
            | KeyCode::Char('+')
            | KeyCode::Char('=')
            | KeyCode::Char('-')
            | KeyCode::Char('0')
            | KeyCode::Esc => return true,
            _ => {}
        }
    }

    let diagram_available = app.diagram_available();
    if diagram_available && app.diagram_focus && !modifiers.contains(KeyModifiers::CONTROL) {
        match code {
            KeyCode::Char('h')
            | KeyCode::Left
            | KeyCode::Char('l')
            | KeyCode::Right
            | KeyCode::Char('k')
            | KeyCode::Up
            | KeyCode::Char('j')
            | KeyCode::Down
            | KeyCode::Char('+')
            | KeyCode::Char('=')
            | KeyCode::Char('-')
            | KeyCode::Char('_')
            | KeyCode::Char(']')
            | KeyCode::Char('[')
            | KeyCode::Char('o')
            | KeyCode::Esc => return true,
            _ => {}
        }
    }

    if modifiers.contains(KeyModifiers::CONTROL) {
        if diagram_available {
            match code {
                KeyCode::Left | KeyCode::Right | KeyCode::Char('h') | KeyCode::Char('l') => {
                    return true;
                }
                _ => {}
            }
        }
        if app.diff_pane_visible() {
            match code {
                KeyCode::Char('h') | KeyCode::Char('l') => return true,
                _ => {}
            }
        }
    }

    false
}

pub(in crate::alphacode_tui::tui::app) fn handle_pre_control_shortcuts(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    // Plain Ctrl+K kills to end of line (emacs habit). Ctrl+Shift+K must fall
    // through to the scroll handler: with the Kitty keyboard protocol enabled,
    // terminals report Ctrl+Shift+K as Char('k') + CONTROL|SHIFT, so without the
    // Shift guard this would swallow the scroll-up chord and wipe the draft.
    if modifiers.contains(KeyModifiers::CONTROL)
        && !modifiers.contains(KeyModifiers::SHIFT)
        && matches!(code, KeyCode::Char('k'))
        && !app.input.is_empty()
    {
        delete_input_to_end(app);
        return true;
    }

    if is_clipboard_paste_shortcut(code, modifiers) {
        paste_from_clipboard_shortcut(app, modifiers);
        return true;
    }

    let macos_option_shortcut =
        crate::alphacode_tui::tui::keybind::shortcut_char_for_macos_option_key(code, modifiers);
    if app.toggle_keys.copy_selection.matches(code, modifiers) {
        app.toggle_copy_selection_mode();
        return true;
    }

    if handle_visible_copy_shortcut(app, code, modifiers) {
        return true;
    }

    if app.toggle_keys.side_panel.matches(code, modifiers) {
        app.toggle_side_panel();
        return true;
    }
    if app.toggle_keys.diagram_pane.matches(code, modifiers) {
        app.toggle_diagram_pane_position();
        return true;
    }
    if app.toggle_keys.typing_scroll_lock.matches(code, modifiers) {
        app.toggle_typing_scroll_lock();
        return true;
    }
    if app.toggle_keys.info_widget.matches(code, modifiers) {
        crate::alphacode_tui::tui::info_widget::toggle_enabled();
        let status = if crate::alphacode_tui::tui::info_widget::is_enabled() {
            "Info widget: ON"
        } else {
            "Info widget: OFF"
        };
        app.set_status_notice(status);
        return true;
    }
    if app.toggle_keys.todo_card.matches(code, modifiers) {
        app.toggle_todo_card();
        return true;
    }
    if app.dictation_key_matches(code, modifiers) {
        app.handle_dictation_trigger();
        return true;
    }

    // Swarm views: Alt+N cycles chat → inline controls → full live page → chat.
    // Selection/open/prompt controls stay available in both active views, while
    // plain typing continues to flow to the chat input.
    if app.toggle_keys.swarm_panel_focus.matches(code, modifiers) {
        match app.cycle_swarm_panel_view() {
            super::super::tui_state::SwarmPanelView::Chat => {
                app.set_status_notice("Swarm view closed");
            }
            super::super::tui_state::SwarmPanelView::Controls => {
                app.set_status_notice(crate::alphacode_tui::tui::keybind::swarm_view_hint(
                    "full page",
                ));
            }
            super::super::tui_state::SwarmPanelView::FullPage => {
                app.set_status_notice(crate::alphacode_tui::tui::keybind::swarm_page_hint());
            }
        }
        return true;
    }
    {
        use crate::alphacode_tui::tui::TuiState as _;
        if app.swarm_panel_focused() && app.handle_swarm_panel_key(code, modifiers) {
            return true;
        }
    }
    if app.new_terminal_key_matches(code, modifiers) {
        app.handle_new_terminal_hotkey();
        return true;
    }
    if app.open_resume_key_matches(code, modifiers) {
        app.record_keybinding_fast(super::super::shortcut_hints::LearnableAction::Resume);
        app.open_session_picker();
        return true;
    }
    if let Some(direction) = app.model_switch_keys.direction_for(code, modifiers) {
        app.record_keybinding_fast(super::super::shortcut_hints::LearnableAction::ModelSwitch);
        app.cycle_model(direction);
        return true;
    }
    if let Some(direction) = app.effort_switch_keys.direction_for(code, modifiers) {
        app.record_keybinding_fast(super::super::shortcut_hints::LearnableAction::EffortCycle);
        app.cycle_effort(direction);
        return true;
    }
    if cfg!(target_os = "macos")
        && !matches!(app.status, ProcessingStatus::RunningTool(_))
        && let Some(direction) = app
            .effort_switch_keys
            .macos_option_arrow_escape_direction_for(code, modifiers)
    {
        app.cycle_effort(direction);
        return true;
    }
    if app.centered_toggle_keys.matches(code, modifiers) {
        app.record_keybinding_fast(super::super::shortcut_hints::LearnableAction::Alignment);
        app.toggle_centered_mode();
        return true;
    }

    app.normalize_diagram_state();
    let diagram_available = app.diagram_available();
    if app.handle_diagram_focus_key(code, modifiers, diagram_available) {
        return true;
    }
    if app.handle_diff_pane_focus_key(code, modifiers) {
        return true;
    }
    if modifiers.contains(KeyModifiers::ALT) && handle_alt_key(app, code) {
        return true;
    }
    if let Some(shortcut) = macos_option_shortcut
        && handle_alt_key(app, KeyCode::Char(shortcut))
    {
        return true;
    }
    if modifiers.contains(KeyModifiers::SUPER) && handle_super_key(app, code) {
        return true;
    }

    handle_navigation_shortcuts(app, code, modifiers)
        || handle_workspace_widget_shortcut(app, code, modifiers)
}

pub(in crate::alphacode_tui::tui::app) fn handle_visible_copy_shortcut(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let Some(c) = visible_copy_shortcut_key(code, modifiers) else {
        return false;
    };

    // Many terminals encode Alt+Shift+<letter> as just Alt + uppercase letter
    // instead of reporting an explicit Shift modifier. Accept either form so the
    // on-screen [Alt] [⇧] copy badges behave consistently.
    let explicit_shift = modifiers.contains(KeyModifiers::SHIFT);
    let implicit_shift = c.is_ascii_uppercase();
    let macos_option_shift =
        crate::alphacode_tui::tui::keybind::shortcut_char_for_macos_option_shift_key(
            code, modifiers,
        )
        .is_some();
    if !explicit_shift && !implicit_shift && !macos_option_shift {
        // Some terminals report Alt+Shift+E as Alt+lowercase `e` with no
        // explicit SHIFT modifier. Keep the relaxed fallback scoped to the
        // expand badge so plain Alt+letter copy shortcuts do not become active.
        if c.eq_ignore_ascii_case(&'e')
            && (expand_paste_at_caret(app) || handle_expand_edit_badge_shortcut(app, c))
        {
            return true;
        }
        return false;
    }

    if c.eq_ignore_ascii_case(&'e') && expand_paste_at_caret(app) {
        return true;
    }

    if handle_expand_edit_badge_shortcut(app, c) {
        return true;
    }

    if handle_inline_image_toggle_shortcut(app, c) {
        return true;
    }

    if let Some(target) = crate::alphacode_tui::tui::ui::recent_flicker_copy_target_for_key(c)
        .or_else(|| crate::alphacode_tui::tui::ui::visible_copy_target_for_key(c))
    {
        let success = super::super::copy_to_clipboard(&target.content);
        app.record_copy_badge_key_press(c);
        app.record_copy_badge_feedback(c, success);
        if success {
            app.set_status_notice(target.copied_notice);
        } else {
            app.set_status_notice(format!("Failed to copy {}", target.kind_label));
        }
        return true;
    }

    false
}

pub(super) fn visible_copy_shortcut_key(code: KeyCode, modifiers: KeyModifiers) -> Option<char> {
    if let Some(key) = crate::alphacode_tui::tui::keybind::shortcut_char_for_macos_option_shift_key(
        code, modifiers,
    ) {
        return Some(key);
    }

    let KeyCode::Char(c) = code else {
        return None;
    };

    modifiers.contains(KeyModifiers::ALT).then_some(c)
}

/// Alt+Shift+I toggles inline transcript images between expanded and
/// collapsed label stubs. Only active when the transcript actually has
/// inline images, so the chord stays inert otherwise.
pub(super) fn handle_inline_image_toggle_shortcut(app: &mut App, key: char) -> bool {
    if !key.eq_ignore_ascii_case(&'i') {
        return false;
    }
    use crate::alphacode_tui::tui::TuiState as _;
    if app.side_pane_images_signature().0 == 0 {
        return false;
    }
    app.record_copy_badge_key_press('i');
    app.toggle_inline_images();
    true
}

pub(super) fn expand_paste_at_caret(app: &mut App) -> bool {
    if app.diff_pane_focus || app.diagram_focus {
        return false;
    }
    let Some((range, text)) = app
        .pasted_contents
        .token_at_caret(&app.input, app.cursor_pos)
    else {
        return false;
    };
    let text = strip_terminal_control_sequences(&text);
    app.remember_input_undo_state();
    app.clear_input_selection();
    let cursor = range.start + text.len();
    app.replace_input_range(range, &text);
    app.cursor_pos = cursor;
    app.set_status_notice("Paste expanded for editing");
    true
}

pub(super) fn handle_expand_edit_badge_shortcut(app: &mut App, key: char) -> bool {
    if !key.eq_ignore_ascii_case(&'e') {
        return false;
    }

    let visible_expand_badge = crate::alphacode_tui::tui::ui::visible_expand_edit_badge();
    let has_edit_tool_message = app.display_edit_tool_message_count > 0
        || app.display_messages.iter().any(|message| {
            message
                .tool_data
                .as_ref()
                .map(|tool| crate::alphacode_tui::tui::ui::tools_ui::is_edit_tool_name(&tool.name))
                .unwrap_or(false)
        });

    // The inline edit badge is rendered from the inline diff mode itself, while
    // opening it from other diff modes requires at least one edit tool message.
    // Keep this predicate in one place so the [Alt] [⇧] [E] badge uses the same
    // shortcut path as visible copy badges without falling through to copy key E.
    if !visible_expand_badge && !app.diff_mode.is_inline() && !has_edit_tool_message {
        return false;
    }

    if app.diff_mode.is_full_inline() {
        return false;
    }

    app.diff_mode = crate::config::DiffDisplayMode::FullInline;
    app.record_copy_badge_key_press('e');
    app.copy_badge_ui.expand_feedback_until =
        Some(std::time::Instant::now() + std::time::Duration::from_millis(1100));
    app.copy_badge_ui.expand_feedback_line =
        crate::alphacode_tui::tui::ui::visible_expand_edit_badge_line();
    app.set_status_notice(format!(
        "Expanded edit diffs · Diffs: {}",
        app.diff_mode.label()
    ));
    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_modal_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Result<bool> {
    // The transcript find-in-page overlay claims every key while it is open,
    // so it is checked before the other modals: it is the most recently
    // opened surface and the user is typing into it.
    if app.transcript_search_is_open() {
        app.handle_transcript_search_key(code, modifiers);
        return Ok(true);
    }

    if app.prompt_history_search.is_some() {
        app.handle_prompt_history_search_key(code, modifiers);
        return Ok(true);
    }

    if app.changelog_scroll.is_some() {
        app.handle_changelog_key(code)?;
        return Ok(true);
    }

    if app.help_scroll.is_some() {
        app.handle_help_key(code, modifiers)?;
        return Ok(true);
    }

    if app.model_status_scroll.is_some() {
        app.handle_model_status_key(code)?;
        return Ok(true);
    }

    if app.config_overlay.is_some() {
        // Ctrl chords stay global while the overlay is up. The overlay claims
        // only a handful of keys and swallows everything else, so without this
        // Ctrl+C could not interrupt or quit and Ctrl+R could not open the
        // history search — the user would have to discover Esc first to escape.
        if modifiers.contains(KeyModifiers::CONTROL)
            && handle_global_control_shortcuts(app, code, app.diagram_available())
        {
            return Ok(true);
        }
        app.handle_config_overlay_key(code);
        return Ok(true);
    }

    if app.session_picker_overlay.is_some() {
        app.handle_session_picker_key(code, modifiers)?;
        return Ok(true);
    }

    if app.login_picker_overlay.is_some() {
        app.handle_login_picker_key(code, modifiers)?;
        return Ok(true);
    }

    if app.account_picker_overlay.is_some() {
        if let Some(command) = app.next_account_picker_action(code, modifiers)? {
            app.handle_account_picker_command(command);
        }
        return Ok(true);
    }

    if app.copy_selection_mode {
        if modifiers.contains(KeyModifiers::CONTROL)
            && matches!(code, KeyCode::Char('c') | KeyCode::Char('d'))
        {
            // Ctrl+C over an active selection is universal copy muscle
            // memory. Falling through here used to reach the global handler,
            // which quits when idle, so trying to copy an error message
            // closed alphacode and lost the error (issue #497). Only fall
            // through (interrupt/quit) when nothing is selected.
            if code == KeyCode::Char('c')
                && app
                    .current_copy_selection_text()
                    .is_some_and(|text| !text.is_empty())
            {
                app.copy_current_selection_to_clipboard();
                return Ok(true);
            }
            return Ok(false);
        }

        let _ = app.handle_copy_selection_key(code, modifiers)
            || handle_navigation_shortcuts(app, code, modifiers);
        return Ok(true);
    }

    if let Some(ref picker) = app.inline_interactive_state
        && !picker.preview
    {
        app.handle_inline_interactive_key(code, modifiers)?;
        return Ok(true);
    }

    if app.handle_inline_interactive_preview_key(&code, modifiers)? {
        return Ok(true);
    }

    Ok(false)
}

pub(in crate::alphacode_tui::tui::app) fn handle_global_control_shortcuts(
    app: &mut App,
    code: KeyCode,
    diagram_available: bool,
) -> bool {
    if app.handle_diagram_ctrl_key(code, diagram_available) {
        return true;
    }

    match code {
        KeyCode::Char('c') | KeyCode::Char('d') => {
            if app.is_processing {
                app.cancel_requested = true;
                app.interleave_message = None;
                app.interleave_images.clear();
                app.pending_soft_interrupts.clear();
                app.pending_soft_interrupt_requests.clear();
                if app.cancel_overnight_for_interrupt() {
                    app.set_status_notice("Interrupting... Overnight cancelled");
                } else {
                    app.set_status_notice("Interrupting...");
                }
            } else {
                app.handle_quit_request();
            }
            true
        }
        KeyCode::Char('r') => {
            app.open_prompt_history_search();
            true
        }
        KeyCode::Char('a') if app.input.is_empty() => {
            app.copy_chat_viewport_context_to_clipboard();
            true
        }
        // Ctrl+L: terminal-style view clear (context kept). Only reachable
        // when no side pane claimed 'l' for focus (handle_diagram_ctrl_key
        // runs first and wins while a diagram or diff pane is available).
        KeyCode::Char('l') => {
            app.clear_view_keep_context();
            true
        }
        _ => handle_control_key(app, code),
    }
}

pub(in crate::alphacode_tui::tui::app) fn handle_enter(app: &mut App) -> bool {
    promote_dropped_images(app);

    if app.activate_picker_from_preview() {
        return true;
    }
    if !app.input.is_empty() {
        if route_prompt_to_new_session_local(app) {
            return true;
        }
        match send_action(app, false) {
            SendAction::Submit => app.submit_input(),
            SendAction::Interleave => {
                let prepared = take_prepared_input(app);
                stage_local_interleave(app, prepared.expanded, prepared.images);
            }
        }
    }
    true
}

/// End of the word to the right of `pos`, for word-wise selection.
///
/// Unlike `find_word_boundary_forward` (which skips the current word *and* the
/// whitespace after it, because it is used to jump between words), this stops
/// at the end of the current word. That is what `Ctrl+Shift+Right` selects in
/// every mainstream editor.
pub(super) fn word_end_forward(input: &str, pos: usize) -> usize {
    let len = input.len();
    let mut p = pos.min(len);
    while p < len {
        let ch = input[p..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            break;
        }
        p = crate::alphacode_tui::tui::core::next_grapheme_boundary(input, p);
    }
    p
}

/// Keyboard text selection in the composer.
///
/// Every text field on the planet supports `Shift+Arrow`; the composer only
/// had mouse drags, which made "fix the typo in the middle of my prompt" a
/// two-handed operation. This handler owns the `Shift` gestures:
///
/// - `Shift+Left` / `Shift+Right` — extend by one grapheme cluster
/// - `Ctrl/Cmd/Alt+Shift+Left` / `...+Right` — extend by one word
/// - `Shift+Home` / `Shift+End` — extend to the start / end of the draft
pub(in crate::alphacode_tui::tui::app) fn handle_input_selection_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if !modifiers.contains(KeyModifiers::SHIFT) {
        return false;
    }
    // Word-wise extension. Ctrl and Cmd are the readline/terminal norms;
    // Alt is accepted too because several terminals forward Option as Alt
    // and macOS-style keyboards send Cmd where others send Ctrl.
    let wordwise =
        modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER | KeyModifiers::ALT);

    match code {
        KeyCode::Left => {
            let next = if wordwise {
                app.find_word_boundary_back()
            } else {
                crate::alphacode_tui::tui::core::prev_grapheme_boundary(&app.input, app.cursor_pos)
            };
            app.extend_input_selection(next);
            true
        }
        KeyCode::Right => {
            let next = if wordwise {
                word_end_forward(&app.input, app.cursor_pos)
            } else {
                crate::alphacode_tui::tui::core::next_grapheme_boundary(&app.input, app.cursor_pos)
            };
            app.extend_input_selection(next);
            true
        }
        KeyCode::Home => {
            app.extend_input_selection(0);
            true
        }
        KeyCode::End => {
            app.extend_input_selection(app.input.len());
            true
        }
        _ => false,
    }
}

pub(in crate::alphacode_tui::tui::app) fn handle_basic_key(app: &mut App, code: KeyCode) -> bool {
    match code {
        KeyCode::F(8)
            if app.last_stream_error.is_some() && !app.is_processing && !app.is_remote =>
        {
            app.last_stream_error = None;
            app.pending_turn = true;
            app.is_processing = true;
            app.processing_started = Some(Instant::now());
            app.status = ProcessingStatus::Sending;
            app.set_status_notice("Resuming saved session");
            true
        }
        KeyCode::Char(c) => handle_text_input(app, &c.to_string()),
        KeyCode::Backspace => {
            // A live selection is deleted as a unit, exactly like every other
            // text field: Backspace removes the selected range, and a second
            // Backspace removes the character before the caret.
            if app.delete_input_selection() {
                return true;
            }
            if app.cursor_pos > 0 {
                // Clamp to a char boundary first: a cursor left mid-grapheme by
                // any desync would otherwise make `drain` panic. The editor
                // has to stay correct on its own terms — a panic here would
                // abort the turn, not just the keypress.
                let pos = app.cursor_pos.min(app.input.len());
                let pos = if app.input.is_char_boundary(pos) {
                    pos
                } else {
                    crate::alphacode_tui::tui::core::prev_grapheme_boundary(&app.input, pos)
                };
                let prev = crate::alphacode_tui::tui::core::prev_grapheme_boundary(&app.input, pos);
                app.remember_input_undo_state();
                app.replace_input_range(prev..pos, "");
                app.cursor_pos = prev;
                app.reset_tab_completion();
                app.sync_model_picker_preview_from_input();
            }
            true
        }
        KeyCode::Delete => {
            if app.delete_input_selection() {
                return true;
            }
            if app.cursor_pos < app.input.len() {
                // Clamp to a char boundary so a desynced cursor can never panic
                // `drain`.
                let pos = if app.input.is_char_boundary(app.cursor_pos) {
                    app.cursor_pos
                } else {
                    crate::alphacode_tui::tui::core::next_grapheme_boundary(
                        &app.input,
                        app.cursor_pos,
                    )
                };
                let next = crate::alphacode_tui::tui::core::next_grapheme_boundary(&app.input, pos);
                if next > pos {
                    app.remember_input_undo_state();
                    app.replace_input_range(pos..next, "");
                    app.reset_tab_completion();
                    app.sync_model_picker_preview_from_input();
                }
            }
            true
        }
        KeyCode::Left => {
            // A caret move without Shift collapses any selection.
            app.clear_input_selection();
            if app.cursor_pos > 0 {
                app.cursor_pos = crate::alphacode_tui::tui::core::prev_grapheme_boundary(
                    &app.input,
                    app.cursor_pos,
                );
            } else {
                // Opt-in: Left on an empty input opens the active sessions
                // manager (no-op unless display.active_sessions_manager).
                app.maybe_open_active_sessions_on_left();
            }
            true
        }
        KeyCode::Right => {
            app.clear_input_selection();
            if app.cursor_pos == app.input.len() && app.accept_input_history_completion() {
                return true;
            }
            if app.cursor_pos < app.input.len() {
                app.cursor_pos = crate::alphacode_tui::tui::core::next_grapheme_boundary(
                    &app.input,
                    app.cursor_pos,
                );
            }
            true
        }
        KeyCode::Home => {
            app.clear_input_selection();
            app.cursor_pos = 0;
            true
        }
        KeyCode::End => {
            app.clear_input_selection();
            app.cursor_pos = app.input.len();
            true
        }
        KeyCode::Tab => {
            if !app.accept_input_history_completion() {
                app.autocomplete();
            }
            true
        }
        KeyCode::Up | KeyCode::PageUp => {
            let inc = if code == KeyCode::PageUp { 10 } else { 1 };
            app.scroll_up(inc);
            true
        }
        KeyCode::Down | KeyCode::PageDown => {
            let dec = if code == KeyCode::PageDown { 10 } else { 1 };
            app.scroll_down(dec);
            true
        }
        KeyCode::Esc => {
            // Toast dismissal takes priority: if toasts are visible, Esc
            // clears them before any other Esc behavior.
            if crate::alphacode_tui::tui::ui_error_toast::count() > 0 {
                crate::alphacode_tui::tui::ui_error_toast::clear();
                return true;
            }
            if app
                .inline_interactive_state
                .as_ref()
                .map(|p| p.preview)
                .unwrap_or(false)
            {
                // Esc dismisses one layer at a time (the same rule the
                // command palette follows): closing the picker preview must
                // not also wipe the draft underneath it. A second Esc, with
                // no layer left open, is the one that clears the input.
                app.inline_interactive_state = None;
                app.inline_view_state = None;
            } else if app.inline_view_state.is_some() {
                app.inline_view_state = None;
            } else if app.is_processing {
                let disabled_auto_poke = app.auto_poke_incomplete_todos
                    || app
                        .queued_messages
                        .iter()
                        .any(|message| super::super::commands::is_poke_message(message));
                app.cancel_requested = true;
                app.interleave_message = None;
                app.interleave_images.clear();
                app.pending_soft_interrupts.clear();
                app.pending_soft_interrupt_requests.clear();
                let cancelled_overnight = app.cancel_overnight_for_interrupt();
                if disabled_auto_poke {
                    super::super::commands::disable_auto_poke(app);
                    if cancelled_overnight {
                        app.set_status_notice("Interrupting... Auto-poke OFF, overnight cancelled");
                    } else {
                        app.set_status_notice("Interrupting... Auto-poke OFF");
                    }
                } else if cancelled_overnight {
                    app.set_status_notice("Interrupting... Overnight cancelled");
                } else {
                    app.set_status_notice("Interrupting...");
                }
            } else {
                app.follow_chat_bottom();
                clear_input_for_escape(app);
            }
            true
        }
        _ => false,
    }
}
