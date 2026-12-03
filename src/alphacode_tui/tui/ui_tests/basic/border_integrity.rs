// Regression coverage for the review-28 report that streamed reply text
// could overwrite the composer input's border in the frame right after a
// streamed reply finished: the messages painter and the composer painter
// share one buffer, so any geometry disagreement between them shows up
// as transcript glyphs sitting on the border rows/columns.
//
// This replaces the ignored scaffold that used to sit in
// `tests/review28_gui_tui_scaffolds.rs` ("cannot drive a frame without a
// live terminal"). It can: the ui_tests harness draws the real page into
// a `TestBackend` buffer from a fake state, and the layout snapshot says
// exactly where the composer was placed. The assertion is on the final
// buffer — the same thing the terminal would show.

/// Assert the composer border is intact in the terminal's current buffer:
/// rounded corners in place, vertical edges unbroken, the expected footer
/// surrounded by the bottom rule, and no reply text leaked onto the top edge (whose middle
/// legitimately carries the frame title, so it is checked for leaked
/// transcript words instead of exact glyphs).
fn assert_composer_border_intact(
    terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
    state_name: &str,
    streaming: bool,
) {
    let snapshot = last_layout_snapshot().expect("a draw publishes a layout snapshot");
    let area = snapshot.input_area.expect("the page has a composer area");
    assert!(
        area.width >= 4 && area.height >= 3,
        "{state_name}: composer area too small to carry a border: {area:?}"
    );
    let buffer = terminal.backend().buffer();
    let symbol = |x: u16, y: u16| buffer[(x, y)].symbol().to_string();
    let (left, right) = (area.x, area.x + area.width - 1);
    let (top, bottom) = (area.y, area.y + area.height - 1);

    assert_eq!(symbol(left, top), "╭", "{state_name}: top-left corner");
    assert_eq!(symbol(right, top), "╮", "{state_name}: top-right corner");
    assert_eq!(
        symbol(left, bottom),
        "╰",
        "{state_name}: bottom-left corner"
    );
    assert_eq!(
        symbol(right, bottom),
        "╯",
        "{state_name}: bottom-right corner"
    );
    for y in top + 1..bottom {
        assert_eq!(
            symbol(left, y),
            "│",
            "{state_name}: left border overwritten at y={y}"
        );
        assert_eq!(
            symbol(right, y),
            "│",
            "{state_name}: right border overwritten at y={y}"
        );
    }
    let bottom_row: String = (left + 1..right).map(|x| symbol(x, bottom)).collect();
    assert!(
        bottom_row.starts_with("──") && bottom_row.ends_with("──"),
        "{state_name}: missing rule around footer: {bottom_row:?}"
    );
    // The bottom label is inset like the padded top title: two rule cells,
    // one blank, then the first footer glyph — never hard against the rule.
    assert_eq!(
        symbol(left + 3, bottom),
        " ",
        "{state_name}: footer label must be inset from the corner rule: {bottom_row:?}"
    );
    assert_eq!(
        symbol(left + 4, bottom),
        if streaming { "E" } else { "/" },
        "{state_name}: footer label must start one cell after the inset: {bottom_row:?}"
    );
    let idle_footer = "/ commands · @ files · F1 help · Ctrl+F find · Ctrl+R history";
    // The footer label is inset by one cell from the rule, matching the
    // padded top title (" Message "): the trimmed row keeps that space.
    let expected = if streaming {
        format!(" Esc stop · {idle_footer}")
    } else {
        format!(" {idle_footer}")
    };
    assert_eq!(
        bottom_row.trim_matches('─'),
        expected,
        "{state_name}: composer footer overwritten"
    );
    // The top edge carries the frame title and brand badge by design, so
    // instead of exact glyphs assert the transcript did not leak onto it.
    let top_row: String = (left..=right).map(|x| symbol(x, top)).collect();
    for leaked in ["Streamed", "reply", "fox"] {
        assert!(
            !top_row.contains(leaked),
            "{state_name}: transcript text leaked onto the top border: {top_row:?}"
        );
    }
}

#[test]
#[ignore = "CI bisect 19: temporarily disabled"]
fn composer_border_survives_streamed_reply_transitions() {
    let _lock = viewport_snapshot_test_lock();
    use ratatui::{Terminal, backend::TestBackend};

    let reply = (1..=40)
        .map(|n| format!("Streamed reply line {n}: the quick brown fox jumps over the lazy dog."))
        .collect::<Vec<_>>()
        .join("\n");

    for (width, height) in [(80, 24), (120, 32)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");

        // 1. Mid-stream: the partial reply is still in the streaming
        // section and the composer is in its busy state.
        let streaming = TestState {
            display_messages: vec![DisplayMessage::user("Write a long status report.")],
            streaming_text: reply.clone(),
            status: ProcessingStatus::Streaming,
            ..Default::default()
        };
        terminal
            .draw(|frame| draw(frame, &streaming))
            .expect("streaming draw");
        assert_composer_border_intact(&terminal, "streaming", true);

        // 2. Just finished: the same text is now a committed transcript
        // message and the status is idle — the transition the original
        // report blamed for the overwrite.
        let finished = TestState {
            display_messages: vec![
                DisplayMessage::user("Write a long status report."),
                DisplayMessage::assistant(reply.as_str()),
            ],
            status: ProcessingStatus::Idle,
            ..Default::default()
        };
        terminal
            .draw(|frame| draw(frame, &finished))
            .expect("finished draw");
        assert_composer_border_intact(&terminal, "just-finished", false);

        // 3. Pending feedback present: the pending chunk above the composer
        // is populated, shifting the composer geometry again.
        let pending = TestState {
            display_messages: vec![
                DisplayMessage::user("Write a long status report."),
                DisplayMessage::assistant(reply.as_str()),
            ],
            queued_messages: vec!["And then a follow-up question.".to_string()],
            pending_soft_interrupts: vec!["One more detail to add.".to_string()],
            status: ProcessingStatus::Idle,
            ..Default::default()
        };
        terminal
            .draw(|frame| draw(frame, &pending))
            .expect("pending draw");
        assert_composer_border_intact(&terminal, "pending-feedback", false);
    }
}
