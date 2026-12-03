//! Model selection regression scenarios.
use super::*;

#[test]
fn test_help_topic_shows_provider_test_coverage_command_details() {
    let mut app = create_test_app();
    app.input = "/help provider-test-coverage".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/provider-test-coverage"));
    assert!(msg.content.contains("live verification evidence"));
    assert!(msg.content.contains("readiness gaps"));
}

#[test]
fn slash_provider_test_coverage_without_args_shows_cli_style_summary() {
    let mut app = create_test_app();
    app.input = "/provider-test-coverage".to_string();
    app.submit_input();

    assert!(app.model_status_scroll.is_some());
    assert!(
        app.model_status_content
            .starts_with("Live provider/model E2E coverage"),
        "unexpected content: {}",
        app.model_status_content
    );
    assert!(
        app.model_status_content.contains("Coverage:")
            || app
                .model_status_content
                .contains("Status: no verification ledger found"),
        "unexpected content: {}",
        app.model_status_content
    );
}

#[test]
fn slash_provider_test_coverage_with_args_shows_provider_detail() {
    let mut app = create_test_app();
    app.input = "/provider-test-coverage fpt FPT.AI-KIE-v1.7".to_string();
    app.submit_input();

    assert!(app.model_status_scroll.is_some());
    assert!(
        app.model_status_content
            .starts_with("# Provider test coverage")
    );
    assert!(app.model_status_content.contains("Provider: fpt"));
    assert!(app.model_status_content.contains("Model: FPT.AI-KIE-v1.7"));
}

#[test]
fn slash_provider_test_coverage_overlay_scrolls_with_mouse_wheel() {
    let mut app = create_test_app();
    app.input = "/provider-test-coverage".to_string();
    app.submit_input();

    assert_eq!(app.model_status_scroll, Some(0));

    let scroll_only = app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
        crossterm::event::MouseEventKind::ScrollDown,
        10,
        10,
        crossterm::event::KeyModifiers::empty(),
    ));
    assert!(scroll_only);
    assert!(app.model_status_scroll.unwrap_or(0) > 0);

    let before = app.model_status_scroll.unwrap_or(0);
    let scroll_only = app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
        crossterm::event::MouseEventKind::ScrollUp,
        10,
        10,
        crossterm::event::KeyModifiers::empty(),
    ));
    assert!(scroll_only);
    assert!(app.model_status_scroll.unwrap_or(usize::MAX) < before);
}
