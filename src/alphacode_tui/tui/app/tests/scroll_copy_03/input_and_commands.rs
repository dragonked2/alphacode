//! Input and commands regression scenarios.
use super::*;

/// Regression for issue #404: the scroll-driven full repaint must re-emit
/// every cell purely through ratatui's diff, without a backend clear. This
/// re-renders an identical frame after mutating the backend out-of-band; only
/// a diff that re-emits all cells can repair the artifact, and no
/// `terminal.clear()` / `Backend::clear` call is involved.
///
/// Renders a fixed closure (not the full app UI) so process-wide globals
/// mutated by parallel tests cannot change the frame between draws. The app
/// wiring for this path is covered by
/// `scroll_arms_force_full_repaint_to_clear_wide_grapheme_ghosts` and
/// `full_frame_invalidation_routes_hard_clear_over_soft_repaint`.
#[test]
fn soft_full_repaint_re_emits_all_cells_without_backend_clear() {
    let backend = ratatui::backend::TestBackend::new(60, 12);
    let mut terminal = ratatui::Terminal::new(backend).expect("failed to create test terminal");
    let render = |f: &mut ratatui::Frame| {
        let area = f.area();
        for y in 0..area.height {
            f.render_widget(
                ratatui::widgets::Paragraph::new(format!("stable line {y:02} with emoji ✅")),
                ratatui::layout::Rect::new(0, y, area.width, 1),
            );
        }
    };

    terminal.draw(render).expect("initial draw");
    let clean = buffer_to_text(&terminal);
    assert!(clean.contains("stable line 00"), "sanity: content rendered");

    // Simulate stale screen content (e.g. a wide-grapheme ghost) directly in
    // the backend, invisible to ratatui's buffers. Keep the artifact on
    // single-width cells: ratatui's diff intentionally skips the trailing cell
    // of a standard wide grapheme (re-printing the wide char covers it on real
    // terminals), and TestBackend does not emulate that coverage.
    let ghost = ratatui::buffer::Buffer::with_lines(["ZZZZZZZZZZZZZZZZZZZZZZZZZZ"]);
    let width = terminal.backend().buffer().area.width;
    let updates = ghost
        .content()
        .iter()
        .enumerate()
        .map(|(idx, cell)| ((idx as u16) % width, (idx as u16) / width, cell));
    terminal
        .backend_mut()
        .draw(updates)
        .expect("inject backend artifact");

    // An ordinary diffed redraw of the identical frame emits nothing and
    // leaves the artifact behind.
    terminal
        .draw(render)
        .expect("normal redraw after backend mutation");
    assert!(
        buffer_to_text(&terminal).contains("ZZZZ"),
        "plain diff of an identical frame should not repaint the artifact"
    );

    // The soft repaint invalidates ratatui's previous buffer so the next diff
    // re-emits every cell. No Backend::clear / ED2 escape is issued.
    crate::alphacode_tui::tui::app::run_shell::invalidate_previous_terminal_buffer(&mut terminal);
    terminal.draw(render).expect("soft full repaint");
    let repaired = buffer_to_text(&terminal);
    assert_eq!(
        repaired, clean,
        "soft full repaint must restore the frame by re-emitting every cell"
    );
}

#[test]
fn test_fast_flick_enqueues_more_lines_than_a_slow_notch() {
    use std::time::Duration;
    // "Scroll power": the lines committed per wheel notch scale with flick speed
    // (shorter inter-event gap => bigger multiplier => more lines), capped so the
    // hardest flick stays controllable. Shared by the chat and /resume preview.
    let fast = App::scroll_intent_lines(App::scroll_acceleration_multiplier(
        Duration::from_millis(10),
    ));
    let slow = App::scroll_intent_lines(App::scroll_acceleration_multiplier(
        Duration::from_millis(400),
    ));
    assert!(
        fast > slow,
        "a fast flick commits more lines than a slow notch ({fast} > {slow})"
    );
    assert_eq!(slow, 1, "a deliberate notch uses the base intent");
    // Even a maximum-velocity multiplier stays within the controllable cap.
    assert!(App::scroll_intent_lines(8) <= 3, "intent is capped");
}

#[test]
fn test_momentum_drain_decelerates_to_one_line() {
    // The drain rate eases out: a large queue glides several lines per frame,
    // decelerating to a single line as it empties (natural momentum decay).
    let mut app = create_test_app();
    app.mouse_scroll_queue = 40;
    let big = app.mouse_scroll_drain_amount();
    app.mouse_scroll_queue = 4;
    let small = app.mouse_scroll_drain_amount();
    app.mouse_scroll_queue = 1;
    let tail = app.mouse_scroll_drain_amount();
    app.mouse_scroll_queue = 0;
    let empty = app.mouse_scroll_drain_amount();

    assert!(
        big > small,
        "large momentum should drain faster ({big} > {small})"
    );
    assert_eq!(tail, 1, "the last line should drain one at a time");
    let _ = empty;
}

/// Opening the slash-command palette must not move anything already on
/// screen: the palette renders as an overlay (over blank rows, the pinned
/// footer, or the transcript tail), never by reserving layout height.
/// Regression for the "/ makes the whole screen jump 8 rows" report.
#[test]
fn command_palette_open_does_not_move_existing_rows() {
    let _render_lock = scroll_render_test_lock();

    // Case 1: mostly-empty session (packed layout, free space below input).
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 0, 4);
    let before = render_and_snap(&app, &mut terminal);
    app.input = "/".to_string();
    app.cursor_pos = 1;
    let after = render_and_snap(&app, &mut terminal);
    let before_rows: Vec<&str> = before.lines().collect();
    let after_rows: Vec<&str> = after.lines().collect();
    // No row may relocate: any before-row content still visible after opening
    // the palette must be at the exact same y. In-place content changes (the
    // input row gaining "/", the idle footer hint shortening, palette rows
    // covering blank space) are fine; vertical motion is the regression.
    for (y, row) in before_rows.iter().enumerate() {
        if row.trim().is_empty() {
            continue;
        }
        if after_rows.get(y).copied() == Some(*row) {
            continue;
        }
        if let Some(new_y) = after_rows.iter().position(|now| now == row) {
            panic!(
                "row moved from y={y} to y={new_y} when opening the palette:\n{row:?}\n\nbefore:\n{before}\nafter:\n{after}"
            );
        }
    }
    // The palette can render bare (legacy) or inside a bordered menu frame,
    // so strip leading frame/selection glyphs before matching a command token.
    // Matching on the raw start would silently stop seeing the palette the
    // moment it gained a border.
    let palette_rows = after_rows
        .iter()
        .filter(|row| {
            let t = row
                .trim_start_matches(|c: char| c.is_whitespace() || "│▸|".contains(c));
            t.starts_with('/') && t.contains("  ")
        })
        .count();
    assert!(
        palette_rows >= 2,
        "palette should be visible as overlay rows:\n{after}"
    );

    // Case 2: overflowing transcript (scrolling layout). The transcript must
    // not shift up: the messages area keeps its height and the palette covers
    // the bottom rows instead.
    let (mut app, mut terminal) = create_scroll_test_app(100, 30, 0, 60);
    let before = render_and_snap(&app, &mut terminal);
    app.input = "/".to_string();
    app.cursor_pos = 1;
    let after = render_and_snap(&app, &mut terminal);
    let before_rows: Vec<&str> = before.lines().collect();
    let after_rows: Vec<&str> = after.lines().collect();
    // Sample transcript rows near the top of the viewport: they must be at the
    // exact same y after opening the palette.
    let mut checked = 0;
    for (y, row) in before_rows.iter().enumerate().take(10) {
        if row.trim().is_empty() {
            continue;
        }
        let now = after_rows.get(y).copied().unwrap_or("");
        assert_eq!(
            now, *row,
            "transcript row {y} moved when opening the palette on a full screen"
        );
        checked += 1;
    }
    assert!(
        checked >= 3,
        "expected transcript rows to sample:\n{before}"
    );
}

#[test]
fn fullscreen_clear_does_not_query_cursor_and_repaints() {
    use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
    use ratatui::buffer::Cell;
    use ratatui::layout::{Position, Size};
    use std::io;

    struct CursorTimeoutBackend(TestBackend);
    impl Backend for CursorTimeoutBackend {
        type Error = io::Error;
        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where I: Iterator<Item = (u16, u16, &'a Cell)> { self.0.draw(content).map_err(|never| match never {}) }
        fn hide_cursor(&mut self) -> io::Result<()> { self.0.hide_cursor().map_err(|never| match never {}) }
        fn show_cursor(&mut self) -> io::Result<()> { self.0.show_cursor().map_err(|never| match never {}) }
        fn get_cursor_position(&mut self) -> io::Result<Position> {
            Err(io::Error::new(io::ErrorKind::TimedOut, "cursor position timed out"))
        }
        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            self.0.set_cursor_position(position).map_err(|never| match never {})
        }
        fn clear(&mut self) -> io::Result<()> { self.0.clear().map_err(|never| match never {}) }
        fn clear_region(&mut self, kind: ClearType) -> io::Result<()> { self.0.clear_region(kind).map_err(|never| match never {}) }
        fn size(&self) -> io::Result<Size> { self.0.size().map_err(|never| match never {}) }
        fn window_size(&mut self) -> io::Result<WindowSize> { self.0.window_size().map_err(|never| match never {}) }
        fn flush(&mut self) -> io::Result<()> { self.0.flush().map_err(|never| match never {}) }
    }

    let mut terminal = ratatui::Terminal::new(CursorTimeoutBackend(TestBackend::new(20, 3)))
        .expect("create fullscreen terminal");
    let render = |frame: &mut ratatui::Frame| {
        frame.render_widget(ratatui::widgets::Paragraph::new("connection restored"), frame.area());
    };
    terminal.draw(render).expect("initial frame");
    crate::alphacode_tui::tui::app::run_shell::clear_fullscreen_terminal(&mut terminal)
        .expect("clear must not query cursor position");
    terminal.draw(render).expect("repaint after clear");
    assert_eq!(terminal.backend().0.buffer().cell((0, 0)).unwrap().symbol(), "c");
}
