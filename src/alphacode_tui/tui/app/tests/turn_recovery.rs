#[test]
fn interrupted_response_preserves_completed_history_without_orphans() {
    let mut app = create_fast_test_app();
    app.session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "completed-read".into(),
            name: "read".into(),
            input: serde_json::json!({"path":"example.txt"}),
            thought_signature: None,
        }],
    );
    app.session.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "completed-read".into(),
            content: "completed output".into(),
            is_error: None,
        }],
    );
    let prefix = serde_json::to_vec(&app.session.messages).unwrap();
    let count = app.session.messages.len();
    app.streaming_tool_calls.push(crate::message::ToolCall {
        id: "unfinished".into(),
        name: "write".into(),
        input: serde_json::Value::Null,
        intent: None,
        thought_signature: None,
    });
    app.append_streaming_text("Partial answer");
    app.preserve_interrupted_response("Partial answer", "", "fast-stub", false)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&app.session.messages[..count]).unwrap(),
        prefix
    );
    assert!(app.streaming_tool_calls.is_empty());
    assert_eq!(app.repair_missing_tool_outputs(), 0);
    assert!(matches!(&app.session.messages.last().unwrap().content[..],
        [ContentBlock::Text { text, .. }] if text == "Partial answer"));
    app.prepare_partial_response_resume(1, 10, "connection reset").unwrap();
    assert_eq!(app.repair_missing_tool_outputs(), 0);
    let ProcessingStatus::WaitingForNetwork { listener } = &app.status else {
        panic!("missing retry status")
    };
    assert_eq!(
        listener,
        "resuming partial response - attempt 1, expected wait 10s; session saved; Esc to stop"
    );
}

#[test]
fn provider_busy_wait_accepts_one_hour_cooldown() {
    assert_eq!(App::provider_busy_backoff(0, Some(3600)), Some(Duration::from_secs(3600)));
}

#[test]
fn interrupted_tool_only_response_never_commits_unexecuted_calls() {
    let mut app = create_fast_test_app();
    let before = serde_json::to_vec(&app.session.messages).unwrap();
    app.streaming_tool_calls.push(crate::message::ToolCall {
        id: "unfinished".into(),
        name: "write".into(),
        input: serde_json::Value::Null,
        intent: None,
        thought_signature: None,
    });
    app.preserve_interrupted_response("", "", "fast-stub", false)
        .unwrap();
    assert_eq!(serde_json::to_vec(&app.session.messages).unwrap(), before);
    assert_eq!(app.repair_missing_tool_outputs(), 0);
}

#[test]
fn malformed_tool_resume_adds_corrective_cue_without_partial_text() {
    let mut app = create_fast_test_app();
    app.session.add_message(Role::User, vec![ContentBlock::Text {
        text: "Write the file".into(), cache_control: None,
    }]);
    let before = app.session.messages.len();
    app.prepare_partial_response_resume(1, 10,
        "Invalid provider stream: tool arguments must contain a complete JSON object"
    ).unwrap();
    assert_eq!(app.session.messages.len(), before + 1);
    let reminder = app.session.messages.last().unwrap();
    assert_eq!(reminder.role, Role::User);
    assert!(matches!(&reminder.content[..], [ContentBlock::Text { text, .. }]
        if text.contains("Reissue the needed call with a complete JSON object")
            && text.contains("Split large payloads into smaller calls")));
    app.prepare_partial_response_resume(2, 10,
        "Invalid provider stream: tool arguments must contain a complete JSON object"
    ).unwrap();
    assert_eq!(app.session.messages.len(), before + 1, "do not accumulate identical corrective cues");
    assert_eq!(app.repair_missing_tool_outputs(), 0);
}

#[test]
fn interrupted_tool_batch_records_outcomes_before_returning() {
    let mut app = create_fast_test_app();
    let tools: Vec<_> = ["current", "pending"]
        .into_iter()
        .map(|id| crate::message::ToolCall {
            id: id.into(),
            name: "write".into(),
            input: serde_json::json!({}),
            intent: None,
            thought_signature: None,
        })
        .collect();
    app.session.add_message(
        Role::Assistant,
        tools
            .iter()
            .map(|tool| ContentBlock::ToolUse {
                id: tool.id.clone(),
                name: tool.name.clone(),
                input: tool.input.clone(),
                thought_signature: None,
            })
            .collect(),
    );
    app.record_interrupted_tool_outputs(&tools[0], &tools[1..], &Default::default())
        .unwrap();
    assert_eq!(app.repair_missing_tool_outputs(), 0);
    let current = &app.session.messages[app.session.messages.len() - 2].content;
    let pending = &app.session.messages.last().unwrap().content;
    assert!(
        matches!(&current[..], [ContentBlock::ToolResult { content, .. }] if content.contains("outcome may be partial"))
    );
    assert!(
        matches!(&pending[..], [ContentBlock::ToolResult { content, .. }] if content.contains("before execution"))
    );
}

#[test]
fn interrupted_batch_keeps_already_completed_provider_results() {
    let mut app = create_fast_test_app();
    let tool = crate::message::ToolCall {
        id: "completed".into(),
        name: "read".into(),
        input: serde_json::json!({}),
        intent: None,
        thought_signature: None,
    };
    let completed =
        std::collections::HashMap::from([("completed".into(), ("original output".into(), false))]);
    app.record_interrupted_tool_outputs(&tool, &[], &completed)
        .unwrap();
    assert!(matches!(&app.session.messages.last().unwrap().content[..],
        [ContentBlock::ToolResult { content, is_error: Some(false), .. }] if content == "original output"));
}

// The fixed viewport exercises the real interactive loop without querying a
// terminal's dimensions. Input is queued through the production event stream.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
#[allow(clippy::await_holding_lock)] // Isolate process-wide fixture configuration.
async fn recorded_interruption_fixtures_complete_in_interactive_loop() {
    let _env_lock = crate::storage::lock_test_env();
    ensure_test_alphacode_home_if_unset();
    use crate::alphacode_app_core::agent::recovery_fixtures::{FixtureProvider, fixtures};
    for case in fixtures() {
        let provider = Arc::new(FixtureProvider::new(&case));
        let mut app = App::new_for_test_harness(provider.clone(), crate::tool::Registry::empty());
        if case["name"] == "reset_after_tools" {
            app.session.add_message(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "completed-fixture-call".into(),
                    name: "read".into(),
                    input: serde_json::json!({"path":"fixture.txt"}),
                    thought_signature: None,
                }],
            );
            app.session.add_message(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "completed-fixture-call".into(),
                    content: "completed fixture output".into(),
                    is_error: None,
                }],
            );
        }
        app.session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: "Write a brief fixture response".into(),
                cache_control: None,
            }],
        );
        let backend = ratatui::backend::CrosstermBackend::new(std::io::stdout());
        let mut terminal = ratatui::Terminal::with_options(
            backend,
            ratatui::TerminalOptions {
                viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 24)),
            },
        )
        .unwrap();
        let (mut events, _sender) =
            crate::alphacode_tui::tui::terminal_events::TerminalEventStream::test_channel();
        let result = tokio::time::timeout(
            Duration::from_secs(30),
            app.run_turn_interactive(&mut terminal, &mut events, None),
        )
        .await
        .unwrap();
        if case["expected_retries"].as_u64().unwrap() == 0 {
            assert!(result.is_err(), "{}", case["name"]);
            assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        } else {
            result.unwrap();
            assert_eq!(provider.calls.load(Ordering::SeqCst), 2, "{}", case["name"]);
        }
        assert_eq!(app.repair_missing_tool_outputs(), 0);
    }
}

#[test]
fn failed_tool_batch_closes_only_unfinished_calls() {
    let mut app = create_fast_test_app();
    let calls: Vec<_> = ["completed", "unfinished"]
        .into_iter()
        .map(|id| crate::message::ToolCall {
            id: id.into(),
            name: "read".into(),
            input: serde_json::json!({}),
            intent: None,
            thought_signature: None,
        })
        .collect();
    app.session.add_message(
        Role::Assistant,
        calls
            .iter()
            .map(|tool| ContentBlock::ToolUse {
                id: tool.id.clone(),
                name: tool.name.clone(),
                input: tool.input.clone(),
                thought_signature: None,
            })
            .collect(),
    );
    app.session.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "completed".into(),
            content: "original output".into(),
            is_error: None,
        }],
    );
    let before = serde_json::to_vec(&app.session.messages).unwrap();
    let count = app.session.messages.len();
    app.finish_failed_tool_batch(&calls, &Default::default())
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&app.session.messages[..count]).unwrap(),
        before
    );
    assert_eq!(app.repair_missing_tool_outputs(), 0);
    let count = app.session.messages.len();
    app.finish_failed_tool_batch(&calls, &Default::default())
        .unwrap();
    assert_eq!(
        app.session.messages.len(),
        count,
        "settlement must be idempotent"
    );
}

#[test]
fn failed_turn_resume_reproduces_prefailure_session_exactly() {
    // This test persists and reloads real session/todo state under the shared
    // test `ALPHACODE_HOME`. A concurrent test that scopes its own temp home
    // and restores the variable would otherwise point the loader at a home
    // where the todos were never written (observed as a flaky 0-vs-1 on
    // macOS), so hold the crate-wide env lock for the whole body.
    let _env_lock = crate::storage::lock_test_env();
    let mut app = create_fast_test_app();
    // Completed work in the transcript: a prompt, a finished tool call, and
    // its completed output — plus plan state persisted for the session.
    app.session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "do the thing".into(),
            cache_control: None,
        }],
    );
    app.session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "done-1".into(),
            name: "read".into(),
            input: serde_json::json!({"path": "a.txt"}),
            thought_signature: None,
        }],
    );
    app.session.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "done-1".into(),
            content: "file body".into(),
            is_error: None,
        }],
    );
    crate::todo::save_todos(
        &app.session.id,
        &[crate::todo::TodoItem {
            id: "todo-1".to_string(),
            content: "do the thing".to_string(),
            status: "in_progress".to_string(),
            priority: "high".to_string(),
            ..Default::default()
        }],
    )
    .unwrap();
    let prefix = serde_json::to_vec(&app.session.messages).unwrap();
    let prefix_len = app.session.messages.len();

    // The next turn streams a partial answer, then fails terminally.
    app.append_streaming_text("Partial ans");
    app.preserve_interrupted_response("Partial ans", "", "fast-stub", false)
        .unwrap();
    app.handle_turn_error("Stream error: connection reset by peer");
    assert!(
        app.failed_turn_resume.is_some(),
        "a terminal turn failure must arm the one-key resume"
    );

    // Persist and reload: the reloaded session must reproduce the post-failure
    // state byte-for-byte, with the pre-failure prefix untouched, and the plan
    // state must survive the cycle unchanged.
    app.session.save().unwrap();
    let reloaded = crate::session::Session::load(&app.session.id).unwrap();
    assert_eq!(
        serde_json::to_vec(&reloaded.messages).unwrap(),
        serde_json::to_vec(&app.session.messages).unwrap(),
        "reloaded session must be byte-identical to the in-memory post-failure state"
    );
    assert_eq!(
        serde_json::to_vec(&app.session.messages[..prefix_len]).unwrap(),
        prefix
    );
    let todos = crate::todo::load_todos(&app.session.id).unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].status, "in_progress");

    // One key resumes in place: the continuation reminder is appended exactly
    // once, the prefix is still intact, and no orphan repair is needed.
    app.handle_key(KeyCode::Char('y'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(app.pending_turn, "resume must schedule the turn");
    assert!(app.failed_turn_resume.is_none(), "resume consumes the arm");
    assert_eq!(
        serde_json::to_vec(&app.session.messages[..prefix_len]).unwrap(),
        prefix
    );
    assert_eq!(app.repair_missing_tool_outputs(), 0);
}

#[test]
fn one_key_resume_does_nothing_without_an_armed_failure() {
    let mut app = create_fast_test_app();
    assert!(app.failed_turn_resume.is_none());
    app.handle_key(KeyCode::Char('y'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(
        !app.pending_turn,
        "the resume key must not start a turn when no failure is armed"
    );
}

#[test]
fn failed_turn_resume_arm_is_dropped_for_a_different_session() {
    let mut app = create_fast_test_app();
    app.failed_turn_resume = Some(FailedTurnResume {
        session_id: "some-other-session".into(),
    });
    assert!(!app.resume_failed_turn().unwrap());
    assert!(!app.pending_turn);
    assert!(
        app.failed_turn_resume.is_none(),
        "a stale arm is consumed, never left to fire later"
    );
}

#[test]
fn provider_busy_retry_status_shows_attempt_wait_and_elapsed() {
    let mut app = create_fast_test_app();
    app.processing_started = Some(std::time::Instant::now());
    let status = app.provider_busy_retry_status(2, 20, 30);
    assert!(
        status.starts_with("provider busy - retry 2/20 in 30s (turn elapsed "),
        "busy status must show attempt, expected wait, and elapsed: {status}"
    );
    assert!(status.ends_with("s)"));
    // Without a turn start the elapsed reads as zero rather than panicking.
    app.processing_started = None;
    assert!(app
        .provider_busy_retry_status(1, 1, 5)
        .contains("(turn elapsed 0s)"));
}
