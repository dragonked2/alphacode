//! Input and commands regression scenarios.
use super::*;

#[test]
fn test_handle_server_event_transcript_send_prefixes_user_message() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.handle_server_event(
        crate::protocol::ServerEvent::Transcript {
            text: "dictated hello".to_string(),
            mode: crate::protocol::TranscriptMode::Send,
        },
        &mut remote,
    );

    let last = app
        .display_messages()
        .last()
        .expect("user message displayed");
    assert_eq!(last.role, "user");
    assert_eq!(last.content, "[transcription] dictated hello");
    assert!(app.messages.is_empty());
    assert!(matches!(
        app.session.messages.last().and_then(|message| message.content.last()),
        Some(crate::message::ContentBlock::Text { text, .. }) if text == "[transcription] dictated hello"
    ));
    assert!(
        app.pending_turn,
        "local transcript send should use normal submit path"
    );
}

#[test]
fn test_handle_server_event_token_usage_uses_per_call_deltas() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.streaming.streaming_tps_collect_output = true;

    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 10,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 30,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 30,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );

    assert_eq!(app.streaming.streaming_output_tokens, 30);
    assert_eq!(app.streaming.streaming_total_output_tokens, 30);
    assert_eq!(app.token_accounting.total_input_tokens, 100);
    assert_eq!(app.token_accounting.total_output_tokens, 30);
}

#[test]
fn test_handle_server_event_tool_exec_pauses_tps_but_collects_final_tool_usage() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.streaming.streaming_tps_elapsed = Duration::from_secs(2);

    app.handle_server_event(
        crate::protocol::ServerEvent::ToolStart {
            id: "tool-1".to_string(),
            name: "read".to_string(),
        },
        &mut remote,
    );

    assert!(app.streaming.streaming_tps_collect_output);
    assert!(app.streaming.streaming_tps_start.is_some());

    app.streaming.streaming_tps_start = Some(Instant::now() - Duration::from_secs(3));

    app.handle_server_event(
        crate::protocol::ServerEvent::ToolExec {
            id: "tool-1".to_string(),
            name: "read".to_string(),
        },
        &mut remote,
    );

    assert!(app.streaming.streaming_tps_collect_output);
    assert!(app.streaming.streaming_tps_start.is_none());
    assert!(app.streaming.streaming_tps_elapsed >= Duration::from_secs(5));

    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 25,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );

    assert_eq!(app.streaming.streaming_total_output_tokens, 25);
    assert_eq!(app.streaming.streaming_tps_observed_output_tokens, 25);

    app.handle_server_event(
        crate::protocol::ServerEvent::TextDelta {
            text: "hello".to_string(),
        },
        &mut remote,
    );

    assert!(app.streaming.streaming_tps_collect_output);
    assert!(app.streaming.streaming_tps_start.is_some());
}

#[test]
fn test_handle_server_event_kv_cache_request_resets_tps_output_watermark_for_next_api_call() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.streaming.streaming_tps_collect_output = true;

    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 40,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );

    app.handle_server_event(
        crate::protocol::ServerEvent::KvCacheRequest {
            system_static_hash: 1,
            tools_hash: 2,
            messages_hash: 3,
            message_hashes: vec![11, 22],
            message_count: 2,
            tool_count: 1,
            system_static_chars: 10,
            tools_json_chars: 20,
            messages_json_chars: 30,
            ephemeral_hash: None,
            ephemeral_chars: 0,
            ephemeral_message_count: 0,
        },
        &mut remote,
    );

    assert!(!app.streaming.streaming_tps_collect_output);

    app.handle_server_event(
        crate::protocol::ServerEvent::ConnectionPhase {
            phase: "streaming".to_string(),
        },
        &mut remote,
    );

    assert!(app.streaming.streaming_tps_collect_output);

    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 120,
            output: 15,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );

    assert_eq!(app.streaming.streaming_total_output_tokens, 55);
    assert_eq!(app.streaming.streaming_tps_observed_output_tokens, 55);
}

#[test]
fn test_handle_server_event_message_end_marks_stream_as_finalizing_without_stall_mode() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.streaming.streaming_tps_collect_output = true;

    let needs_redraw =
        app.handle_server_event(crate::protocol::ServerEvent::MessageEnd { stop_reason: None }, &mut remote);

    assert!(needs_redraw);
    assert!(app.stream_message_ended);
    assert!(matches!(app.status, ProcessingStatus::Streaming));
    assert!(app.streaming.streaming_tps_collect_output);
}

#[test]
fn test_handle_server_event_tps_message_end_counts_late_usage_without_timer_running() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.handle_server_event(
        crate::protocol::ServerEvent::ConnectionPhase {
            phase: "streaming".to_string(),
        },
        &mut remote,
    );
    app.streaming.streaming_tps_start = Some(Instant::now() - Duration::from_secs(4));

    app.handle_server_event(crate::protocol::ServerEvent::MessageEnd { stop_reason: None }, &mut remote);

    assert!(app.streaming.streaming_tps_collect_output);
    assert!(app.streaming.streaming_tps_start.is_none());
    assert!(app.streaming.streaming_tps_elapsed >= Duration::from_secs(4));

    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 20,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );

    assert_eq!(app.streaming.streaming_total_output_tokens, 20);
    assert_eq!(app.streaming.streaming_tps_observed_output_tokens, 20);
    assert!(app.streaming.streaming_tps_observed_elapsed >= Duration::from_secs(4));
    assert!(app.streaming.streaming_tps_start.is_none());
}

#[test]
fn test_handle_server_event_tps_redundant_late_usage_after_message_end_does_not_double_count() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.handle_server_event(
        crate::protocol::ServerEvent::ConnectionPhase {
            phase: "streaming".to_string(),
        },
        &mut remote,
    );
    app.streaming.streaming_tps_start = Some(Instant::now() - Duration::from_secs(5));

    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 10,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    app.handle_server_event(crate::protocol::ServerEvent::MessageEnd { stop_reason: None }, &mut remote);
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 30,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 100,
            output: 30,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );

    assert_eq!(app.streaming.streaming_total_output_tokens, 30);
    assert_eq!(app.streaming.streaming_tps_observed_output_tokens, 30);
    assert_eq!(*remote.call_output_tokens_seen(), 30);
}

#[test]
fn test_handle_server_event_interrupted_clears_stream_state_and_sets_idle() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.processing_started = Some(Instant::now());
    app.current_message_id = Some(42);
    app.streaming.streaming_text = "partial".to_string();
    app.streaming_tool_calls.push(crate::message::ToolCall {
        id: "tool_1".to_string(),
        name: "bash".to_string(),
        input: serde_json::Value::Null,
        intent: None, thought_signature: None, });
    app.interleave_message = Some("queued interrupt".to_string());
    app.pending_soft_interrupts
        .push("pending soft interrupt".to_string());
    app.pending_soft_interrupt_requests
        .push((77, "pending soft interrupt".to_string()));

    remote.handle_tool_start("tool_1", "bash");
    remote.handle_tool_input("{\"command\":\"sleep 10\"}");
    remote.handle_tool_exec("tool_1", "edit");

    app.handle_server_event(crate::protocol::ServerEvent::Interrupted, &mut remote);

    assert!(!app.is_processing);
    assert!(matches!(app.status, ProcessingStatus::Idle));
    assert!(app.processing_started.is_none());
    assert!(app.current_message_id.is_none());
    assert!(app.streaming.streaming_text.is_empty());
    assert!(app.streaming_tool_calls.is_empty());
    assert!(app.interleave_message.is_none());
    assert_eq!(app.queued_messages(), &["queued interrupt"]);
    assert_eq!(app.pending_soft_interrupts, vec!["pending soft interrupt"]);
    assert_eq!(
        app.pending_soft_interrupt_requests,
        vec![(77, "pending soft interrupt".to_string())]
    );

    let last = app
        .display_messages()
        .last()
        .expect("missing interrupted message");
    assert_eq!(last.role, "system");
    assert_eq!(last.content, "Interrupted");
}

#[test]
fn test_handle_server_event_side_pane_images_populates_pane_live() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_remote = true;
    app.side_panel = crate::side_panel::SidePanelSnapshot::default();
    app.remote_session_id = Some("session_active".to_string());
    assert!(app.remote_side_pane_images.is_empty());

    let needs_redraw = app.handle_server_event(
        crate::protocol::ServerEvent::SidePaneImages {
            session_id: "session_active".to_string(),
            images: vec![crate::session::RenderedImage {
                media_type: "image/png".to_string(),
                data: "image-data".to_string(),
                label: Some("openclaw.png".to_string()),
                source: crate::session::RenderedImageSource::ToolResult {
                    tool_name: "read".to_string(),
                },
                anchor: None,
            }],
        },
        &mut remote,
    );

    assert!(needs_redraw, "live side-pane image should request a redraw");
    assert_eq!(app.remote_side_pane_images.len(), 1);
    // Images render inline in the transcript now, so a live image must not flip
    // the side panel or arm the old auto-hide timer.
    assert!(!app.side_panel_user_hidden);
    assert!(<App as crate::alphacode_tui::tui::TuiState>::pin_images(&app));
    assert!(app.pinned_images_auto_hide_deadline.is_none());
}

#[test]
fn test_handle_server_event_mcp_status_updates_tools_without_status_notice() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.handle_server_event(
        crate::protocol::ServerEvent::McpStatus {
            servers: vec!["agentcard:8".to_string()],
        },
        &mut remote,
    );

    assert_eq!(app.mcp_server_names, vec![("agentcard".to_string(), 8)]);
    assert_eq!(app.status_notice(), None);
}

#[test]
fn test_handle_server_event_reasoning_delta_shows_thinking_status() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_processing = true;
    // Server emits ConnectionPhase::Streaming when reasoning starts (to kick the
    // TPS timer), so the status arrives as Streaming.
    app.status = ProcessingStatus::Streaming;

    app.handle_server_event(
        crate::protocol::ServerEvent::ReasoningDelta {
            text: "weighing options".to_string(),
        },
        &mut remote,
    );

    // Live reasoning should read as "thinking", not "streaming".
    assert!(matches!(app.status, ProcessingStatus::Thinking(_)));

    // Real output text flips the status back to streaming.
    app.handle_server_event(
        crate::protocol::ServerEvent::TextDelta {
            text: "Here is the answer".to_string(),
        },
        &mut remote,
    );
    assert!(matches!(app.status, ProcessingStatus::Streaming));
}

#[test]
fn test_handle_server_event_reasoning_delta_keeps_tool_status() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_processing = true;
    app.status = ProcessingStatus::RunningTool("bash".to_string());

    app.handle_server_event(
        crate::protocol::ServerEvent::ReasoningDelta {
            text: "post-tool reflection".to_string(),
        },
        &mut remote,
    );

    // A running tool must not be masked by reasoning text.
    assert!(matches!(app.status, ProcessingStatus::RunningTool(_)));
}
