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
    app.prepare_partial_response_resume(1, 10).unwrap();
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
fn f8_preserves_failed_session_and_draft_byte_for_byte() {
    let mut app = create_fast_test_app();
    app.session.add_message(Role::User, vec![ContentBlock::Text { text: "fixture task".into(), cache_control: None }]);
    app.input = "unsent draft".into();
    app.cursor_pos = app.input.len();
    app.last_stream_error = Some("connection reset".into());
    let before = serde_json::to_vec(&app.session).unwrap();
    let draft = app.input.clone();
    assert!(super::super::input::handle_basic_key(&mut app, KeyCode::F(8)));
    assert!(app.is_processing);
    assert!(app.pending_turn);
    assert!(app.last_stream_error.is_none());
    assert_eq!(serde_json::to_vec(&app.session).unwrap(),before);
    assert_eq!(app.input,draft);
    // The same key cannot dispatch another turn while this one is active.
    assert!(!super::super::input::handle_basic_key(&mut app, KeyCode::F(8)));
}
