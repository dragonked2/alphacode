//! Session lifecycle regression scenarios.
use super::*;

#[test]
fn test_autoreview_command_toggles_session_preference() {
    let mut app = create_test_app();

    assert!(commands::handle_session_command(&mut app, "/autoreview on"));
    assert_eq!(app.session.autoreview_enabled, Some(true));
    assert!(app.autoreview_enabled);

    assert!(commands::handle_session_command(
        &mut app,
        "/autoreview off"
    ));
    assert_eq!(app.session.autoreview_enabled, Some(false));
    assert!(!app.autoreview_enabled);
}

#[test]
fn test_autojudge_command_toggles_session_preference() {
    let mut app = create_test_app();

    assert!(commands::handle_session_command(&mut app, "/autojudge on"));
    assert_eq!(app.session.autojudge_enabled, Some(true));
    assert!(app.autojudge_enabled);

    assert!(commands::handle_session_command(&mut app, "/autojudge off"));
    assert_eq!(app.session.autojudge_enabled, Some(false));
    assert!(!app.autojudge_enabled);
}

#[test]
fn test_transcript_path_command_reports_current_session_file() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        let expected = crate::session::session_path(&app.session.id).expect("session path");

        assert!(commands::handle_session_command(
            &mut app,
            "/transcript path"
        ));

        assert!(app.display_messages().iter().any(|msg| {
            msg.content.contains("Transcript file:")
                && msg.content.contains(&expected.display().to_string())
        }));
    });
}

#[test]
fn test_overnight_start_queues_remote_turn_without_stuck_sending() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        assert!(commands::handle_session_command(
            &mut app,
            "/overnight 1m hi"
        ));

        assert!(
            !app.pending_turn,
            "remote overnight should not set local pending_turn"
        );
        assert!(
            !app.is_processing,
            "remote overnight should not get stuck in local Sending"
        );
        assert_eq!(app.queued_messages.len(), 1);
        assert!(app.queued_messages[0].contains("visible Overnight Coordinator"));
    });
}

#[test]
fn auto_poke_waits_for_requested_user_input_and_resumes_after_reply() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                id: "scope".into(),
                content: "Resolve policy scope".into(),
                status: "pending".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        app.auto_poke_incomplete_todos = true;
        let mut answer = DisplayMessage::system("What’s your website URL and scope?");
        answer.role = "assistant".into();
        app.display_messages.push(answer);
        assert!(!app.schedule_auto_poke_followup_if_needed());
        assert!(app.queued_messages.is_empty());
        assert!(app.auto_poke_incomplete_todos);

        let mut reply = DisplayMessage::system("Here is the policy text.");
        reply.role = "user".into();
        app.display_messages.push(reply);
        assert!(app.schedule_auto_poke_followup_if_needed());
    });
}
