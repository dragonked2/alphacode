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
    let backend = ratatui::backend::TestBackend::new(160, 35);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered = (0..35)
        .map(|y| {
            (0..160)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("starting a replacement server"),
        "{rendered}"
    );
}
