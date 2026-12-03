//! Session lifecycle regression scenarios.
use super::*;

#[test]
fn test_remote_super_backspace_deletes_previous_word() {
    let mut app = create_test_app();
    app.set_input_for_test("hello world again");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
        .unwrap();
    rt.block_on(app.handle_remote_key(KeyCode::Backspace, KeyModifiers::SUPER, &mut remote))
        .unwrap();

    assert_eq!(app.input(), "hello again");
    assert_eq!(app.cursor_pos(), "hello ".len());
}

#[test]
fn test_create_transfer_session_from_parent_copies_todos_and_uses_compacted_context_only() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.session.working_dir = Some("/tmp".to_string());
        app.session.model = Some("test-model".to_string());
        app.session.provider_key = Some("test-provider".to_string());
        app.session.messages.push(crate::session::StoredMessage {
            id: "msg-1".to_string(),
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: "full transcript should not be copied".to_string(),
                cache_control: None,
            }],
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        });
        let transfer_compaction = crate::session::StoredCompactionState {
            summary_text: "Compacted handoff summary".to_string(),
            openai_encrypted_content: None,
            covers_up_to_turn: 1,
            original_turn_count: 1,
            compacted_count: 0,
        };
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Carry this forward".to_string(),
                status: "pending".to_string(),
                priority: "high".to_string(),
                blocked_by: Vec::new(),
                assigned_to: None,
                confidence: None,
                completion_confidence: None,
                confidence_history: Vec::new(),
            }],
        )
        .expect("save todos");
        crate::todo::save_goals(
            &app.session.id,
            &[crate::todo::TodoGoal {
                group: None,
                closed_feedback_loop: Some(75),
                closed_feedback_loop_history: Vec::new(),
                feedback_loop: None,
                end_to_end_ownership: None,
                end_to_end_ownership_history: Vec::new(),
            }],
        )
        .expect("save goals");
        crate::todo::save_plan(
            &app.session.id,
            &crate::todo::TodoPlan {
                user_intention: Some("carry the plan forward".to_string()),
                understands_user_intent: None,
                understands_user_intent_history: Vec::new(),
            },
        )
        .expect("save plan");

        let (child_id, _) = commands::create_transfer_session_from_parent(
            &app.session.id,
            &app.session,
            Some(transfer_compaction.clone()),
        )
        .expect("create transfer session");
        let child = crate::session::Session::load(&child_id).expect("load child session");
        let child_todos = crate::todo::load_todos(&child_id).expect("load child todos");

        assert_eq!(child.parent_id.as_deref(), Some(app.session.id.as_str()));
        assert!(child.messages.is_empty());
        assert_eq!(child.compaction, Some(transfer_compaction));
        assert_eq!(child.model.as_deref(), Some("test-model"));
        assert_eq!(child.provider_key.as_deref(), Some("test-provider"));
        assert_eq!(child.working_dir.as_deref(), Some("/tmp"));
        assert_eq!(child_todos.len(), 1);
        assert_eq!(child_todos[0].content, "Carry this forward");
        // The fork copy must carry the full todo state, not just the list:
        // goals and plan ride along via the shared lifecycle helper.
        let child_goals = crate::todo::load_goals(&child_id).expect("load child goals");
        assert_eq!(child_goals.len(), 1);
        assert_eq!(child_goals[0].closed_feedback_loop, Some(75));
        let child_plan = crate::todo::load_plan(&child_id).expect("load child plan");
        assert_eq!(
            child_plan.user_intention.as_deref(),
            Some("carry the plan forward")
        );
    });
}
