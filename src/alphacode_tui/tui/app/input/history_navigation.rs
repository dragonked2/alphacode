//! History navigation.
use super::*;

pub(super) fn visible_prompt_history(app: &mut App) -> Vec<String> {
    app.merged_prompt_history()
}

pub(super) fn byte_offset_for_line_column(
    input: &str,
    line_start: usize,
    line_end: usize,
    column: usize,
) -> usize {
    let mut offset = line_end;
    for (idx, (byte_offset, _)) in input[line_start..line_end].char_indices().enumerate() {
        if idx == column {
            offset = line_start + byte_offset;
            break;
        }
    }
    offset
}

pub(in crate::alphacode_tui::tui::app) fn handle_multiline_input_navigation(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if !modifiers.is_empty()
        || !matches!(code, KeyCode::Up | KeyCode::Down)
        || !app.input.contains('\n')
    {
        return false;
    }

    let input = app.input.as_str();
    // `cursor_pos` is a byte offset. It should always sit on a character
    // boundary, but `is_char_boundary` reports false for *every* position
    // inside a multi-byte character, so a stale offset (a sanitized or
    // restored draft that shrank under the cursor, a debug-script injection)
    // would panic on the slices below. Snap up to the next boundary instead;
    // a well-formed cursor is returned unchanged.
    let cursor = crate::alphacode_tui::tui::core::ceil_char_boundary(input, app.cursor_pos);
    let line_start = input[..cursor].rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let line_end = input[cursor..]
        .find('\n')
        .map(|idx| cursor + idx)
        .unwrap_or(input.len());
    let column = input[line_start..cursor].chars().count();

    let target = match code {
        KeyCode::Up => {
            if line_start == 0 {
                return false;
            }
            let previous_line_end = line_start - 1;
            let previous_line_start = input[..previous_line_end]
                .rfind('\n')
                .map(|idx| idx + 1)
                .unwrap_or(0);
            byte_offset_for_line_column(input, previous_line_start, previous_line_end, column)
        }
        KeyCode::Down => {
            if line_end >= input.len() {
                return false;
            }
            let next_line_start = line_end + 1;
            let next_line_end = input[next_line_start..]
                .find('\n')
                .map(|idx| next_line_start + idx)
                .unwrap_or(input.len());
            byte_offset_for_line_column(input, next_line_start, next_line_end, column)
        }
        _ => return false,
    };

    app.cursor_pos = target;
    true
}

/// True when `modifiers` is exactly one of Ctrl, Alt(Option) or Cmd(Super),
/// the set of single modifiers we treat as "recall queued prompts / browse
/// history" when combined with Up/Down. Shift or any combination is excluded so
/// it doesn't shadow selection-extension or other chords.
pub(in crate::alphacode_tui::tui::app) fn is_prompt_recall_modifier(
    modifiers: KeyModifiers,
) -> bool {
    matches!(
        modifiers,
        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER
    )
}

pub(in crate::alphacode_tui::tui::app) fn handle_prompt_history_navigation(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    let explicit_history = modifiers == KeyModifiers::CONTROL;
    if !(modifiers.is_empty() || explicit_history) || !matches!(code, KeyCode::Up | KeyCode::Down) {
        return false;
    }

    // An unmodified arrow on an empty composer means "move the view", not
    // "recall a prompt". The composer is empty for essentially the whole time
    // the agent is working, so without this the transcript could not be
    // scrolled with the arrow keys at all during a turn: history recall
    // consumed the keystroke and returned before the scroll handler ran.
    //
    // Deliberately narrow: it only applies to an empty composer. With a draft
    // in progress the arrow keys keep walking history, and every explicit
    // recall chord (Ctrl / Alt / Cmd + Up/Down, handled by the caller above)
    // keeps working unchanged.
    if modifiers.is_empty() && app.input.is_empty() && app.chat_can_scroll(code == KeyCode::Up) {
        return false;
    }

    let history = visible_prompt_history(app);
    if history.is_empty() {
        return false;
    }

    let target = if app.input.is_empty() {
        match code {
            KeyCode::Up => Some(history.len() - 1),
            KeyCode::Down => None,
            _ => None,
        }
    } else {
        let Some(current_index) = history.iter().rposition(|prompt| prompt == &app.input) else {
            if explicit_history && matches!(code, KeyCode::Up) {
                return history
                    .last()
                    .map(|prompt| {
                        app.remember_input_undo_state();
                        app.input = prompt.clone();
                        app.pasted_contents.clear();
                        app.clear_input_selection();
                        app.cursor_pos = app.input.len();
                        app.reset_tab_completion();
                        app.sync_model_picker_preview_from_input();
                    })
                    .is_some();
            }
            return false;
        };
        match code {
            KeyCode::Up => Some(current_index.saturating_sub(1)),
            KeyCode::Down if current_index + 1 < history.len() => Some(current_index + 1),
            KeyCode::Down => {
                app.input.clear();
                app.pasted_contents.clear();
                app.cursor_pos = 0;
                app.reset_tab_completion();
                app.sync_model_picker_preview_from_input();
                return true;
            }
            _ => None,
        }
    };

    let Some(target) = target else {
        return false;
    };
    let Some(prompt) = history.get(target) else {
        return false;
    };
    app.remember_input_undo_state();
    app.input = prompt.clone();
    app.pasted_contents.clear();
    app.clear_input_selection();
    app.cursor_pos = app.input.len();
    app.reset_tab_completion();
    app.sync_model_picker_preview_from_input();
    true
}

pub(super) fn associated_text_for_key_event(_event: &KeyEvent) -> Option<String> {
    // Future hook: prefer terminal-provided associated text when crossterm exposes it.
    // Today crossterm does not surface this on KeyEvent even though the kitty protocol
    // defines a REPORT_ASSOCIATED_TEXT flag.
    None
}

pub(in crate::alphacode_tui::tui::app) fn text_input_for_key_event(
    event: &KeyEvent,
) -> Option<String> {
    associated_text_for_key_event(event)
        .filter(|text| !text.is_empty())
        .or_else(|| text_input_for_key(event.code, event.modifiers))
}

pub(in crate::alphacode_tui::tui::app) fn text_input_for_key(
    code: KeyCode,
    modifiers: KeyModifiers,
) -> Option<String> {
    let KeyCode::Char(c) = code else {
        return None;
    };

    if !modifiers_allow_printable_text(c, modifiers) {
        return None;
    }

    Some(shifted_printable_fallback(c, modifiers).to_string())
}

pub(super) fn modifiers_allow_printable_text(c: char, modifiers: KeyModifiers) -> bool {
    if modifiers.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META) {
        return false;
    }

    let has_control = modifiers.contains(KeyModifiers::CONTROL);
    let has_alt = modifiers.contains(KeyModifiers::ALT);
    match (has_control, has_alt) {
        (false, false) => true,
        // Some terminals report AltGr/layout-generated symbols as Ctrl+Alt plus the final
        // printable character. Preserve that character when it cannot be confused with normal
        // Ctrl/Alt letter shortcuts. If the terminal only reports the physical base key, we still
        // refuse to synthesize a layout-specific character we cannot know.
        (_, true) => is_layout_modified_text_char(c),
        (true, false) => false,
    }
}

pub(super) fn is_layout_modified_text_char(c: char) -> bool {
    !c.is_control() && c != ' ' && !c.is_ascii_alphanumeric()
}

pub(super) fn shifted_printable_fallback(c: char, modifiers: KeyModifiers) -> char {
    if modifiers.contains(KeyModifiers::SHIFT) && c.is_ascii_lowercase() {
        return c.to_ascii_uppercase();
    }

    c
}

pub(in crate::alphacode_tui::tui::app) fn clear_input_for_escape(app: &mut App) {
    let had_input = !app.input.is_empty();
    if had_input {
        app.remember_input_undo_state();
    }
    app.input.clear();
    app.clear_suggestion_dismissal();
    app.pasted_contents.clear();
    app.cursor_pos = 0;
    app.clear_input_selection();
    app.reset_tab_completion();
    app.sync_model_picker_preview_from_input();
    if had_input {
        app.set_status_notice("Input cleared - Ctrl+Z to restore");
    }
}
