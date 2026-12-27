//! Vim modal editing in the TUI composer, driven by
//! `display.vim_mode` config and the platform state machine
//! (`alphacode_platform::themes_accessibility::VimState`).
//!
//! Insert mode is the ordinary composer: only Esc is intercepted
//! (enter normal mode). Normal/visual modes consume plain character
//! keys as motions/operators (`h l w b 0 $ x dw dd yy p u i a o v`,
//! count prefixes, Enter submits); chords, arrows, and function keys
//! keep their existing bindings in every mode. Visual mode reuses the
//! composer's selection anchor, so `d`/`y` act on the selection.
//!
//! Font scale note: `display.font_scale` is shared config, but a
//! terminal owns its font — the TUI cannot resize it. The GUI applies
//! the scale as CSS text size; here it is surfaced honestly in the
//! mode notice instead of pretending to change glyph size.

use super::*;

use crate::alphacode_platform::themes_accessibility::{
    VimAction, VimMode, VimState, clamp_font_scale,
};

/// Whether vim modal editing is enabled in config right now. Read per
/// key so toggling the config (or the GUI settings switch, which writes
/// the same key) takes effect without a restart.
fn vim_enabled() -> bool {
    crate::config::config().display.vim_mode
}

fn font_scale_notice() -> String {
    let scale = clamp_font_scale(crate::config::config().display.font_scale);
    if (scale - 1.0).abs() < f64::EPSILON {
        String::new()
    } else {
        format!(" · font_scale {scale:.2} (terminal font is host-controlled)")
    }
}

/// Entry point from event routing, after modal/overlay handlers.
/// Returns true when the key was consumed by vim handling.
pub(in crate::alphacode_tui::tui::app) fn handle_vim_composer_key(
    app: &mut App,
    code: KeyCode,
    modifiers: KeyModifiers,
) -> bool {
    if !vim_enabled() {
        if app.vim_composer.is_some() {
            app.vim_composer = None;
            app.clear_input_selection();
        }
        return false;
    }
    // Start in insert mode so enabling vim never eats the first prompt.
    let state = app.vim_composer.get_or_insert_with(|| VimState::new(true));
    let mode = state.mode;

    // Chords and non-character keys keep existing bindings, except Esc
    // (mode switch) and Enter in normal/visual (submit).
    let key = match code {
        KeyCode::Esc => '\u{1b}',
        KeyCode::Enter if mode != VimMode::Insert => '\n',
        KeyCode::Char(c)
            if mode != VimMode::Insert
                && !modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
        {
            c
        }
        _ => return false,
    };

    // Visual `d`/`y` act on the selection immediately (the platform
    // machine's operator-pending form is for normal mode).
    if mode == VimMode::Visual && matches!(key, 'd' | 'y') {
        apply_visual_operator(app, key);
        if let Some(state) = app.vim_composer.as_mut() {
            state.feed('\u{1b}');
        }
        app.set_status_notice(format!("VIM NORMAL{}", font_scale_notice()));
        return true;
    }

    let Some(state) = app.vim_composer.as_mut() else {
        return false;
    };
    let (action, count) = state.feed(key);
    if mode == VimMode::Insert && action == VimAction::None {
        return false; // unreachable: insert only intercepts Esc
    }
    apply_vim_action(app, action, count);
    if matches!(
        action,
        VimAction::EnterNormal | VimAction::EnterInsert | VimAction::EnterVisual
    ) {
        let label = app
            .vim_composer
            .as_ref()
            .map(|state| state.mode_label())
            .unwrap_or("NORMAL");
        app.set_status_notice(format!("VIM {label}{}", font_scale_notice()));
    }
    true
}

fn apply_visual_operator(app: &mut App, key: char) {
    let Some(anchor) = app.input_selection_anchor else {
        return;
    };
    let (start, end) = ordered_range(anchor, app.cursor_pos, app.input.len());
    if start >= end {
        app.clear_input_selection();
        return;
    }
    app.vim_yank = app.input[start..end].to_string();
    if key == 'd' {
        app.remember_input_undo_state();
        app.replace_input_range(start..end, "");
        app.cursor_pos = start;
    }
    app.clear_input_selection();
    app.reset_tab_completion();
    app.sync_model_picker_preview_from_input();
}

fn ordered_range(a: usize, b: usize, len: usize) -> (usize, usize) {
    let (a, b) = (a.min(len), b.min(len));
    if a <= b { (a, b) } else { (b, a) }
}

fn apply_vim_action(app: &mut App, action: VimAction, count: usize) {
    let count = count.max(1);
    match action {
        VimAction::None => {}
        VimAction::EnterInsert => app.clear_input_selection(),
        VimAction::EnterNormal => app.clear_input_selection(),
        VimAction::EnterVisual => {
            app.input_selection_anchor = Some(app.cursor_pos.min(app.input.len()));
        }
        VimAction::AppendAfterCursor => {
            app.clear_input_selection();
            app.cursor_pos = next_boundary(&app.input, app.cursor_pos);
        }
        VimAction::OpenLineBelow => {
            app.clear_input_selection();
            app.remember_input_undo_state();
            let end = line_end(&app.input, app.cursor_pos);
            app.replace_input_range(end..end, "\n");
            app.cursor_pos = end + 1;
            after_edit(app);
        }
        VimAction::MoveLeft => {
            for _ in 0..count {
                app.cursor_pos = prev_boundary(&app.input, app.cursor_pos);
            }
        }
        VimAction::MoveRight => {
            for _ in 0..count {
                app.cursor_pos = next_boundary(&app.input, app.cursor_pos);
            }
        }
        VimAction::MoveWordForward => {
            for _ in 0..count {
                app.cursor_pos = word_forward(&app.input, app.cursor_pos);
            }
        }
        VimAction::MoveWordBack => {
            for _ in 0..count {
                app.cursor_pos = word_back(&app.input, app.cursor_pos);
            }
        }
        VimAction::MoveLineStart => app.cursor_pos = line_start(&app.input, app.cursor_pos),
        VimAction::MoveLineEnd => app.cursor_pos = line_end(&app.input, app.cursor_pos),
        VimAction::DeleteChar => {
            let start = app.cursor_pos.min(app.input.len());
            let mut end = start;
            for _ in 0..count {
                end = next_boundary(&app.input, end);
            }
            if end > start {
                app.remember_input_undo_state();
                app.vim_yank = app.input[start..end].to_string();
                app.replace_input_range(start..end, "");
                app.cursor_pos = start;
                after_edit(app);
            }
        }
        VimAction::DeleteWord => {
            let start = app.cursor_pos.min(app.input.len());
            let mut end = start;
            for _ in 0..count {
                end = word_forward(&app.input, end);
            }
            if end > start {
                app.remember_input_undo_state();
                app.vim_yank = app.input[start..end].to_string();
                app.replace_input_range(start..end, "");
                app.cursor_pos = start;
                after_edit(app);
            }
        }
        VimAction::DeleteLine => {
            for _ in 0..count {
                let (start, end) = line_range(&app.input, app.cursor_pos);
                if start >= end && app.input.is_empty() {
                    break;
                }
                app.remember_input_undo_state();
                app.vim_yank = app.input[start..end].to_string();
                app.replace_input_range(start..end, "");
                app.cursor_pos = start.min(app.input.len());
                after_edit(app);
            }
        }
        VimAction::YankLine => {
            let (start, end) = line_range(&app.input, app.cursor_pos);
            app.vim_yank = app.input[start..end].to_string();
        }
        VimAction::Paste => {
            if !app.vim_yank.is_empty() {
                app.remember_input_undo_state();
                let text = app.vim_yank.repeat(count);
                let at = next_boundary(&app.input, app.cursor_pos).min(app.input.len());
                let at = if app.input.is_empty() { 0 } else { at };
                app.replace_input_range(at..at, &text);
                app.cursor_pos = at + text.len();
                after_edit(app);
            }
        }
        VimAction::Undo => {
            for _ in 0..count {
                app.undo_input_change();
            }
        }
        VimAction::Submit => {
            handle_enter(app);
        }
    }
    app.cursor_pos = app.cursor_pos.min(app.input.len());
    while app.cursor_pos > 0 && !app.input.is_char_boundary(app.cursor_pos) {
        app.cursor_pos -= 1;
    }
}

fn after_edit(app: &mut App) {
    app.clear_input_selection();
    app.reset_tab_completion();
    app.sync_model_picker_preview_from_input();
}

fn prev_boundary(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    text[..pos]
        .char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(0)
}

fn next_boundary(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    text[pos..]
        .chars()
        .next()
        .map(|ch| pos + ch.len_utf8())
        .unwrap_or(pos)
}

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos.min(text.len())]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0)
}

fn line_end(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    text[pos..]
        .find('\n')
        .map(|index| pos + index)
        .unwrap_or(text.len())
}

/// Whole line including its trailing newline (or the preceding one on
/// the last line), so `dd` leaves no blank line behind.
fn line_range(text: &str, pos: usize) -> (usize, usize) {
    let start = line_start(text, pos);
    let end = line_end(text, pos);
    if end < text.len() {
        (start, end + 1)
    } else if start > 0 {
        (start - 1, end)
    } else {
        (start, end)
    }
}

fn word_forward(text: &str, pos: usize) -> usize {
    let start = pos.min(text.len());
    let mut index = start;
    // Skip the current word, then whitespace: land on the next word.
    // `chars` is not used after this loop, so a `for` loop is exact.
    for (offset, ch) in text[start..].char_indices() {
        index = start + offset + ch.len_utf8();
        if ch.is_whitespace() {
            break;
        }
    }
    for (offset, ch) in text[index..].char_indices() {
        if !ch.is_whitespace() {
            return index + offset;
        }
    }
    text.len()
}

fn word_back(text: &str, pos: usize) -> usize {
    let mut index = pos.min(text.len());
    while index > 0 {
        let prev = prev_boundary(text, index);
        if !text[prev..index].chars().all(char::is_whitespace) {
            break;
        }
        index = prev;
    }
    while index > 0 {
        let prev = prev_boundary(text, index);
        if text[prev..index].chars().all(char::is_whitespace) {
            break;
        }
        index = prev;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_and_line_motions_are_char_boundary_safe() {
        let text = "héllo wörld\nsecond line";
        assert_eq!(word_forward(text, 0), "héllo ".len());
        assert_eq!(word_back(text, text.len()), "héllo wörld\nsecond ".len());
        assert_eq!(line_start(text, text.len()), "héllo wörld\n".len());
        assert_eq!(line_end(text, 0), "héllo wörld".len());
        assert_eq!(next_boundary(text, 1), 1 + 'é'.len_utf8());
        assert_eq!(prev_boundary(text, 1 + 'é'.len_utf8()), 1);
    }

    #[test]
    fn line_range_swallows_one_newline() {
        assert_eq!(line_range("a\nb\nc", 2), (2, 4));
        assert_eq!(line_range("a\nb", 2), (1, 3));
        assert_eq!(line_range("only", 2), (0, 4));
        assert_eq!(line_range("", 0), (0, 0));
    }
}
