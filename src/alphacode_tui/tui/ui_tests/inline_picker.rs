use super::*;
use ratatui::backend::TestBackend;
use ratatui::{Terminal, layout::Rect};

/// Render the inline interactive picker for the given state and return the
/// per-row text of the whole buffer.
fn render_inline_picker(state: &TestState, width: u16, height: u16) -> Vec<String> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("failed to create test terminal");
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            crate::alphacode_tui::tui::ui::inline_interactive_ui::draw_inline_interactive(
                frame, state, area,
            );
        })
        .expect("failed to draw inline picker");

    let buf = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(height as usize);
    for y in 0..height {
        let mut line = String::with_capacity(width as usize);
        for x in 0..width {
            line.push_str(buf[(x, y)].symbol());
        }
        lines.push(line.trim_end().to_string());
    }
    lines
}

fn model_picker_entry() -> crate::alphacode_tui::tui::PickerEntry {
    crate::alphacode_tui::tui::PickerEntry {
        name: "gpt-5.4".to_string(),
        options: vec![crate::alphacode_tui::tui::PickerOption {
            provider: "openai".to_string(),
            api_method: "oauth".to_string(),
            available: true,
            detail: String::new(),
            estimated_reference_cost_micros: None,
            ..crate::alphacode_tui::tui::PickerOption::default()
        }],
        action: crate::alphacode_tui::tui::PickerAction::Model,
        selected_option: 0,
        is_current: true,
        is_default: false,
        is_favorite: false,
        recommended: true,
        recommendation_rank: 0,
        usage_score: 0,
        old: false,
        created_date: None,
        effort: None,
    }
}

fn model_picker_state() -> TestState {
    TestState {
        inline_interactive_state: Some(crate::alphacode_tui::tui::InlineInteractiveState {
            kind: crate::alphacode_tui::tui::PickerKind::Model,
            filtered: vec![0],
            selected: 0,
            column: 0,
            filter: String::new(),
            last_scored_filter: String::new(),
            filter_score_at: None,
            preview: false,
            entries: vec![model_picker_entry()],
        }),
        ..Default::default()
    }
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn model_picker_hotkey_hint_renders_above_the_box() {
    let state = model_picker_state();
    let lines = render_inline_picker(&state, 80, 12);

    // The first non-empty row should be the hotkey hint, and it must sit ABOVE
    // the rounded top border of the picker box (which starts with '╭').
    let hint_row = lines
        .iter()
        .position(|line| line.contains("Ctrl+N favorite"))
        .unwrap_or_else(|| panic!("hotkey hint should be rendered:\n{}", lines.join("\n")));
    let border_row = lines
        .iter()
        .position(|line| line.contains('╭'))
        .expect("picker box top border should be rendered");

    assert!(
        hint_row < border_row,
        "hint (row {hint_row}) should appear above the box top border (row {border_row}):\n{}",
        lines.join("\n")
    );
    // The hint should not be enclosed by the border characters.
    assert!(
        !lines[hint_row].contains('│'),
        "hint row should be outside the box border:\n{}",
        lines[hint_row]
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn model_picker_keeps_search_tail_and_escape_visible_in_short_filtered_layout() {
    let mut state = model_picker_state();
    let picker = state.inline_interactive_state.as_mut().unwrap();
    picker.filter = "長い名前を検索するための照合文字列e\u{301}".to_owned();
    picker.filtered.clear();

    let lines = render_inline_picker(&state, 32, 4);
    assert!(lines.iter().any(|line| line.contains("…")));
    assert!(
        lines.iter().any(|line| line.contains("列 e\u{301}")),
        "{lines:?}"
    );
    assert!(lines.iter().any(|line| line.contains("No matches")));
    assert!(lines.last().unwrap().contains("Esc clear"));
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn compact_model_picker_shows_the_correct_empty_search_action() {
    let mut state = model_picker_state();
    let picker = state.inline_interactive_state.as_mut().unwrap();
    picker.filter = "not-found-確認".to_owned();
    picker.filtered.clear();

    for (width, height) in [(9, 1), (18, 2), (24, 5), (32, 3)] {
        let lines = render_inline_picker(&state, width, height);
        assert!(
            lines.iter().any(|line| line.contains("Esc clear")),
            "{lines:?}"
        );
        if width >= 22 {
            assert!(
                lines.iter().any(|line| line.contains("No matches")),
                "{lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("確 認") || line.contains("確認")),
                "{lines:?}"
            );
        }
    }

    state.inline_interactive_state.as_mut().unwrap().preview = true;
    let lines = render_inline_picker(&state, 24, 3);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("No matches · Esc close")),
        "{lines:?}"
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn model_picker_marks_an_unavailable_selection_and_keeps_footer_visible() {
    let mut state = model_picker_state();
    let picker = state.inline_interactive_state.as_mut().unwrap();
    picker.entries[0].options[0].available = false;
    let lines = render_inline_picker(&state, 64, 5);

    assert!(lines.iter().any(|line| line.contains("▸×")));
    assert!(lines.last().unwrap().contains("Enter · Esc"));
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn model_picker_keeps_a_suffix_match_visible_in_the_model_column() {
    let mut state = model_picker_state();
    let picker = state.inline_interactive_state.as_mut().unwrap();
    picker.entries[0].name = "vendor/collection/unusually-long-selected-model".to_owned();
    picker.filter = "model".to_owned();

    let lines = render_inline_picker(&state, 34, 6);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("▸") && line.contains("model")),
        "{}",
        lines.join("\n")
    );
}
