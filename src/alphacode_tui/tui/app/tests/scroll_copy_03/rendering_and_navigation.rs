//! Rendering and navigation regression scenarios.
use super::*;

#[test]
fn test_scroll_ctrl_k_j_offset() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 1, 20);

    assert_eq!(app.scroll_offset, 0);
    assert!(!app.auto_scroll_paused);

    let (up_code, up_mods) = scroll_up_key(&app);
    let (down_code, down_mods) = scroll_down_key(&app);

    // Render first so LAST_MAX_SCROLL is populated
    render_and_snap(&app, &mut terminal);

    // Scroll up (switches to absolute-from-top mode)
    app.handle_key(up_code, up_mods).unwrap();
    assert!(app.auto_scroll_paused);
    let first_offset = app.scroll_offset;

    app.handle_key(up_code, up_mods).unwrap();
    let second_offset = app.scroll_offset;
    assert!(
        second_offset < first_offset,
        "scrolling up should decrease absolute offset (move toward top)"
    );

    // Scroll down (increases absolute position = moves toward bottom)
    app.handle_key(down_code, down_mods).unwrap();
    assert_eq!(
        app.scroll_offset, first_offset,
        "one scroll down should undo one scroll up"
    );

    // Keep scrolling down until back at bottom
    for _ in 0..10 {
        app.handle_key(down_code, down_mods).unwrap();
        if !app.auto_scroll_paused {
            break;
        }
    }
    assert_eq!(app.scroll_offset, 0);
    assert!(!app.auto_scroll_paused);

    // Stays at 0 when already at bottom
    app.handle_key(down_code, down_mods).unwrap();
    assert_eq!(app.scroll_offset, 0);
}

#[test]
fn test_scroll_offset_capped() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 1, 4);

    let (up_code, up_mods) = scroll_up_key(&app);

    // Render first so LAST_MAX_SCROLL is populated
    render_and_snap(&app, &mut terminal);

    // Spam scroll-up many times
    for _ in 0..500 {
        app.handle_key(up_code, up_mods).unwrap();
    }

    // Should be at 0 (absolute top) after scrolling up enough
    assert_eq!(app.scroll_offset, 0);
    assert!(app.auto_scroll_paused);
}

#[test]
fn test_scroll_render_bottom() {
    let _render_lock = scroll_render_test_lock();
    let (app, mut terminal) = create_scroll_test_app(80, 15, 1, 20);
    let text = render_and_snap(&app, &mut terminal);

    // At bottom (scroll_offset=0), filler content should be visible.
    assert!(
        text.contains("stretch content"),
        "expected filler content at bottom position"
    );
    // Look within the transcript. The pinned info panel can show Git arrows.
    let messages = crate::alphacode_tui::tui::ui::last_layout_snapshot()
        .expect("terminal layout")
        .messages_area;
    let buffer = terminal.backend().buffer();
    assert!(
        (messages.y..messages.bottom())
            .all(|y| (messages.x..messages.right()).all(|x| buffer[(x, y)].symbol() != "↑")),
        "no ↑ indicator should render in the transcript:\n{text}"
    );
}

#[test]
fn test_scroll_render_scrolled_up() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 8);
    // The ↓ overflow counter is only rendered when the native scrollbar is off;
    // with the native scrollbar visible the scrollbar thumb replaces it (see
    // test_chat_native_scrollbar_hides_scroll_counters). Exercise the legacy
    // counter path this test was written for.
    app.chat_native_scrollbar = false;

    // Seed scroll metrics, then enter paused/scrolled mode via the real key path.
    let _ = render_and_snap(&app, &mut terminal);
    let (up_code, up_mods) = scroll_up_key(&app);
    app.handle_key(up_code, up_mods).unwrap();

    assert!(app.auto_scroll_paused, "scroll-up should pause auto-follow");

    let text_scrolled = render_and_snap(&app, &mut terminal);

    assert!(
        text_scrolled.contains('↓'),
        "expected ↓ indicator when paused above bottom"
    );
}

#[test]
fn test_scroll_top_does_not_snap_to_bottom() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 24);

    // Top position in paused mode (absolute offset from top).
    app.scroll_offset = 0;
    app.auto_scroll_paused = true;
    let text_top = render_and_snap(&app, &mut terminal);

    // Bottom position (auto-follow mode).
    app.scroll_offset = 0;
    app.auto_scroll_paused = false;
    let text_bottom = render_and_snap(&app, &mut terminal);

    assert_ne!(
        text_top, text_bottom,
        "top viewport should differ from bottom viewport"
    );
    assert!(
        text_top.contains("Intro line 01"),
        "top viewport should include earliest content"
    );
}

#[test]
fn test_scroll_content_shifts() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 12);

    // Render at bottom
    app.scroll_offset = 0;
    app.auto_scroll_paused = false;
    let text_bottom = render_and_snap(&app, &mut terminal);

    // Render scrolled up (absolute line 10 from top)
    app.scroll_offset = 10;
    app.auto_scroll_paused = true;
    let text_scrolled = render_and_snap(&app, &mut terminal);

    assert_ne!(
        text_bottom, text_scrolled,
        "content should change when scrolled"
    );
}

#[test]
fn test_scroll_render_with_mermaid() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 2, 10);

    // Render at several positions without crashing.
    for (offset, paused) in [(0, false), (5, true), (10, true), (20, true), (50, true)] {
        app.scroll_offset = offset;
        app.auto_scroll_paused = paused;
        terminal
            .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
            .unwrap_or_else(|e| panic!("draw failed at scroll_offset={}: {}", offset, e));
    }
}

#[test]
fn test_scroll_visual_debug_frame() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 1, 10);

    crate::alphacode_tui::tui::visual_debug::enable();

    // Render at bottom, verify frame capture works
    app.scroll_offset = 0;
    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("draw at offset=0 failed");

    let frame = crate::alphacode_tui::tui::visual_debug::latest_frame();
    assert!(frame.is_some(), "visual debug frame should be captured");

    // Render at scroll_offset=10, verify no panic
    app.scroll_offset = 10;
    app.auto_scroll_paused = true;
    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("draw at offset=10 failed");

    // Note: latest_frame() is global and may be overwritten by parallel tests,
    // so we only verify the frame capture mechanism works, not exact values.
    let frame = crate::alphacode_tui::tui::visual_debug::latest_frame();
    assert!(
        frame.is_some(),
        "frame should still be available after second draw"
    );

    crate::alphacode_tui::tui::visual_debug::disable();
}

#[test]
fn test_full_redraw_clears_out_of_band_backend_artifacts_after_native_scroll_like_mutation() {
    let _lock = scroll_render_test_lock();

    let (mut app, mut terminal) = create_scroll_test_app(60, 12, 0, 24);
    app.auto_scroll_paused = true;
    app.scroll_offset = 6;
    let clean = render_and_snap(&app, &mut terminal);

    let width = terminal.backend().buffer().area.width;
    let ghost = ratatui::buffer::Buffer::with_lines([
        "ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ",
    ]);
    let updates = ghost
        .content()
        .iter()
        .enumerate()
        .map(|(idx, cell)| ((idx as u16) % width, (idx as u16) / width, cell));
    terminal
        .backend_mut()
        .draw(updates)
        .expect("inject backend artifact");

    let stale = buffer_to_text(&terminal);
    assert!(
        stale.contains("ZZZZ"),
        "expected injected backend artifact before redraw, got:\n{stale}"
    );

    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("normal redraw after backend mutation");
    let still_stale = buffer_to_text(&terminal);
    assert!(
        still_stale.contains("ZZZZ"),
        "without a forced full redraw, ratatui diffing should leave the injected artifact in place"
    );

    app.request_full_redraw();
    assert!(app.force_full_redraw, "full redraw flag should be armed");
    crate::alphacode_tui::tui::app::run_shell::clear_fullscreen_terminal(&mut terminal)
        .expect("test backend clear should succeed");
    app.force_full_redraw = false;
    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("forced full redraw should succeed");
    let repaired = buffer_to_text(&terminal);
    assert_eq!(
        repaired, clean,
        "forced full redraw should restore the expected frame and remove stale backend artifacts"
    );
}

#[test]
fn test_scroll_key_then_render() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 40);

    // Render at bottom first (populates LAST_MAX_SCROLL)
    let _text_before = render_and_snap(&app, &mut terminal);

    let (up_code, up_mods) = scroll_up_key(&app);

    // Scroll up three times (9 lines total)
    for _ in 0..3 {
        app.handle_key(up_code, up_mods).unwrap();
    }
    assert!(app.auto_scroll_paused);
    assert!(app.scroll_offset > 0);

    // Render again - verifies scroll_offset produces a valid frame without panic.
    // Note: LAST_MAX_SCROLL is a process-wide global that parallel tests
    // can overwrite at any time, so we only check that rendering succeeds
    // and that scroll state is correct - not that the rendered text differs,
    // since the global can clamp scroll_offset to 0 during render.
    let _text_after = render_and_snap(&app, &mut terminal);
}

/// Regression for the wide-emoji "ghost" artifact (ratatui issue #2357): when
/// the chat view actually scrolls, `scroll_up`/`scroll_down` must arm a forced
/// full repaint so the next frame re-emits every cell. Ratatui's diff does not
/// re-emit the trailing cell after a wide grapheme when its symbol is
/// unchanged, so incremental-only diffs leave stale characters on kitty/foot.
///
/// Regression for issue #404: the repaint must be the soft buffer-invalidation
/// kind (`force_full_repaint`), not the hard `terminal.clear()` kind
/// (`force_full_redraw`). The ED2 Clear-All escape wiped kitty image
/// placeholder cells before the frame was redrawn, which flickered on every
/// scroll tick in terminals that repaint image cells non-atomically.
#[test]
fn scroll_arms_force_full_repaint_to_clear_wide_grapheme_ghosts() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 60);

    // Render at bottom first so LAST_MAX_SCROLL is populated and there is room
    // to actually move the viewport upward.
    let _ = render_and_snap(&app, &mut terminal);

    let (up_code, up_mods) = scroll_up_key(&app);

    app.force_full_redraw = false;
    app.force_full_repaint = false;
    app.handle_key(up_code, up_mods).unwrap();

    // The scroll moved the viewport, so a clean repaint must be armed.
    assert!(app.auto_scroll_paused, "scroll up should pause auto-scroll");
    assert!(app.scroll_offset > 0, "scroll up should move the viewport");
    assert!(
        app.force_full_repaint,
        "a viewport-moving scroll must arm force_full_repaint to clear ghosts"
    );
    assert!(
        !app.force_full_redraw,
        "scroll must not arm the hard-clear path: terminal.clear() flickers \
         around kitty image placeholders (issue #404)"
    );

    // Scrolling back down to the bottom should likewise arm a full repaint.
    let (down_code, down_mods) = scroll_down_key(&app);
    let mut armed_on_down = false;
    let mut hard_cleared_on_down = false;
    for _ in 0..80 {
        app.force_full_redraw = false;
        app.force_full_repaint = false;
        let moved = app.handle_key(down_code, down_mods).is_ok();
        let _ = moved;
        if app.force_full_repaint {
            armed_on_down = true;
        }
        if app.force_full_redraw {
            hard_cleared_on_down = true;
        }
        if !app.auto_scroll_paused {
            break;
        }
    }
    assert!(
        armed_on_down,
        "a viewport-moving downward scroll must also arm force_full_repaint"
    );
    assert!(
        !hard_cleared_on_down,
        "downward scroll must not arm the hard-clear path (issue #404)"
    );
}

#[test]
fn test_scroll_round_trip() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 12);

    let (up_code, up_mods) = scroll_up_key(&app);
    let (down_code, down_mods) = scroll_down_key(&app);

    // Render at bottom before scrolling (populates LAST_MAX_SCROLL)
    let _text_original = render_and_snap(&app, &mut terminal);

    // Scroll up 3x
    for _ in 0..3 {
        app.handle_key(up_code, up_mods).unwrap();
    }
    assert!(app.auto_scroll_paused);

    // Rendering after scrolling up should succeed; exact buffer diffs are brittle
    // because process-wide render state can influence viewport clamping.
    let _text_scrolled = render_and_snap(&app, &mut terminal);

    // Scroll back down until at bottom
    for _ in 0..20 {
        app.handle_key(down_code, down_mods).unwrap();
        if !app.auto_scroll_paused {
            break;
        }
    }
    assert_eq!(
        app.scroll_offset, 0,
        "scroll_offset should return to 0 after round-trip"
    );
    assert!(!app.auto_scroll_paused);

    // Verify we're back at the bottom and rendering still succeeds.
    let _text_restored = render_and_snap(&app, &mut terminal);
}

#[test]
fn test_scroll_down_past_bottom_does_not_accumulate_phantom_offset() {
    // Repro for the "scroll past the end" bug. While streaming, scroll_max_estimate
    // can exceed the renderer's actual max (rendered_max). The old code capped the
    // paused scroll_offset to that inflated estimate, so scrolling down "past" the
    // visible bottom silently inflated scroll_offset above rendered_max without
    // moving the view. A later scroll-up then had to first drain that phantom
    // offset before the viewport moved at all.
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 12);

    // Establish a rendered scroll extent.
    render_and_snap(&app, &mut terminal);
    let rendered_max = crate::alphacode_tui::tui::ui::last_max_scroll();
    assert!(rendered_max > 2, "expected scrollable chat content");

    // Pause partway up the transcript.
    app.scroll_offset = 1;
    app.auto_scroll_paused = true;

    // Simulate streaming so scroll_max_estimate() inflates above rendered_max.
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.streaming.streaming_text = "x".repeat(20_000);

    // Hammer scroll-down well past the bottom.
    for _ in 0..200 {
        app.scroll_down(1);
        if !app.auto_scroll_paused {
            break;
        }
    }

    // The stored offset must never exceed the largest offset the renderer can
    // actually display; otherwise scrolling back up has to drain phantom offset.
    let rendered_max = crate::alphacode_tui::tui::ui::last_max_scroll();
    assert!(
        app.scroll_offset <= rendered_max,
        "scroll_offset ({}) must not exceed rendered_max ({}) - phantom offset accumulated",
        app.scroll_offset,
        rendered_max
    );
}

#[test]
fn test_overscroll_requires_gesture_starting_at_bottom() {
    // Overscroll must only reveal when the downward gesture *began* while the
    // view was already pinned to the bottom. A gesture that starts mid-
    // transcript and carries the view into the bottom (with leftover momentum
    // continuing past it) must not pop the elastic line.
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 12);
    app.overscroll_status_mode = crate::config::OverscrollStatusMode::Overscroll;
    render_and_snap(&app, &mut terminal);
    let rendered_max = crate::alphacode_tui::tui::ui::last_max_scroll();
    assert!(rendered_max > 2, "expected scrollable chat content");

    // Start a gesture partway up the transcript.
    app.scroll_offset = 2;
    app.auto_scroll_paused = true;

    // One continuous gesture (no pause between ticks): rides into the bottom
    // and keeps going. Momentum past the bottom must be swallowed silently.
    // The tick budget scales with the rendered height: process-global render
    // state (mermaid, perf tier) can legitimately change the transcript
    // extent between isolated and full-suite runs.
    for _ in 0..rendered_max + 10 {
        app.scroll_down(1);
    }
    assert!(!app.auto_scroll_paused, "gesture should reach the bottom");
    assert!(
        !app.chat_overscroll_active(),
        "momentum carrying into the bottom must not reveal the overscroll line"
    );

    // A fresh gesture that starts at the bottom (after a pause) does reveal it.
    app.chat_scroll_down_last =
        Some(Instant::now() - App::OVERSCROLL_GESTURE_GAP - std::time::Duration::from_millis(50));
    app.scroll_down(1);
    assert!(
        app.chat_overscroll_active(),
        "a new gesture starting at the bottom should reveal the overscroll line"
    );
}

#[test]
fn test_scroll_acceleration_multiplier_scales_with_flick_speed() {
    use std::time::Duration;
    // A fast flick (short gap between wheel events) gets a subtle 2x boost; a
    // slow, deliberate notch stays at 1x for precise positioning.
    assert_eq!(
        App::scroll_acceleration_multiplier(Duration::from_millis(10)),
        2
    );
    assert_eq!(
        App::scroll_acceleration_multiplier(Duration::from_millis(100)),
        1
    );
    assert_eq!(
        App::scroll_acceleration_multiplier(Duration::from_millis(200)),
        1
    );
    assert_eq!(
        App::scroll_acceleration_multiplier(Duration::from_secs(5)),
        1
    );
}

#[test]
fn test_queued_wheel_down_at_bottom_does_not_accumulate_phantom_scroll() {
    // Touchpad/mouse momentum can queue many downward wheel steps. If they keep
    // "succeeding" against the already-pinned bottom, the queue (or offset) would
    // accumulate phantom scroll that a later wheel-up has to drain first. The
    // queue must be cleared as soon as a step can no longer move the view.
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 1, 12);
    render_and_snap(&app, &mut terminal);

    // Already following the bottom.
    assert!(!app.auto_scroll_paused);

    // Simulate a burst of queued downward wheel momentum.
    app.mouse_scroll_target = Some(MouseScrollTarget::Chat);
    app.mouse_scroll_queue = 24;

    app.progress_mouse_scroll_animation();

    assert_eq!(
        app.mouse_scroll_queue, 0,
        "blocked downward momentum must clear the queue instead of parking phantom scroll"
    );
    assert!(
        app.mouse_scroll_target.is_none(),
        "scroll target should reset once the queue is drained"
    );
    assert!(
        !app.auto_scroll_paused,
        "still following the bottom after blocked downward momentum"
    );
}

#[test]
fn test_copy_selection_from_bottom_rebases_scroll_instead_of_jumping_to_top() {
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(80, 25, 0, 40);

    let bottom_text = render_and_snap(&app, &mut terminal);
    let max_scroll = crate::alphacode_tui::tui::ui::last_max_scroll();
    assert!(
        max_scroll > 0,
        "expected scrollable history for selection test"
    );
    assert!(
        !bottom_text.contains("Intro line 01"),
        "bottom viewport should not start at top before selection"
    );

    app.handle_key(KeyCode::Char('y'), KeyModifiers::ALT)
        .expect("enter copy mode");
    app.handle_key(KeyCode::Right, KeyModifiers::empty())
        .expect("move selection cursor");

    assert!(
        app.copy_selection_mode,
        "copy selection mode should remain active"
    );
    assert!(app.auto_scroll_paused, "selection should pause auto-follow");
    assert_eq!(
        app.scroll_offset, max_scroll,
        "selection should preserve the current bottom viewport when pausing auto-follow"
    );

    let selected_text = render_and_snap(&app, &mut terminal);
    assert!(
        !selected_text.contains("Intro line 01"),
        "starting selection from bottom should not teleport to the top"
    );
}

#[test]
fn repro_ctrl_shift_jk_scroll_with_text_in_input() {
    // Kitty keyboard protocol reports Ctrl+Shift+J / Ctrl+Shift+K as
    // Char('j'/'k') + CONTROL|SHIFT (captured raw bytes: ESC[106;6u / ESC[107;6u).
    let _render_lock = scroll_render_test_lock();
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 0, 40);
    render_and_snap(&app, &mut terminal);

    // Plain Ctrl+K / Ctrl+J (control only) -> should scroll.
    app.handle_key(KeyCode::Char('k'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(app.auto_scroll_paused, "Ctrl+K should scroll up");
    let plain_offset = app.scroll_offset;

    // Reset to bottom.
    app.follow_chat_bottom();

    // Now put text in the input box, like a real user mid-prompt.
    app.input = "some draft text".to_string();

    // Ctrl+Shift+K with text present.
    app.handle_key(
        KeyCode::Char('k'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
    .unwrap();
    assert!(
        app.auto_scroll_paused,
        "Ctrl+Shift+K should scroll up even with text in input (offset moved like plain: {plain_offset})"
    );
    assert_eq!(
        app.input, "some draft text",
        "Ctrl+Shift+K must not kill input text"
    );
    let shift_up_offset = app.scroll_offset;

    // Ctrl+Shift+J should scroll back down.
    app.handle_key(
        KeyCode::Char('j'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
    .unwrap();
    assert!(
        app.scroll_offset > shift_up_offset || !app.auto_scroll_paused,
        "Ctrl+Shift+J should scroll down toward the bottom"
    );
    assert_eq!(
        app.input, "some draft text",
        "Ctrl+Shift+J must not alter input text"
    );

    // Plain Ctrl+K with text still acts as kill-to-end-of-line (emacs habit).
    app.follow_chat_bottom();
    app.input = "draft".to_string();
    app.cursor_pos = 0;
    app.handle_key(KeyCode::Char('k'), KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(
        app.input, "",
        "plain Ctrl+K should still kill to end of line"
    );
}

/// Reproduction harness for the intermittent "can't scroll" report.
///
/// Mimics the real event loop: render a frame (so LAST_MAX_SCROLL reflects the
/// content), feed one wheel-up notch, drain the momentum the way the tick does,
/// then render again. Each notch from a scrollable bottom must visibly move the
/// viewport. Sweeps content/viewport sizes and streaming on/off because the
/// report is size/timing dependent ("only sometimes").
#[test]
fn repro_wheel_up_from_bottom_always_moves_viewport() {
    let _render_lock = scroll_render_test_lock();

    let mut failures: Vec<String> = Vec::new();

    for &height in &[8u16, 12, 16, 20, 25, 30] {
        for &padding in &[6usize, 12, 24, 40] {
            for &streaming in &[false, true] {
                let (mut app, mut terminal) = create_scroll_test_app(80, height, 1, padding);
                if streaming {
                    app.is_processing = true;
                    app.status = ProcessingStatus::Streaming;
                }

                // Establish the rendered scroll extent at the bottom.
                let bottom = render_and_snap(&app, &mut terminal);
                let max_scroll = crate::alphacode_tui::tui::ui::last_max_scroll();
                if max_scroll == 0 {
                    // Content fits; nothing to scroll. Not a failure.
                    continue;
                }

                // One wheel-up notch, drained as the tick would, then re-render.
                app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
                    MouseEventKind::ScrollUp,
                    10,
                    height / 2,
                    KeyModifiers::empty(),
                ));
                // Drain any queued momentum the way handle_tick does.
                for _ in 0..16 {
                    app.progress_mouse_scroll_animation();
                }
                let after = render_and_snap(&app, &mut terminal);

                if after == bottom {
                    failures.push(format!(
                        "h={height} pad={padding} streaming={streaming}: \
                         wheel-up did not move the viewport (max_scroll={max_scroll}, \
                         offset={}, paused={})",
                        app.scroll_offset, app.auto_scroll_paused
                    ));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "wheel-up dead zones found:\n{}",
        failures.join("\n")
    );
}

/// A burst of wheel notches followed by a single wheel-down notch must move the
/// view back down. Repro for momentum/queue state leaving the view stuck.
#[test]
fn repro_wheel_down_after_up_burst_moves_viewport() {
    let _render_lock = scroll_render_test_lock();

    let mut failures: Vec<String> = Vec::new();

    for &height in &[10u16, 16, 25] {
        for &padding in &[12usize, 24, 40] {
            for &streaming in &[false, true] {
                let (mut app, mut terminal) = create_scroll_test_app(80, height, 1, padding);
                if streaming {
                    app.is_processing = true;
                    app.status = ProcessingStatus::Streaming;
                }
                render_and_snap(&app, &mut terminal);
                if crate::alphacode_tui::tui::ui::last_max_scroll() == 0 {
                    continue;
                }

                // Flick up several notches.
                for _ in 0..4 {
                    app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
                        MouseEventKind::ScrollUp,
                        10,
                        height / 2,
                        KeyModifiers::empty(),
                    ));
                }
                for _ in 0..30 {
                    app.progress_mouse_scroll_animation();
                }
                let scrolled = render_and_snap(&app, &mut terminal);

                // One wheel-down notch must move the viewport back toward bottom.
                app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
                    MouseEventKind::ScrollDown,
                    10,
                    height / 2,
                    KeyModifiers::empty(),
                ));
                for _ in 0..16 {
                    app.progress_mouse_scroll_animation();
                }
                let after = render_and_snap(&app, &mut terminal);

                if after == scrolled {
                    failures.push(format!(
                        "h={height} pad={padding} streaming={streaming}: \
                         wheel-down after up-burst did not move (offset={}, paused={})",
                        app.scroll_offset, app.auto_scroll_paused
                    ));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "wheel-down dead zones found:\n{}",
        failures.join("\n")
    );
}

/// Keyboard scroll-up via the real key path must move the viewport on the very
/// first notch from the bottom, across sizes and streaming state.
#[test]
fn repro_key_scroll_up_first_notch_moves_viewport() {
    let _render_lock = scroll_render_test_lock();

    let mut failures: Vec<String> = Vec::new();

    for &height in &[8u16, 12, 16, 20, 25, 30] {
        for &padding in &[6usize, 12, 24, 40] {
            for &streaming in &[false, true] {
                let (mut app, mut terminal) = create_scroll_test_app(80, height, 1, padding);
                if streaming {
                    app.is_processing = true;
                    app.status = ProcessingStatus::Streaming;
                }
                let (up_code, up_mods) = scroll_up_key(&app);

                let bottom = render_and_snap(&app, &mut terminal);
                let max_scroll = crate::alphacode_tui::tui::ui::last_max_scroll();
                if max_scroll == 0 {
                    continue;
                }

                app.handle_key(up_code, up_mods).unwrap();
                let after = render_and_snap(&app, &mut terminal);

                let moved = first_visible_content_line(&after)
                    != first_visible_content_line(&bottom)
                    || after != bottom;
                if !moved {
                    failures.push(format!(
                        "h={height} pad={padding} streaming={streaming}: \
                         key scroll-up first notch did not move (max_scroll={max_scroll}, \
                         offset={}, paused={})",
                        app.scroll_offset, app.auto_scroll_paused
                    ));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "key scroll-up dead zones found:\n{}",
        failures.join("\n")
    );
}

/// Reproduction for the reasoning-streaming scroll report: while reasoning is
/// actively streaming in (paced frames, like the real server), a user scroll-up
/// must move the rendered viewport AND that scrolled position must survive the
/// next paced reasoning frames (auto-follow must not yank the view back to the
/// bottom). This is the "I can't scroll while it's thinking" scenario.
#[test]
fn repro_scroll_up_holds_while_reasoning_streams() {
    let _render_lock = scroll_render_test_lock();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();

    let mut failures: Vec<String> = Vec::new();

    for &height in &[12u16, 20, 30] {
        for &padding in &[24usize, 40] {
            let (mut app, mut terminal) = create_scroll_test_app(80, height, 1, padding);
            let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
            app.is_processing = true;
            app.status = ProcessingStatus::Streaming;

            // Render at the bottom so scroll metrics are populated.
            let bottom = render_and_snap(&app, &mut terminal);
            if crate::alphacode_tui::tui::ui::last_max_scroll() == 0 {
                continue;
            }

            // Reasoning begins streaming in (paced through StreamBuffer).
            app.handle_server_event(
                crate::protocol::ServerEvent::ReasoningDelta {
                    text: "let me think about this carefully\n".repeat(8),
                },
                &mut remote,
            );
            // Drain a couple paced frames the way the tick does, rendering between.
            for _ in 0..3 {
                let ops = app.stream_buffer.flush_smooth_frame();
                app.apply_stream_ops(ops);
                render_and_snap(&app, &mut terminal);
            }

            // User scrolls up while reasoning is still streaming.
            app.handle_key(KeyCode::PageUp, KeyModifiers::empty())
                .unwrap();
            let scrolled = render_and_snap(&app, &mut terminal);

            let moved = scrolled != bottom;
            if !moved {
                failures.push(format!(
                    "h={height} pad={padding}: scroll-up during reasoning stream did not move \
                     (offset={}, paused={}, max={})",
                    app.scroll_offset,
                    app.auto_scroll_paused,
                    crate::alphacode_tui::tui::ui::last_max_scroll()
                ));
                continue;
            }

            // More reasoning streams in; the user's scrolled position must hold
            // (not snap back to the bottom).
            for burst in 0..5 {
                app.handle_server_event(
                    crate::protocol::ServerEvent::ReasoningDelta {
                        text: format!("more reasoning content burst {burst}\n").repeat(4),
                    },
                    &mut remote,
                );
                let ops = app.stream_buffer.flush_smooth_frame();
                app.apply_stream_ops(ops);
                let frame = render_and_snap(&app, &mut terminal);
                if !app.auto_scroll_paused {
                    failures.push(format!(
                        "h={height} pad={padding}: reasoning burst {burst} un-paused scroll \
                         (auto-follow yanked the view back to bottom)"
                    ));
                    break;
                }
                if frame == bottom {
                    failures.push(format!(
                        "h={height} pad={padding}: reasoning burst {burst} snapped view back to \
                         bottom while user had scrolled up"
                    ));
                    break;
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "reasoning-streaming scroll dead zones found:\n{}",
        failures.join("\n")
    );
}

/// Closer reproduction of the real loop: mouse-wheel scroll (the momentum-queue
/// path) while reasoning tokens trickle in one delta at a time, with momentum
/// drain + render interleaved exactly like `handle_tick`. The viewport must move
/// on the wheel and must not be snapped back to the bottom by the trickling
/// reasoning deltas.
#[test]
fn repro_mouse_wheel_during_token_by_token_reasoning() {
    let _render_lock = scroll_render_test_lock();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();

    let mut failures: Vec<String> = Vec::new();

    for &height in &[12u16, 20, 30] {
        let (mut app, mut terminal) = create_scroll_test_app(80, height, 1, 40);
        let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
        app.is_processing = true;
        app.status = ProcessingStatus::Streaming;

        let bottom = render_and_snap(&app, &mut terminal);
        if crate::alphacode_tui::tui::ui::last_max_scroll() == 0 {
            continue;
        }

        // Token-by-token reasoning trickles in with paced reveal between tokens.
        let tokens = [
            "Let ",
            "me ",
            "think ",
            "about ",
            "the ",
            "problem ",
            "step ",
            "by ",
            "step.\n",
            "First ",
            "I ",
            "consider ",
            "the ",
            "inputs ",
            "and ",
            "constraints.\n",
        ];
        for tok in tokens {
            app.handle_server_event(
                crate::protocol::ServerEvent::ReasoningDelta {
                    text: tok.to_string(),
                },
                &mut remote,
            );
            let ops = app.stream_buffer.flush_smooth_frame();
            app.apply_stream_ops(ops);
            render_and_snap(&app, &mut terminal);
        }

        // Wheel up one notch (momentum-queue path).
        app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
            MouseEventKind::ScrollUp,
            10,
            height / 2,
            KeyModifiers::empty(),
        ));
        // Drain momentum the way the tick does, rendering each frame.
        for _ in 0..20 {
            app.progress_mouse_scroll_animation();
            render_and_snap(&app, &mut terminal);
        }
        let scrolled = render_and_snap(&app, &mut terminal);

        if scrolled == bottom {
            failures.push(format!(
                "h={height}: wheel-up during token reasoning did not move \
                 (offset={}, paused={}, max={})",
                app.scroll_offset,
                app.auto_scroll_paused,
                crate::alphacode_tui::tui::ui::last_max_scroll()
            ));
            continue;
        }

        // Keep trickling reasoning tokens + draining momentum; the scrolled view
        // must hold (not snap back), as it would in the real loop.
        for i in 0..20 {
            app.handle_server_event(
                crate::protocol::ServerEvent::ReasoningDelta {
                    text: format!("token{i} "),
                },
                &mut remote,
            );
            let ops = app.stream_buffer.flush_smooth_frame();
            app.apply_stream_ops(ops);
            app.progress_mouse_scroll_animation();
            let frame = render_and_snap(&app, &mut terminal);
            if frame == bottom || !app.auto_scroll_paused {
                failures.push(format!(
                    "h={height}: trickle {i} snapped back to bottom (paused={}, offset={})",
                    app.auto_scroll_paused, app.scroll_offset
                ));
                break;
            }
        }
    }

    assert!(
        failures.is_empty(),
        "mouse-wheel reasoning scroll dead zones:\n{}",
        failures.join("\n")
    );
}

/// The reasoning region closing (anchoring) restructures the transcript: the
/// block moves out of `streaming_text` into `display_messages`, and preceding
/// answer text commits. If the user had scrolled up to read history, that reflow
/// must not snap their view to the bottom or leave it stuck. This is the most
/// likely "I scrolled up while it was thinking and then it jumped / froze" path.
#[test]
fn repro_scroll_held_across_reasoning_close_and_answer() {
    let _render_lock = scroll_render_test_lock();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();

    let mut failures: Vec<String> = Vec::new();

    for &height in &[12u16, 20, 30] {
        for &padding in &[24usize, 40] {
            let (mut app, mut terminal) = create_scroll_test_app(80, height, 1, padding);
            let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
            app.is_processing = true;
            app.status = ProcessingStatus::Streaming;

            render_and_snap(&app, &mut terminal);
            if crate::alphacode_tui::tui::ui::last_max_scroll() == 0 {
                continue;
            }

            // Reasoning streams in.
            app.handle_server_event(
                crate::protocol::ServerEvent::ReasoningDelta {
                    text: "thinking about the question in some detail here\n".repeat(6),
                },
                &mut remote,
            );
            let ops = app.stream_buffer.flush();
            app.apply_stream_ops(ops);
            render_and_snap(&app, &mut terminal);

            // User scrolls up to read earlier history while it thinks.
            app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
                MouseEventKind::ScrollUp,
                10,
                height / 2,
                KeyModifiers::empty(),
            ));
            for _ in 0..20 {
                app.progress_mouse_scroll_animation();
            }
            let scrolled = render_and_snap(&app, &mut terminal);
            let scrolled_offset = app.scroll_offset;
            if !app.auto_scroll_paused {
                failures.push(format!("h={height} pad={padding}: scroll-up did not pause"));
                continue;
            }

            // Reasoning closes (anchors) and the answer begins -- the big reflow.
            app.handle_server_event(
                crate::protocol::ServerEvent::ReasoningDone {
                    duration_secs: None,
                },
                &mut remote,
            );
            app.handle_server_event(
                crate::protocol::ServerEvent::TextDelta {
                    text: "Here is the actual answer to your question.\n".to_string(),
                },
                &mut remote,
            );
            let ops = app.stream_buffer.flush();
            app.apply_stream_ops(ops);
            let after = render_and_snap(&app, &mut terminal);

            // The view must still be paused (user is reading) and not snapped to
            // the bottom by the reflow.
            if !app.auto_scroll_paused {
                failures.push(format!(
                    "h={height} pad={padding}: reasoning close un-paused scroll \
                     (jumped to bottom); was offset={scrolled_offset}, now {}",
                    app.scroll_offset
                ));
                continue;
            }
            // It is fine for the absolute offset to shift to keep the SAME content
            // under the reader (anchor reconcile), but the frame must not become the
            // bottom-follow frame, and the user must still be able to scroll further.
            let _ = (scrolled, after);

            // Verify scrolling still responds after the reflow.
            let before_more = render_and_snap(&app, &mut terminal);
            app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
                MouseEventKind::ScrollUp,
                10,
                height / 2,
                KeyModifiers::empty(),
            ));
            for _ in 0..20 {
                app.progress_mouse_scroll_animation();
            }
            let after_more = render_and_snap(&app, &mut terminal);
            if after_more == before_more && app.scroll_offset > 0 {
                failures.push(format!(
                    "h={height} pad={padding}: scroll unresponsive after reasoning close \
                     (offset={}, max={})",
                    app.scroll_offset,
                    crate::alphacode_tui::tui::ui::last_max_scroll()
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "scroll-across-reasoning-close dead zones:\n{}",
        failures.join("\n")
    );
}

/// Regression for the overscroll flicker (revealing the elastic status line
/// must not re-layout the transcript).
///
/// When the transcript height sat exactly at the fits/overflows boundary, the
/// one-row overscroll reveal flipped the `overflows` decision: the native
/// scrollbar appeared, the whole transcript re-wrapped one column narrower,
/// and every visible line shifted. On rebound it flipped back (or worse,
/// stayed latched because the narrower wrap produced more lines). On screen
/// this read as a full-screen flicker whenever overscroll was activated.
///
/// The scrollbar/overflow decision must therefore ignore the transient
/// overscroll row: for every content height around the boundary, the
/// transcript region rendered during the dwell must be identical to the frame
/// before the reveal, and the frame after the rebound must equal the frame
/// before the reveal exactly.
#[test]
fn overscroll_reveal_does_not_relayout_transcript() {
    let _lock = scroll_render_test_lock();

    for pad in 4..30usize {
        let (mut app, mut terminal) = create_scroll_test_app(100, 24, 0, pad);
        app.chat_native_scrollbar = true;
        app.context_info = crate::prompt::ContextInfo {
            total_chars: 40_000,
            ..Default::default()
        };
        app.context_limit = 200_000;

        let before = render_and_snap(&app, &mut terminal);
        let max_before = crate::alphacode_tui::tui::ui::last_max_scroll();

        // Wheel-down while pinned at the bottom: registers an overscroll tick
        // and reveals the status line for the dwell window.
        app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
            MouseEventKind::ScrollDown,
            10,
            5,
            KeyModifiers::empty(),
        ));
        assert!(
            app.chat_overscroll_active(),
            "pad={pad}: wheel-down at the bottom should register an overscroll"
        );
        let during = render_and_snap(&app, &mut terminal);
        let max_during = crate::alphacode_tui::tui::ui::last_max_scroll();

        // The reveal may slide the transcript up by at most the one row the
        // elastic line claims (the intended pull-to-reveal). It must not jump
        // further, and it must never re-wrap: every transcript row shown
        // during the dwell must be a row that already existed before the
        // reveal (a re-wrap breaks lines at a different column, producing
        // brand-new row strings, which is the full-screen flicker).
        assert!(
            max_during <= max_before + 1,
            "pad={pad}: reveal moved the viewport by more than the elastic \
             row (max {max_before} -> {max_during})"
        );
        let before_rows: Vec<&str> = before.lines().collect();
        let during_rows: Vec<&str> = during.lines().collect();
        // A re-wrap breaks lines at a different column, producing brand-new
        // row strings. Compare the transcript body rows (the "Intro line"
        // filler) as an ordered sequence: they may slide up by the one
        // elastic row, but their content must be byte-identical. Header rows
        // composite with the fixed-position context widget overlay and the
        // bottom rows (idle hint, input, elastic line) legitimately change,
        // so only body rows are compared.
        let body = |rows: &[&str]| -> Vec<String> {
            rows.iter()
                .filter(|row| row.contains("quick brown fox"))
                .map(|row| {
                    // Drop the native scrollbar column: its thumb glyph
                    // legitimately moves with the one-row elastic slide.
                    let mut normalized = row
                        .trim_end()
                        .trim_end_matches(['│', '╷', '╵', '•', '|'])
                        .trim_end()
                        .to_string();
                    // These fixture rows have a known logical end. Keep every
                    // transcript byte through it, then discard only the blank
                    // suffix where the compact session-fact stack may render.
                    // Unlike splitting on arbitrary double spaces, this cannot
                    // hide indentation or spacing changes in transcript text.
                    if let Some(end) = normalized.find("dog.") {
                        normalized.truncate(end + "dog.".len());
                    }
                    normalized
                })
                .collect()
        };
        let body_before = body(&before_rows);
        let body_during = body(&during_rows);
        assert!(
            !body_before.is_empty(),
            "pad={pad}: expected filler body rows in the pre-reveal frame"
        );
        // The intended elastic behavior when the transcript already overflows
        // is a one-row slide: the top body row scrolls out and every other row
        // keeps its exact content. A re-wrap instead rewrites every row. So
        // the dwell body must be a suffix of the pre-reveal body missing at
        // most one leading row.
        let dropped = body_before.len().saturating_sub(body_during.len());
        assert!(
            dropped <= 1 && body_before[dropped..] == body_during[..],
            "pad={pad}: transcript body rows re-wrapped while the overscroll \
             line was revealed (scrollbar/wrap flip):\nbefore:\n{before}\nduring:\n{during}"
        );

        // After the dwell expires the transcript must return to the exact
        // pre-overscroll layout: no latched scrollbar, no residual re-wrap.
        // (The idle status line rotates its own hint content over time, so
        // only the transcript region is compared, plus the scroll extent.)
        app.chat_overscroll_last = None;
        let after = render_and_snap(&app, &mut terminal);
        let max_after = crate::alphacode_tui::tui::ui::last_max_scroll();
        assert_eq!(
            max_before, max_after,
            "pad={pad}: the rebound must restore the pre-overscroll scroll \
             extent (scrollbar/wrap stayed latched)"
        );
        let after_rows: Vec<&str> = after.lines().collect();
        let body_after = body(&after_rows);
        assert_eq!(
            body_before, body_after,
            "pad={pad}: transcript body rows did not return to their \
             pre-overscroll content after the rebound:\nbefore:\n{before}\nafter:\n{after}"
        );
    }
}
