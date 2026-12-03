//! Session lifecycle regression scenarios.
use super::*;

#[test]
fn ctrl_end_resumes_tail_follow_and_keeps_the_draft_in_every_mode() {
    let _render_lock = scroll_render_test_lock();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    let mut app = create_test_app();
    app.input = "first line\nsecond line".into();
    app.cursor_pos = 2;
    for mode in 0..3 {
        app.is_remote = mode != 0;
        app.scroll_offset = 14;
        app.auto_scroll_paused = true;
        app.mouse_scroll_target = Some(MouseScrollTarget::Chat);
        app.mouse_scroll_queue = -3;

        match mode {
            0 => app.handle_key(KeyCode::End, KeyModifiers::CONTROL),
            1 => rt.block_on(app.handle_remote_key(KeyCode::End, KeyModifiers::CONTROL, &mut remote)),
            _ => remote::handle_disconnected_key(&mut app, KeyCode::End, KeyModifiers::CONTROL),
        }
        .unwrap();

        assert!(!app.auto_scroll_paused, "mode {mode}");
        assert_eq!(app.scroll_offset, 0, "mode {mode}");
        assert_eq!(app.mouse_scroll_queue, 0, "mode {mode}");
        assert_eq!(app.input, "first line\nsecond line", "mode {mode}");
        assert_eq!(app.cursor_pos, 2, "mode {mode}");
    }
}

#[test]
fn test_history_anchor_keeps_distance_from_bottom_after_prepend() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = anchor_test_app();

    // Render at a scrolled-up position so the statics reflect a real frame.
    render_and_snap(&app, &mut terminal);
    let total_before = crate::alphacode_tui::tui::ui::last_total_wrapped_lines();
    assert!(total_before > 0, "expected a rendered transcript");

    app.scroll_offset = 4;
    app.auto_scroll_paused = true;
    render_and_snap(&app, &mut terminal);
    let total_before = crate::alphacode_tui::tui::ui::last_total_wrapped_lines();

    // Simulate the reader sitting 4 lines from the top: capture an anchor as if a
    // load were triggered, then "prepend" by growing the transcript.
    app.capture_history_anchor(0);
    let anchor = app
        .pending_history_anchor
        .expect("anchor should be captured");
    let expected_from_bottom = total_before.saturating_sub(4);
    assert_eq!(
        anchor.lines_from_bottom, expected_from_bottom,
        "anchor should record distance from the bottom"
    );

    // Grow the transcript (older content prepended) and re-render. The resolved
    // scroll must keep the same distance from the bottom, not snap to the top.
    app.display_messages.insert(
        0,
        DisplayMessage {
            role: "assistant".to_string(),
            content: App::build_scroll_test_content(0, 40, None),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        },
    );
    app.bump_display_messages_version();
    render_and_snap(&app, &mut terminal);

    let total_after = crate::alphacode_tui::tui::ui::last_total_wrapped_lines();
    assert!(
        total_after > total_before,
        "prepend should grow the transcript ({} -> {})",
        total_before,
        total_after
    );
    let resolved = crate::alphacode_tui::tui::ui::last_resolved_chat_scroll();
    let distance_after = total_after.saturating_sub(resolved);
    assert_eq!(
        distance_after, expected_from_bottom,
        "viewport must stay the same distance from the bottom across the prepend"
    );
    assert_ne!(
        resolved, 0,
        "anchored viewport must not snap to the new absolute top"
    );
}

#[test]
fn test_history_anchor_reconciles_into_scroll_offset_after_render() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = anchor_test_app();

    app.scroll_offset = 3;
    app.auto_scroll_paused = true;
    render_and_snap(&app, &mut terminal);

    app.capture_history_anchor(0);
    assert!(app.pending_history_anchor.is_some());

    // Before any new frame, reconcile must wait (total unchanged).
    assert!(
        !app.reconcile_history_anchor(),
        "reconcile should wait until a frame with new content has rendered"
    );
    assert!(app.pending_history_anchor.is_some());

    // Prepend + render so the resolved scroll is published, then reconcile.
    app.display_messages.insert(
        0,
        DisplayMessage {
            role: "assistant".to_string(),
            content: App::build_scroll_test_content(0, 30, None),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        },
    );
    app.bump_display_messages_version();
    render_and_snap(&app, &mut terminal);
    let resolved = crate::alphacode_tui::tui::ui::last_resolved_chat_scroll();

    assert!(
        app.reconcile_history_anchor(),
        "reconcile should apply once"
    );
    assert!(
        app.pending_history_anchor.is_none(),
        "anchor should be consumed after reconcile"
    );
    assert_eq!(
        app.scroll_offset, resolved,
        "scroll_offset should adopt the resolved on-screen position"
    );
    assert!(app.auto_scroll_paused, "anchored view stays paused");
}

#[test]
fn test_local_compacted_history_scroll_up_is_anchored_not_snapped() {
    let _render_lock = scroll_render_test_lock();

    let mut app = compacted_history_app_with_remaining(50);
    assert!(
        app.compacted_history_has_remaining(),
        "older history should be hidden initially"
    );

    let backend = ratatui::backend::TestBackend::new(80, 12);
    let mut terminal = ratatui::Terminal::new(backend).expect("failed to create test terminal");
    render_and_snap(&app, &mut terminal);

    // Scroll up to the top of the loaded window; this should both pull older
    // history in and anchor the viewport rather than snapping to the new top.
    app.scroll_offset = 0;
    app.auto_scroll_paused = true;
    app.scroll_up(3);

    assert!(
        app.display_messages().len() > 2,
        "scroll-up near the top should have loaded older messages into the transcript"
    );
    // An anchor must have been captured so the next render keeps the view stable.
    assert!(
        app.pending_history_anchor.is_some(),
        "scroll-up that loads history should capture a viewport anchor"
    );
}

#[test]
fn test_prompt_jump_loads_older_history_when_at_top() {
    let _render_lock = scroll_render_test_lock();

    let mut app = compacted_history_app_with_remaining(50);
    assert!(app.compacted_history_has_remaining());
    let messages_before = app.display_messages().len();

    let backend = ratatui::backend::TestBackend::new(80, 12);
    let mut terminal = ratatui::Terminal::new(backend).expect("failed to create test terminal");
    render_and_snap(&app, &mut terminal);

    // At the top with no earlier loaded prompt, a prompt-up jump should pull in
    // the older compacted history instead of doing nothing.
    app.scroll_offset = 0;
    app.auto_scroll_paused = true;
    app.scroll_to_prev_prompt();

    assert!(
        app.display_messages().len() > messages_before,
        "prompt-up at the top should load older history"
    );
}
