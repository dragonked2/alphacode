//! Task coordination regression scenarios.
use super::*;

#[test]
fn auto_poke_starts_enabled_by_default() {
    with_temp_alphacode_home(|| {
        let app = create_test_app();
        assert!(
            app.auto_poke_incomplete_todos,
            "auto-poke is on by default; features.auto_poke = false or /poke off disables it"
        );
    });
}

#[test]
fn test_ctrl_p_toggles_auto_poke_locally() {
    let mut app = create_test_app();
    app.auto_poke_incomplete_todos = true;

    app.handle_key(KeyCode::Char('p'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(!app.auto_poke_incomplete_todos);
    assert_eq!(app.status_notice(), Some("Poke: OFF".to_string()));

    app.handle_key(KeyCode::Char('p'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(app.auto_poke_incomplete_todos);
    assert_eq!(app.status_notice(), Some("Poke: ON".to_string()));
    assert!(app.display_messages().iter().any(|msg| {
        msg.content
            .contains("Auto-poke enabled. Nothing unfinished right now")
    }));
}

#[test]
fn test_escape_interrupt_disables_auto_poke_while_processing() {
    let mut app = create_test_app();
    app.is_processing = true;
    app.auto_poke_incomplete_todos = true;
    app.queued_messages
        .push(commands::build_poke_message(&[
            crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "keep going".to_string(),
                status: "pending".to_string(),
                priority: "high".to_string(),
                blocked_by: Vec::new(),
                assigned_to: None,
                confidence: None,
                completion_confidence: None,
                confidence_history: Vec::new(),
            },
        ]));

    app.handle_key(KeyCode::Esc, KeyModifiers::empty()).unwrap();

    assert!(app.cancel_requested);
    assert!(!app.auto_poke_incomplete_todos);
    assert!(app.queued_messages.is_empty());
    assert_eq!(
        app.status_notice(),
        Some("Interrupting... Auto-poke OFF".to_string())
    );
}

#[test]
fn test_interleave_submission_preserves_pending_images() {
    let mut app = create_test_app();
    app.is_processing = true;
    app.input = "[image 1] describe this".to_string();
    app.cursor_pos = app.input.len();
    let images = vec![("image/png".to_string(), "ZmFrZQ==".to_string())];
    app.pending_images = images.clone();

    assert!(input::handle_enter(&mut app));

    assert_eq!(app.interleave_message.as_deref(), Some("[image 1] describe this"));
    assert_eq!(app.interleave_images, images);
    assert!(app.pending_images.is_empty());
}
