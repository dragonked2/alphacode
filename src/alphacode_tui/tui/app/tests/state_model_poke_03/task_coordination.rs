//! Task coordination regression scenarios.
use super::*;

#[test]
fn test_poke_arms_auto_poke_until_todos_are_done() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Finish the remaining task".to_string(),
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

        assert!(commands::handle_session_command(&mut app, "/poke"));

        assert!(app.auto_poke_incomplete_todos);
        assert!(app.pending_turn);
        assert!(app.display_messages().iter().any(|msg| {
            msg.content
                .contains("1 incomplete todo. We poked the agent")
                && msg.content.contains("/poke off")
        }));
    });
}

#[test]
fn test_poke_status_reports_current_state() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.auto_poke_incomplete_todos = true;
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Finish the remaining task".to_string(),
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

        assert!(commands::handle_session_command(&mut app, "/poke status"));
        assert!(
            app.display_messages()
                .iter()
                .any(|msg| { msg.content.contains("Auto-poke: ON. 1 incomplete todo.") })
        );

        app.auto_poke_incomplete_todos = true;
        app.is_processing = true;
        app.queued_messages.push(commands::build_poke_message(
            &commands::incomplete_poke_todos(&app),
        ));
        app.hidden_queued_system_messages.push(
            "All todos are done. Todo confidence summary:\n- Weighted completion confidence: 80%."
                .to_string(),
        );

        assert!(commands::handle_session_command(&mut app, "/poke status"));
        assert!(app.display_messages().iter().any(|msg| {
            msg.content.contains("Auto-poke: ON. 1 incomplete todo.")
                && msg.content.contains("A follow-up poke is queued.")
                && msg.content.contains("A turn is currently running.")
        }));
    });
}

#[test]
fn test_poke_off_disarms_and_clears_queued_followup() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Keep going".to_string(),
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

        app.auto_poke_incomplete_todos = true;
        app.pending_queued_dispatch = true;
        app.queued_messages.push(commands::build_poke_message(
            &commands::incomplete_poke_todos(&app),
        ));
        app.hidden_queued_system_messages.push(
            "All todos are done. Todo confidence summary:\n- Weighted completion confidence: 80%."
                .to_string(),
        );

        assert!(commands::handle_session_command(&mut app, "/poke off"));

        assert!(!app.auto_poke_incomplete_todos);
        assert!(!app.pending_queued_dispatch);
        assert!(app.queued_messages().is_empty());
        assert!(app.hidden_queued_system_messages.is_empty());
        assert_eq!(app.status_notice(), Some("Poke: OFF".to_string()));
        assert!(app.display_messages().iter().any(|msg| {
            msg.content.contains("Auto-poke disabled.")
                && msg.content.contains("Cleared 2 queued poke follow-ups")
        }));
    });
}

#[test]
fn test_poke_queues_when_turn_is_in_progress() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Finish the remaining task".to_string(),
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

        app.is_processing = true;

        assert!(commands::handle_session_command(&mut app, "/poke"));

        assert!(app.auto_poke_incomplete_todos);
        assert!(app.is_processing);
        assert!(!app.cancel_requested);
        assert!(!app.pending_turn);
        assert_eq!(
            app.status_notice(),
            Some("Poke queued after current turn".to_string())
        );
        assert!(app.queued_messages().is_empty());
        assert!(app.display_messages().iter().any(|msg| {
            msg.content
                .contains("Poke queued. We'll re-check for unfinished todos after this turn")
        }));

        crate::todo::save_todos(
            &app.session.id,
            &[
                crate::todo::TodoItem {
                    group: None,
                    id: "todo-1".to_string(),
                    content: "Finish the remaining task".to_string(),
                    status: "pending".to_string(),
                    priority: "high".to_string(),
                    blocked_by: Vec::new(),
                    assigned_to: None,
                    confidence: None,
                    completion_confidence: None,
                    confidence_history: Vec::new(),
                },
                crate::todo::TodoItem {
                    group: None,
                    id: "todo-2".to_string(),
                    content: "Pick up the newly discovered task".to_string(),
                    status: "pending".to_string(),
                    priority: "medium".to_string(),
                    blocked_by: Vec::new(),
                    assigned_to: None,
                    confidence: None,
                    completion_confidence: None,
                    confidence_history: Vec::new(),
                },
            ],
        )
        .expect("save updated todos");

        local::finish_turn(&mut app);

        assert!(app.pending_queued_dispatch);
        assert_eq!(app.queued_messages().len(), 1);
        assert!(app.queued_messages()[0].contains("You have 2 incomplete todos"));
        assert!(!app.queued_messages()[0].contains("Pick up the newly discovered task"));
        assert!(!app.queued_messages()[0].contains("/poke off"));
    });
}

#[test]
fn test_finish_turn_auto_pokes_again_when_todos_remain() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Keep going".to_string(),
                status: "in_progress".to_string(),
                priority: "high".to_string(),
                blocked_by: Vec::new(),
                assigned_to: None,
                confidence: None,
                completion_confidence: None,
                confidence_history: Vec::new(),
            }],
        )
        .expect("save todos");

        app.auto_poke_incomplete_todos = true;
        app.is_processing = true;
        local::finish_turn(&mut app);

        assert!(app.pending_queued_dispatch);
        assert_eq!(app.queued_messages().len(), 1);
        assert!(app.queued_messages()[0].contains("Continue working, or update the todo tool."));
    });
}

#[test]
fn test_finish_turn_auto_poke_queues_confidence_summary_when_todos_done() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[
                crate::todo::TodoItem {
                    group: None,
                    id: "todo-1".to_string(),
                    content: "Finish risky provider path".to_string(),
                    status: "completed".to_string(),
                    priority: "high".to_string(),
                    blocked_by: Vec::new(),
                    assigned_to: None,
                    confidence: Some(70),
                    completion_confidence: Some(80),
                    confidence_history: Vec::new(),
                },
                crate::todo::TodoItem {
                    group: None,
                    id: "todo-2".to_string(),
                    content: "Document straightforward behavior".to_string(),
                    status: "completed".to_string(),
                    priority: "medium".to_string(),
                    blocked_by: Vec::new(),
                    assigned_to: None,
                    confidence: Some(90),
                    completion_confidence: Some(95),
                    confidence_history: Vec::new(),
                },
            ],
        )
        .expect("save todos");

        app.auto_poke_incomplete_todos = true;
        app.is_processing = true;
        local::finish_turn(&mut app);

        assert!(app.auto_poke_incomplete_todos);
        assert!(app.pending_queued_dispatch);
        assert_eq!(app.queued_messages.len(), 1);
        let summary = app.queued_messages[0].clone();
        let summary = &summary;
        assert!(commands::is_poke_message(summary));
        assert!(commands::is_todo_confidence_summary_message(summary));
        assert!(summary.starts_with(crate::todo::TODO_COMPLETION_CONTINUATION_MESSAGE));
        // Wording tracks TODO_COMPLETION_CONTINUATION_MESSAGE, which now says
        // "Completion confidence needs review". The invariant this protects is
        // that the gate names the assessment it is asking to update.
        assert!(summary.to_ascii_lowercase().contains("completion confidence"));
        // The continuation self-identifies as an automated gate so the model
        // does not mistake it for a user message, but never discloses the
        // numeric threshold.
        assert!(summary.contains("automated todo completion gate"));
        assert!(!summary.to_ascii_lowercase().contains("threshold"));
        // The model is told exactly which completed todos to recheck.
        assert!(summary.contains("Finish risky provider path"));
        assert!(summary.contains("Document straightforward behavior"));
        assert!(
            app.display_messages()
                .iter()
                .any(|msg| msg.content.contains("Double-checking confidence"))
        );

        // Dispatching the follow-up does not disarm the gate. If the model
        // finishes another turn without improving completion confidence, the
        // same validation follow-up is queued again.
        app.queued_messages.clear();
        app.pending_queued_dispatch = false;
        app.is_processing = true;
        local::finish_turn(&mut app);
        assert!(app.auto_poke_incomplete_todos);
        assert!(app.pending_queued_dispatch);
        assert_eq!(app.queued_messages.len(), 1);

        // Once the model records sufficient completion confidence through the
        // todo tool, the next completion check passes and disarms auto-poke.
        let mut validated = crate::todo::load_todos(&app.session.id).expect("load todos");
        for todo in &mut validated {
            todo.completion_confidence = Some(100);
            todo.confidence_history = match todo.id.as_str() {
                "todo-1" => vec![70, 80, 90, 100],
                _ => vec![90, 100],
            };
        }
        crate::todo::save_todos(&app.session.id, &validated).expect("save validated todos");
        app.queued_messages.clear();
        app.pending_queued_dispatch = false;
        app.is_processing = true;
        local::finish_turn(&mut app);
        assert!(!app.auto_poke_incomplete_todos);
        assert!(!app.pending_queued_dispatch);
        assert!(app.queued_messages.is_empty());
        assert!(app.hidden_queued_system_messages.is_empty());
        assert!(app.display_messages().iter().any(|msg| {
            msg.content
                .contains("All todos done. Completion confidence: 100%.")
        }));
    });
}

#[test]
fn test_todo_completion_gate_detects_abrupt_confidence_increase() {
    let summary = commands::todo_confidence_summary(&[crate::todo::TodoItem {
        status: "completed".to_string(),
        priority: "high".to_string(),
        confidence: Some(0),
        completion_confidence: Some(100),
        confidence_history: vec![0, 100],
        ..Default::default()
    }]);

    assert_eq!(summary.completion_average, Some(100));
    assert!(!summary.completion_confidence_needs_validation);
    assert!(summary.confidence_spike_detected);
    assert!(summary.needs_more_work);
}

#[test]
fn test_todo_completion_gate_allows_evidence_backed_confidence_steps() {
    let summary = commands::todo_confidence_summary(&[crate::todo::TodoItem {
        status: "completed".to_string(),
        priority: "high".to_string(),
        confidence: Some(100),
        completion_confidence: Some(100),
        confidence_history: vec![70, 80, 90, 100],
        ..Default::default()
    }]);

    assert_eq!(summary.completion_average, Some(100));
    assert!(!summary.completion_confidence_needs_validation);
    assert!(!summary.confidence_spike_detected);
    assert!(!summary.needs_more_work);
}

#[test]
fn test_todo_confidence_summary_hidden_queue_is_not_user_prompt() {
    let summary =
        "All todos are done. Todo confidence summary:\n- Weighted completion confidence: 94%."
            .to_string();

    let (user_messages, reminder, display_system_messages) =
        helpers::partition_queued_messages(Vec::new(), vec![summary.clone()]);

    assert!(user_messages.is_empty());
    assert!(display_system_messages.is_empty());
    assert_eq!(reminder.as_deref(), Some(summary.as_str()));
}

#[test]
fn test_finish_turn_without_auto_poke_does_not_queue_confidence_summary() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Done without poke".to_string(),
                status: "completed".to_string(),
                priority: "high".to_string(),
                blocked_by: Vec::new(),
                assigned_to: None,
                confidence: Some(90),
                completion_confidence: Some(90),
                confidence_history: Vec::new(),
            }],
        )
        .expect("save todos");

        app.auto_poke_incomplete_todos = false;
        app.is_processing = true;
        local::finish_turn(&mut app);

        assert!(!app.pending_queued_dispatch);
        assert!(app.queued_messages().is_empty());
        assert!(
            !app.display_messages()
                .iter()
                .any(|msg| msg.content.contains("confidence summary"))
        );
    });
}

#[test]
fn test_finish_turn_auto_poke_preserves_visible_turn_started() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                group: None,
                id: "todo-1".to_string(),
                content: "Keep going".to_string(),
                status: "in_progress".to_string(),
                priority: "high".to_string(),
                blocked_by: Vec::new(),
                assigned_to: None,
                confidence: None,
                completion_confidence: None,
                confidence_history: Vec::new(),
            }],
        )
        .expect("save todos");

        let started = Instant::now() - Duration::from_secs(45);
        app.auto_poke_incomplete_todos = true;
        app.is_processing = true;
        app.visible_turn_started = Some(started);

        local::finish_turn(&mut app);

        assert_eq!(app.visible_turn_started, Some(started));
        assert!(app.pending_queued_dispatch);
    });
}

#[test]
fn test_auto_poke_budget_resets_when_the_agent_completes_todos() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        let todos = |statuses: &[(&str, &str)]| -> Vec<crate::todo::TodoItem> {
            statuses
                .iter()
                .map(|(id, status)| crate::todo::TodoItem {
                    id: (*id).to_string(),
                    content: format!("Task {id}"),
                    status: (*status).to_string(),
                    priority: "medium".to_string(),
                    ..Default::default()
                })
                .collect()
        };
        crate::todo::save_todos(
            &app.session.id,
            &todos(&[
                ("todo-1", "pending"),
                ("todo-2", "pending"),
                ("todo-3", "pending"),
            ]),
        )
        .expect("save todos");

        app.auto_poke_incomplete_todos = true;

        // Two pokes that end without any todo completing consume the budget.
        assert!(app.schedule_auto_poke_followup_if_needed());
        assert_eq!(app.auto_poke_incomplete_attempts, 1);
        app.queued_messages.clear();
        app.pending_queued_dispatch = false;
        assert!(app.schedule_auto_poke_followup_if_needed());
        assert_eq!(app.auto_poke_incomplete_attempts, 2);
        app.queued_messages.clear();
        app.pending_queued_dispatch = false;

        // The agent completes one todo: that is progress, so the budget must
        // restart instead of abandoning the remaining two at the next poke.
        crate::todo::save_todos(
            &app.session.id,
            &todos(&[
                ("todo-1", "completed"),
                ("todo-2", "pending"),
                ("todo-3", "pending"),
            ]),
        )
        .expect("save progress");

        assert!(
            app.schedule_auto_poke_followup_if_needed(),
            "a poke that follows real progress must not be refused"
        );
        assert_eq!(app.auto_poke_incomplete_attempts, 1);
        assert!(app.auto_poke_incomplete_todos);
        assert!(
            app.queued_messages[0].contains("2 incomplete todos"),
            "the follow-up should be about the remaining todos: {:?}",
            app.queued_messages
        );
    });
}

#[test]
fn test_auto_poke_stops_after_consecutive_no_progress_pokes() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                id: "todo-1".to_string(),
                content: "Stalled task".to_string(),
                status: "pending".to_string(),
                priority: "high".to_string(),
                ..Default::default()
            }],
        )
        .expect("save todos");

        app.auto_poke_incomplete_todos = true;

        for attempt in 1..=App::MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS {
            assert!(
                app.schedule_auto_poke_followup_if_needed(),
                "no-progress poke {attempt} should still be scheduled"
            );
            assert_eq!(app.auto_poke_incomplete_attempts, attempt);
            // Simulate the poke turn running and ending with no todo progress.
            app.queued_messages.clear();
            app.pending_queued_dispatch = false;
        }

        assert!(
            !app.schedule_auto_poke_followup_if_needed(),
            "a stalled agent must stop being poked"
        );
        assert!(!app.auto_poke_incomplete_todos);
        assert_eq!(app.auto_poke_incomplete_attempts, 0);
        assert!(app.auto_poke_last_incomplete_ids.is_empty());
        assert!(app.queued_messages.is_empty());
        let stop_notice = app
            .display_messages()
            .iter()
            .find(|msg| msg.content.contains("Stopped poking"))
            .expect("stop notice should be shown")
            .content
            .clone();
        assert!(
            stop_notice.contains("no todo progress"),
            "the stop notice should say why poking stopped: {stop_notice}"
        );
        assert!(
            stop_notice.contains("Send /poke to resume"),
            "the stop notice should explain how to resume: {stop_notice}"
        );
        assert!(
            !stop_notice.contains("/poke off to disable"),
            "a self-disarming stop must not tell the user to disable poking"
        );
    });
}
