//! Buffer-level regression tests for the chat-column vertical layout.
//!
//! Two failures motivated this file, and both are invisible to a test that
//! only inspects `Line`s instead of real terminal cells:
//!
//! 1. The composer was not pinned to the bottom of the screen. Every vertical
//!    chunk was a `Constraint::Length`, and ratatui's default `Flex::Start`
//!    parks whatever the constraints do not claim in the *final* spacer — so
//!    the slack landed below the composer. On a 100x40 terminal with a short
//!    conversation the composer rendered at row 26 with 13 blank rows under
//!    it, and it slid one row further down for every transcript line that
//!    arrived.
//! 2. A full-width gradient rule was painted at `chunks[3].y - 1`, which is the
//!    transcript's own last row whenever the transcript fills its chunk. That
//!    erased the newest transcript line: the prompt the user had just sent
//!    (nothing is appended after it until the first token arrives), the live
//!    streaming line, and the legacy `↓N` overflow indicator, which lives on
//!    that same row.

use super::*;
use crate::alphacode_tui::tui::ui::clear_flicker_frame_history_for_tests;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const SENT_PROMPT: &str = "SENTNOW please fix the parser";

fn layout_rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buf = terminal.backend().buffer();
    let width = buf.area.width;
    let height = buf.area.height;
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect()
}

fn draw_frame(state: &TestState, width: u16, height: u16) -> (Vec<String>, LayoutSnapshot) {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, state))
        .expect("layout frame");
    let rows = layout_rows(&terminal);
    let layout = crate::alphacode_tui::tui::ui::last_layout_snapshot().expect("layout snapshot");
    (rows, layout)
}

fn working_state(messages: Vec<DisplayMessage>, streaming: Option<&str>) -> TestState {
    TestState {
        status: ProcessingStatus::Sending,
        streaming_text: streaming.unwrap_or_default().to_string(),
        suppress_info_widgets: true,
        display_messages: messages,
        messages_version: 1,
        provider_name: Some("openai".to_string()),
        provider_model: Some("gpt-5.6-sol".to_string()),
        ..Default::default()
    }
}

#[test]
fn composer_is_pinned_to_the_bottom_of_the_chat_column() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();
    // A short conversation on a tall terminal is exactly the case the packed
    // layout used to get wrong: plenty of slack, all of it handed to the final
    // spacer.
    let state = working_state(
        vec![DisplayMessage::user("first question")],
        Some("partial answer"),
    );

    for (width, height) in [(100_u16, 40_u16), (80, 24), (120, 60), (60, 20)] {
        clear_flicker_frame_history_for_tests();
        let (rows, layout) = draw_frame(&state, width, height);
        let input = layout.input_area.expect("input area");
        assert_eq!(
            input.bottom(),
            height,
            "the composer must end flush with the bottom of the frame \
             ({width}x{height}), got {input:?}\n{}",
            rows.join("\n")
        );
        let status = crate::alphacode_tui::tui::ui::last_status_area().expect("status area");
        assert!(
            status.bottom() <= input.y,
            "the status row must sit above the composer ({width}x{height})"
        );
        assert!(
            input.y > layout.messages_area.y,
            "the composer must sit below the transcript ({width}x{height})"
        );
    }
}

#[test]
fn pinned_context_follows_either_composer_position() {
    let _lock = viewport_snapshot_test_lock();
    for top in [false, true] {
        for width in [36, 100] {
            clear_flicker_frame_history_for_tests();
            let mut state = working_state(vec![DisplayMessage::user("question")], Some("answer"));
            state.composer_at_top = top;
            state.chat_overscroll_pinned = true;
            state.info_widget_data.observed_context_tokens = Some(250);
            state.info_widget_data.context_limit = Some(1000);
            state.info_widget_data.model = Some("long-model-name".repeat(8));
            let (rows, layout) = draw_frame(&state, width, 24);
            let meter = &rows[layout.input_area.expect("composer").bottom() as usize];
            assert!(meter.contains("25%") && meter.contains('▰'), "{meter}");
        }
    }
}

#[test]
fn top_composer_stays_above_the_live_transcript() {
    let _lock = viewport_snapshot_test_lock();
    for (width, height) in [(100, 40), (60, 20), (36, 12)] {
        for answer in ["partial answer", "partial answer\n".repeat(35).as_str()] {
            clear_flicker_frame_history_for_tests();
            let mut state = working_state(vec![DisplayMessage::user("question")], Some(answer));
            state.composer_at_top = true;
            state.input = "draft".to_string();
            let (rows, layout) = draw_frame(&state, width, height);
            let input = layout.input_area.expect("input area");
            assert!(input.y > 0, "the banner stays above the composer");
            assert!(input.height > 0);
            assert!(input.bottom() <= layout.messages_area.y);
            assert!(
                rows[..input.bottom() as usize]
                    .iter()
                    .any(|row| row.contains("draft"))
            );
        }
    }
}

#[test]
fn bottom_chrome_stays_put_while_the_transcript_grows() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();

    // The regression was not just "the composer floated": it moved every frame.
    // Hold the bottom chrome still while the transcript grows underneath it.
    let mut input_top = None;
    for answer in [
        "",
        "one line",
        "a slightly longer answer that wraps across the composer width of this terminal",
    ] {
        clear_flicker_frame_history_for_tests();
        let state = working_state(vec![DisplayMessage::user("first question")], Some(answer));
        let (rows, layout) = draw_frame(&state, 100, 40);
        let y = layout.input_area.expect("input area").y;
        match input_top {
            None => input_top = Some(y),
            Some(previous) => assert_eq!(
                previous,
                y,
                "the composer must not move as the transcript grows:\n{}",
                rows.join("\n")
            ),
        }
    }
    assert!(
        input_top.unwrap() < 40,
        "sanity: the composer is on screen, not past the bottom"
    );
}

#[test]
fn empty_chat_composer_explains_the_enter_action() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();

    let state = TestState {
        suppress_info_widgets: true,
        ..Default::default()
    };
    let (rows, _) = draw_frame(&state, 100, 24);
    assert!(
        rows.iter().any(|row| row.contains("Enter send")),
        "the empty composer should explain its primary action:\n{}",
        rows.join("\n")
    );
}

#[test]
fn processing_empty_composer_keeps_enter_guidance_ahead_of_stop() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();

    let state = TestState {
        status: ProcessingStatus::Sending,
        suppress_info_widgets: true,
        ..Default::default()
    };
    let (rows, _) = draw_frame(&state, 100, 24);
    let footer = rows.last().expect("composer footer");
    let enter = footer
        .find("Enter add guidance")
        .expect("Enter action hint");
    let stop = footer.find("Esc stop").expect("stop action hint");
    assert!(enter < stop, "primary action must precede stop: {footer}");
}

#[test]
fn freshly_sent_prompt_is_visible_while_the_agent_is_still_thinking() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();

    // Nothing has streamed yet, so the prompt the user just sent *is* the last
    // transcript row. The gradient rule used to be painted straight over it.
    let state = working_state(
        vec![
            DisplayMessage::assistant("previous answer"),
            DisplayMessage::user(SENT_PROMPT),
        ],
        None,
    );
    let (rows, layout) = draw_frame(&state, 100, 40);
    let prompt_row = rows
        .iter()
        .position(|row| row.contains(SENT_PROMPT))
        .unwrap_or_else(|| {
            panic!(
                "the prompt just sent must be on screen before the first token arrives\n{}",
                rows.join("\n")
            )
        }) as u16;
    let messages = layout.messages_area;
    assert!(
        messages.y <= prompt_row && prompt_row < messages.bottom(),
        "the prompt must render inside the transcript viewport {messages:?}"
    );
    assert!(
        !rows[prompt_row as usize].contains('─'),
        "the prompt row must not be overwritten by a separator rule\n{}",
        rows.join("\n")
    );
}

#[test]
fn separator_rule_never_overwrites_the_last_transcript_line() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();

    // A long transcript fills its chunk, so there is no slack row for a rule to
    // live in. The newest line must survive regardless.
    let mut messages = Vec::new();
    for index in 0..40 {
        messages.push(DisplayMessage::assistant(format!("assistant line {index}")));
        messages.push(DisplayMessage::user(format!("user line {index}")));
    }
    messages.push(DisplayMessage::user(SENT_PROMPT));
    let state = working_state(messages, Some("streaming tail line"));

    let (rows, layout) = draw_frame(&state, 100, 40);
    let messages_area = layout.messages_area;
    let last_row = &rows[messages_area.bottom() as usize - 1];
    assert!(
        !last_row.contains('─'),
        "the last transcript row must never be replaced by a gradient rule:\n{last_row}"
    );
    assert!(
        rows.iter().any(|row| row.contains("streaming tail line")),
        "the newest streaming line must be visible\n{}",
        rows.join("\n")
    );
}

#[test]
fn short_terminals_keep_composer_and_picker_visible() {
    use crate::alphacode_tui::tui::{
        InlineInteractiveState, PickerAction, PickerEntry, PickerKind, PickerOption,
    };
    let _lock = viewport_snapshot_test_lock();
    let entries: Vec<_> = (0..30)
        .map(|i| PickerEntry {
            name: format!("model-{i}"),
            options: vec![PickerOption::new(
                "provider".into(),
                "api".into(),
                true,
                String::new(),
                None,
            )],
            action: PickerAction::Model,
            selected_option: 0,
            is_current: false,
            is_default: false,
            is_favorite: false,
            recommended: false,
            recommendation_rank: usize::MAX,
            usage_score: 0,
            old: false,
            created_date: None,
            effort: None,
        })
        .collect();
    let state = TestState {
        input: "DRAFT sentinel".into(),
        suppress_info_widgets: true,
        inline_interactive_state: Some(InlineInteractiveState {
            kind: PickerKind::Model,
            filtered: (0..entries.len()).collect(),
            entries,
            selected: 17,
            column: 0,
            filter: String::new(),
            last_scored_filter: String::new(),
            filter_score_at: None,
            preview: false,
        }),
        ..Default::default()
    };
    for (width, height) in [
        (80, 4),
        (80, 5),
        (80, 7),
        (80, 8),
        (80, 9),
        (80, 12),
        (80, 16),
        (80, 24),
        (20, 4),
        (20, 12),
    ] {
        clear_flicker_frame_history_for_tests();
        let (rows, layout) = draw_frame(&state, width, height);
        let input = layout.input_area.expect("composer");
        assert!(input.height >= 3, "height {height}: {input:?}");
        if height == 4 {
            assert_eq!(input.height, 3);
            assert_eq!(layout.messages_area.height, 0);
            assert!(rows.iter().any(|row| row.contains("› model-17")));
        } else {
            assert!(layout.messages_area.height >= 1, "height {height}");
        }
        assert!(
            rows.iter().any(|row| row.contains("DRAFT sentinel")),
            "height {height}: {}",
            rows.join("\n")
        );
        assert!(
            rows.iter().any(|row| row.contains("model-17")),
            "picker missing at height {height}: {}",
            rows.join("\n")
        );
    }
}

#[test]
fn long_draft_leaves_room_for_model_identity_and_transcript() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();
    let mut state = working_state(vec![DisplayMessage::user(SENT_PROMPT)], None);
    state.input = "draft line\n".repeat(20);
    state.cursor_pos = 0;

    let (rows, layout) = draw_frame(&state, 60, 8);
    assert!(
        rows[0].contains("AlphaCode") && rows[0].contains("GPT-5.6"),
        "{}",
        rows.join("\n")
    );
    assert!(layout.messages_area.height >= 2);
    assert!(rows.iter().any(|row| row.contains("draft line")));
}

#[test]
fn narrow_reconnect_frame_keeps_status_and_stop_action_visible() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();
    let mut state = working_state(Vec::new(), None);
    state.status = ProcessingStatus::WaitingForNetwork {
        listener: "checking the network connection".into(),
    };

    let (rows, _) = draw_frame(&state, 12, 6);
    assert!(rows.iter().any(|row| row.contains("Reconnecting")));
    assert!(rows.iter().any(|row| row.contains("Esc stop")));
}

#[test]
fn partial_resume_frame_shows_saved_session_and_expected_wait() {
    let _lock = viewport_snapshot_test_lock();
    clear_flicker_frame_history_for_tests();
    let mut state = working_state(Vec::new(), None);
    state.status = ProcessingStatus::WaitingForNetwork {
        listener:
            "resuming partial response - attempt 1, expected wait 10s; session saved; Esc to stop"
                .into(),
    };
    let (rows, _) = draw_frame(&state, 240, 24);
    let screen = rows.join("\n");
    assert!(screen.contains("resuming partial response"), "{screen}");
    assert!(screen.contains("expected wait 10s"), "{screen}");
    assert!(screen.contains("session saved"), "{screen}");
    assert!(screen.contains("Esc"), "{screen}");
}

#[test]
fn long_draft_keeps_its_cursor_visible_even_with_one_input_row() {
    let _lock = viewport_snapshot_test_lock();
    let mut state = working_state(Vec::new(), None);
    state.input = (0..20)
        .map(|i| format!("draft-line-{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    state.cursor_pos = 0;
    let (rows, layout) = draw_frame(&state, 80, 5);
    assert_eq!(layout.input_area.expect("input").height, 3);
    assert!(
        rows.iter().any(|row| row.contains("draft-line-00")),
        "{}",
        rows.join("\n")
    );
    assert!(
        !rows.iter().any(|row| row.contains("draft-line-19")),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn tiny_terminal_clears_old_hit_targets_and_shows_resize_hint() {
    let _lock = viewport_snapshot_test_lock();
    let state = working_state(Vec::new(), None);
    let _ = draw_frame(&state, 80, 24);
    let (rows, layout) = draw_frame(&state, 11, 4);
    assert!(
        rows.iter().any(|row| row.contains("Resize")),
        "{}",
        rows.join("\n")
    );
    assert!(layout.input_area.is_none());
    assert_eq!(layout.messages_area, Rect::default());

    let (rows, layout) = draw_frame(&state, 20, 3);
    assert!(
        rows.iter().any(|row| row.contains("Minimum 12 × 4")),
        "{}",
        rows.join("\n")
    );
    assert!(layout.input_area.is_none());
    assert_eq!(layout.messages_area, Rect::default());
}

/// The right-edge overflow affordance (`↑N` / `↓N`) is painted *after* the
/// transcript paragraph, so a bug there is invisible to a `Line`-level test:
/// the glyphs simply land on top of whatever content occupies the last cells of
/// the row. Two defects were fixed together:
///
/// 1. the indicator's x/width were computed from `String::len()` (UTF-8
///    *bytes*) instead of terminal cells, so `↑14` (5 bytes, 3 cells) was
///    placed two columns too far left and on a 40-wide terminal even clobbered
///    the guide text mid-word ("Choose a mo↑14");
/// 2. it overwrote content unconditionally instead of reserving the row's
///    right margin.
///
/// This drives the real layout, scrolls into overflow, and asserts both the
/// placement and the reservation.
#[test]
fn overflow_indicator_uses_cell_width_and_never_overwrites_transcript_text() {
    let _lock = viewport_snapshot_test_lock();
    // Content long enough to overflow a short viewport, so `↑N` renders. The
    // lines are deliberately wide so their right edge sits under the indicator.
    let messages: Vec<DisplayMessage> = (0..60)
        .map(|index| {
            DisplayMessage::assistant(format!("line {index} padding padding padding padding"))
        })
        .collect();
    for width in [40_u16, 60, 80, 120] {
        let state = TestState {
            status: ProcessingStatus::Idle,
            suppress_info_widgets: true,
            display_messages: messages.clone(),
            messages_version: 1,
            scroll_offset: 12,
            auto_scroll_paused: true,
            ..Default::default()
        };
        let (rows, layout) = draw_frame(&state, width, 20);
        let messages_area = layout.messages_area;
        let right = usize::from(messages_area.right());
        let transcript: Vec<&String> = rows
            .iter()
            .skip(usize::from(messages_area.y))
            .take(usize::from(messages_area.height))
            .collect();
        let all = transcript
            .iter()
            .map(|row| row.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all.contains('↑'),
            "a scrolled viewport must show the up-overflow affordance at {width}:\n{all}"
        );

        // The indicator belongs to the top transcript row and must be flush
        // right. What matters is the *cell* width of the whole `↑N` span, not
        // the arrow alone: anchoring the grid on cell width is the fix.
        let top = transcript[0];
        let arrow_byte = top
            .find('↑')
            .unwrap_or_else(|| panic!("no ↑ on the top transcript row at {width}:\n{top}"));
        let tail = &top[arrow_byte..];
        let indicator_end = tail
            .char_indices()
            .take_while(|(_, ch)| *ch == '↑' || ch.is_ascii_digit())
            .map(|(idx, ch)| idx + ch.len_utf8())
            .last()
            .unwrap_or(0);
        // Measure the `↑N` span in terminal cells, not bytes: the arrow alone is
        // 3 UTF-8 bytes but one column. Mixing the two is the defect this test
        // exists to guard, so the assertion must not repeat it.
        let indicator_width = unicode_width::UnicodeWidthStr::width(&tail[..indicator_end]);
        let arrow_col = unicode_width::UnicodeWidthStr::width(&top[..arrow_byte]);
        assert_eq!(
            arrow_col + indicator_width,
            right,
            "the ↑N affordance must end flush with the transcript right edge at \
             {width}:\n{top}"
        );

        // Reserve check: no transcript row may have an affordance written into
        // its middle. Every `↑`/`↓` must sit flush right, preceded by a space or
        // a truncation ellipsis.
        for row in &transcript {
            for (byte_idx, glyph) in row.char_indices() {
                if glyph != '↑' && glyph != '↓' {
                    continue;
                }
                let before = &row[..byte_idx];
                let col = unicode_width::UnicodeWidthStr::width(before);
                assert!(
                    col < right && right - col <= 4,
                    "the {glyph} affordance appeared mid-row at {width}:\n{row}"
                );
                let last = before.chars().last();
                assert!(
                    last.is_none_or(|ch| ch == ' ' || ch == '.'),
                    "content must be separated from the indicator by a space or a \
                     truncation ellipsis, got {last:?} at {width}:\n{row}"
                );
            }
        }
    }
}

#[test]
fn multiline_position_never_displaces_the_primary_action() {
    let _lock = viewport_snapshot_test_lock();
    let state = TestState {
        input: "one\n界e\u{301}".into(),
        cursor_pos: "one\n界e\u{301}".len(),
        ..Default::default()
    };
    let exact = 6 + " Enter send  ".len() + " Ln 2, Col 3 ".len();
    for width in [exact - 1, exact] {
        let mut terminal = Terminal::new(TestBackend::new(width as u16, 4)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                let _ = input_ui::draw_input(frame, &state, area, 1, &mut None);
            })
            .unwrap();
        let footer = &layout_rows(&terminal)[3];
        assert!(footer.contains("Enter send"), "{footer}");
        assert_eq!(footer.contains("Ln 2, Col 3"), width == exact, "{footer}");
    }
}
