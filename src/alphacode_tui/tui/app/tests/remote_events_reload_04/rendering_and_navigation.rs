//! Rendering and navigation regression scenarios.
use super::*;

#[test]
fn replacement_server_status_renders_in_the_terminal_buffer() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_test_app();
    let state = remote::RemoteRunState {
        reconnect_attempts: 2,
        ..Default::default()
    };
    let message = remote::reconnect_status_message(
        &app,
        &state,
        "server unavailable; starting a replacement server",
    );
    app.push_display_message(DisplayMessage::system(message));
    // 200 columns leaves the chat area wide enough for the full status even
    // with the pinned Session panel widened on a wide terminal (the panel now
    // grows past 40 columns out of genuinely spare room); at 160 the panel eats
    // into the chat and the phrase's last word clips.
    let backend = ratatui::backend::TestBackend::new(200, 35);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered = (0..35)
        .map(|y| {
            (0..200)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    // The status is rendered into a chat column whose width depends on layout
    // (the pinned Session panel widens on wide terminals), so the phrase may
    // wrap across lines. Assert on the flattened buffer so the check proves the
    // text is on screen without pinning an incidental wrap point.
    let flattened = rendered.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flattened.contains("starting a replacement server"),
        "{rendered}"
    );
}
