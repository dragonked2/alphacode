//! Input and commands regression scenarios.
use super::*;

#[test]
fn test_info_widget_local_direct_api_runtime_shows_cost_based_usage() {
    let _guard = crate::storage::lock_test_env();
    let mut tracked_env: Vec<String> = [
        "ALPHACODE_RUNTIME_PROVIDER",
        "ALPHACODE_OPENROUTER_ALLOW_NO_AUTH",
        "ALPHACODE_OPENROUTER_API_BASE",
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "ALPHACODE_OPENROUTER_PROVIDER_FEATURES",
        "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
        "ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
        "ALPHACODE_OPENROUTER_AUTH_HEADER",
        "ALPHACODE_OPENROUTER_AUTH_HEADER_NAME",
        "OPENROUTER_API_KEY",
        "OPENAI_COMPAT_API_KEY",
        "ALPHACODE_OPENAI_COMPAT_API_KEY_NAME",
        "ALPHACODE_OPENAI_COMPAT_ENV_FILE",
        "ALPHACODE_NAMED_PROVIDER_PROFILE",
        "ALPHACODE_PROVIDER_PROFILE_ACTIVE",
        "ALPHACODE_PROVIDER_PROFILE_NAME",
    ]
    .iter()
    .map(|key| (*key).to_string())
    .collect();
    // The transport state falls back to autodetection, and autodetection reads
    // every OpenAI-compatible profile's own API-key variable. Clearing only the
    // `ALPHACODE_*` names left a key published by an unrelated test (or by the
    // developer's own shell) deciding whether this transport is billed per
    // token, which is what made the cost assertions flip between runs.
    for profile in crate::provider_catalog::openai_compatible_profiles() {
        if !tracked_env.iter().any(|key| key == profile.api_key_env) {
            tracked_env.push(profile.api_key_env.to_string());
        }
    }
    let saved_env = tracked_env
        .iter()
        .map(|key| (key, std::env::var_os(key)))
        .collect::<Vec<_>>();
    for key in &tracked_env {
        crate::alphacode_core::env::remove_var(key);
    }

    let cases = [
        (
            "claude-api",
            "anthropic",
            "claude-sonnet-4-6",
            crate::alphacode_tui::tui::info_widget::AuthMethod::AnthropicApiKey,
        ),
        (
            "openai-api",
            "openai",
            "gpt-5.4",
            crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIApiKey,
        ),
        (
            "openrouter",
            "openrouter",
            "anthropic/claude-sonnet-4",
            crate::alphacode_tui::tui::info_widget::AuthMethod::OpenRouterApiKey,
        ),
        (
            "openai-compatible",
            "openrouter",
            "direct-compatible-model",
            crate::alphacode_tui::tui::info_widget::AuthMethod::ApiKey,
        ),
        (
            "openai-compatible",
            "cerebras",
            "gpt-oss-120b",
            crate::alphacode_tui::tui::info_widget::AuthMethod::ApiKey,
        ),
        (
            "bedrock",
            "bedrock",
            "anthropic.claude-3-5-sonnet-20241022-v2:0",
            crate::alphacode_tui::tui::info_widget::AuthMethod::ApiKey,
        ),
    ];

    for (runtime_provider, provider_name, model, expected_auth) in cases {
        crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", runtime_provider);
        // Pin the no-auth gate *off* rather than clearing it. Leaving it unset
        // re-enables the autodetection fallback, and autodetection resolves the
        // generic keyless OpenAI-compatible profile (it declares
        // `requires_api_key: false`), so a direct API-key transport was reported
        // as `DirectNoAuth` - unbilled - whenever no key happened to be in the
        // environment. Same pin the onboarding test uses for the same reason.
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "0");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let mut app = create_named_provider_test_app(provider_name, model);
        app.streaming.streaming_input_tokens = 1_000;
        app.streaming.streaming_output_tokens = 1_000;
        app.token_accounting.total_input_tokens = 12_000;
        app.token_accounting.total_output_tokens = 3_400;
        app.update_cost_impl();

        assert!(
            app.cost.total_cost > 0.0,
            "{runtime_provider} should accrue token cost"
        );

        let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
        assert_eq!(data.auth_method, expected_auth);
        let usage = data
            .usage_info
            .as_ref()
            .expect("direct API runtime usage info");
        assert_eq!(
            usage.provider,
            crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased
        );
        assert_eq!(usage.input_tokens, 12_000);
        assert_eq!(usage.output_tokens, 3_400);
        assert!(usage.total_cost > 0.0);
    }

    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "alphacode");
    crate::alphacode_core::env::remove_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH");
    let mut app = create_named_provider_test_app("openrouter", "subscription-model");
    app.streaming.streaming_input_tokens = 1_000;
    app.streaming.streaming_output_tokens = 1_000;
    app.token_accounting.total_input_tokens = 12_000;
    app.token_accounting.total_output_tokens = 3_400;
    app.update_cost_impl();
    assert_eq!(app.cost.total_cost, 0.0);

    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
    );
    assert!(data.usage_info.is_none());

    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "openai-compatible");
    crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "1");
    let mut app = create_named_provider_test_app("openrouter", "local-model");
    app.streaming.streaming_input_tokens = 1_000;
    app.streaming.streaming_output_tokens = 1_000;
    app.token_accounting.total_input_tokens = 12_000;
    app.token_accounting.total_output_tokens = 3_400;
    app.update_cost_impl();
    assert_eq!(app.cost.total_cost, 0.0);

    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
    );
    assert!(data.usage_info.is_none());

    for (key, value) in saved_env {
        if let Some(value) = value {
            crate::alphacode_core::env::set_var(key.as_str(), value);
        } else {
            crate::alphacode_core::env::remove_var(key.as_str());
        }
    }
    crate::alphacode_base::auth::AuthStatus::invalidate_cache();
}

#[test]
fn test_debug_command_message_submits_and_interleaves() {
    let mut app = create_test_app();

    // Test 1: When not processing, should submit directly
    let initial_session_messages = app.session.messages.len();
    app.is_processing = false;
    let result = app.handle_debug_command("message:hello");
    assert!(
        result.starts_with("OK: submitted message"),
        "Expected submitted, got: {}",
        result
    );
    // The message should be processed for display/session storage while local
    // provider messages are not retained in `app.messages`.
    assert!(app.pending_turn);
    assert_eq!(app.messages.len(), 0);
    assert_eq!(app.display_messages.len(), 1);
    assert_eq!(app.session.messages.len(), initial_session_messages + 1);
    let submitted_message = app
        .session
        .messages
        .last()
        .expect("submitted debug message should be stored");
    assert_eq!(submitted_message.role, crate::message::Role::User);
    assert_eq!(submitted_message.display_role, None);
    assert_eq!(submitted_message.content_preview(), "hello");

    // Reset for next test
    app.pending_turn = false;
    app.messages.clear();
    app.display_messages.clear();
    app.session.messages.clear();

    // Test 2: When processing, an injected message interleaves into the
    // running turn (queue mode is gone).
    app.is_processing = true;
    let result = app.handle_debug_command("message:interleave_msg");
    assert!(
        result.contains("interleave"),
        "Expected interleave, got: {}",
        result
    );
    assert_eq!(app.interleave_message.as_deref(), Some("interleave_msg"));
}

#[test]
fn test_debug_command_side_panel_latency_bench_reports_immediate_redraw() {
    // run_side_panel_latency_bench mutates process-global mermaid/markdown
    // state (diagram-mode override, ACTIVE_DIAGRAMS snapshot/restore), so
    // serialize with the other diagram-mutating tests.
    let _render_lock = scroll_render_test_lock();
    let mut app = create_test_app();
    let result = app.handle_debug_command(
        r#"side-panel-latency:{"iterations":8,"warmup_iterations":2,"include_samples":false}"#,
    );
    let value: serde_json::Value =
        serde_json::from_str(&result).expect("side-panel latency bench should return JSON");

    assert_eq!(value.get("ok").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(
        value["summary"]["scroll_only_count"].as_u64(),
        Some(0),
        "side-panel latency bench should observe immediate redraw events"
    );
    assert_eq!(
        value["summary"]["unchanged_scroll_count"].as_u64(),
        Some(0),
        "each injected event should change effective side-pane scroll"
    );
    // Wall-clock budgets measure the host scheduler too: observed at 16.2ms
    // against 16.0ms purely from machine load, while passing in isolation. The
    // behavioral assertions above are the real subject, so gate only the timing
    // (refs #592).
    let p95 = value["summary"]["latency_ms"]["p95"]
        .as_f64()
        .unwrap_or(0.0);
    assert_perf_budget(p95 < 16.0, || {
        format!("side-panel p95 should stay within a 60fps frame budget: {result}")
    });
}

#[test]
fn test_debug_command_mermaid_flicker_bench_returns_json() {
    let mut app = create_test_app();
    let result = app.handle_debug_command("mermaid:flicker-bench 8");
    let value: serde_json::Value =
        serde_json::from_str(&result).expect("flicker bench should return JSON");

    assert_eq!(value["steps"].as_u64(), Some(8));
    assert!(
        value
            .get("protocol_supported")
            .and_then(|v| v.as_bool())
            .is_some(),
        "expected protocol_supported bool in result: {}",
        result
    );
    assert!(
        value.get("deltas").is_some(),
        "expected delta counters: {}",
        result
    );
}

#[test]
fn test_externally_started_turn_adopts_processing_state_and_settles_on_done() {
    // A swarm wake / background-task wake / scheduled task can start a turn in
    // this session without this client sending a message. The client must show
    // the turn as in-progress (spinner) and settle it when the terminal Done
    // arrives, instead of staying visually idle while text streams in.
    let mut app = create_test_app();
    app.is_remote = true;
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    assert!(!app.is_processing);
    assert!(app.current_message_id.is_none());

    app.handle_server_event(
        crate::protocol::ServerEvent::TextDelta {
            text: "Wake turn streaming text".to_string(),
        },
        &mut remote,
    );

    assert!(
        app.is_processing,
        "stream events while idle must adopt the externally started turn"
    );
    assert!(
        app.processing_started.is_some(),
        "adopted turn should start the elapsed/spinner clock"
    );
    assert!(
        matches!(app.status, ProcessingStatus::Streaming),
        "adopted turn should show streaming status, got {:?}",
        app.status
    );

    app.handle_server_event(
        crate::protocol::ServerEvent::MessageEnd { stop_reason: None },
        &mut remote,
    );
    app.handle_server_event(crate::protocol::ServerEvent::Done { id: 0 }, &mut remote);

    // Streaming text is revealed at a paced rate, so a `Done` that arrives with
    // a backlog is deliberately deferred (`deferred_stream_done_id`) and replayed
    // by the remote tick loop once the pacer drains. Drive that drain here rather
    // than asserting mid-flight: without it the turn correctly stays in
    // `Streaming`, and the assertion below would be testing the pacer rather than
    // turn adoption.
    drain_paced_stream_and_replay_deferred_done(&mut app, &mut remote);

    assert!(
        !app.is_processing,
        "terminal Done must settle the adopted turn"
    );
    assert!(matches!(app.status, ProcessingStatus::Idle));
    assert!(app.processing_started.is_none());
    assert!(
        app.display_messages
            .iter()
            .any(|message| message.role == "assistant"
                && message.content.contains("Wake turn streaming text")),
        "adopted turn's streamed text should commit to the transcript"
    );
}

#[test]
fn test_externally_started_tool_turn_shows_running_tool_status() {
    let mut app = create_test_app();
    app.is_remote = true;
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.handle_server_event(
        crate::protocol::ServerEvent::ToolStart {
            id: "tool_1".to_string(),
            name: "bash".to_string(),
        },
        &mut remote,
    );

    assert!(app.is_processing);
    assert!(
        matches!(&app.status, ProcessingStatus::RunningTool(name) if name == "bash"),
        "adopted tool turn should show the running tool, got {:?}",
        app.status
    );
}
