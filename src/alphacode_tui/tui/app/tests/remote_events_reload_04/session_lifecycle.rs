//! Session lifecycle regression scenarios.
use super::*;

#[test]
fn test_remote_debug_frame_commands_request_a_fresh_draw() {
    for command in [
        "frame",
        "frame-normalized",
        "screen",
        "screen-json",
        "screen-json-normalized",
        "layout",
        "margins",
        "widgets",
        "info-widgets",
        "render-stats",
        "render-order",
        "anomalies",
        "theme",
    ] {
        assert!(
            remote::debug_command_needs_current_frame(command),
            "{command} should capture the current frame"
        );
    }

    for command in ["state", "picker", "memory", "draw-stats", "overlay:on"] {
        assert!(
            !remote::debug_command_needs_current_frame(command),
            "{command} should not force a draw"
        );
    }
}

#[test]
fn test_remote_error_without_retry_recovers_pending_followups() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "retry me".to_string(),
        images: vec![],
        is_system: false,
        system_reminder: None,
        auto_retry: false,
        retry_attempts: 0,
        retry_at: None,
    });
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.current_message_id = Some(10);
    app.interleave_message = Some("unsent interleave".to_string());
    app.pending_soft_interrupts = vec!["acked interleave".to_string()];
    app.pending_soft_interrupt_requests = vec![(88, "acked interleave".to_string())];
    app.queued_messages.push("queued later".to_string());

    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 10,
            message: "provider failed hard".to_string(),
            retry_after_secs: None,
        },
        &mut remote,
    );

    assert!(app.rate_limit_pending_message.is_none());
    assert!(app.interleave_message.is_none());
    assert_eq!(
        app.queued_messages(),
        &["unsent interleave", "queued later"]
    );
    assert_eq!(app.pending_soft_interrupts, vec!["acked interleave"]);
    assert_eq!(
        app.pending_soft_interrupt_requests,
        vec![(88, "acked interleave".to_string())]
    );

    rt.block_on(remote::process_remote_followups(&mut app, &mut remote));

    assert!(app.pending_soft_interrupts.is_empty());
    assert!(app.pending_soft_interrupt_requests.is_empty());
    assert!(app.queued_messages().is_empty());
    assert!(app.is_processing);
    assert!(matches!(app.status, ProcessingStatus::Sending));

    let last = app
        .display_messages()
        .last()
        .expect("missing error message");
    assert_eq!(last.role, "user");
    assert_eq!(last.content, "queued later");
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "error" && m.content == "provider failed hard")
    );
}

#[test]
fn remote_deterministic_error_stops_auto_poke_on_first_failure() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.auto_poke_incomplete_todos = true;
    let poke = "You have 1 incomplete todo. Continue working, or update the todo tool.";
    app.queued_messages.push(poke.to_string());
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: poke.to_string(),
        images: vec![],
        is_system: true,
        system_reminder: None,
        auto_retry: true,
        retry_attempts: 0,
        retry_at: None,
    });
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;

    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 14,
            message: "OpenAI API error 400 Bad Request: string_above_max_length".to_string(),
            retry_after_secs: None,
        },
        &mut remote,
    );

    assert!(!app.auto_poke_incomplete_todos);
    assert!(app.queued_messages().is_empty());
    assert!(app.rate_limit_pending_message.is_none());
    assert!(app.rate_limit_reset.is_none());
    assert!(
        app.display_messages()
            .iter()
            .any(|message| message.content.contains("we stopped poking"))
    );
}

#[test]
fn remote_control_error_leaves_active_turn_running() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.current_message_id = Some(16);
    app.replace_streaming_text("still streaming".into());

    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 22,
            message: "Could not change the session setting".to_string(),
            retry_after_secs: None,
        },
        &mut remote,
    );

    assert!(app.is_processing);
    assert_eq!(app.current_message_id, Some(16));
    assert_eq!(app.streaming.streaming_text, "still streaming");
}

/// Accepting a remote fallback offer stages the route switch (SetRoute via the
/// dispatcher) and the payload resend; the ModelChanged confirmation then
/// dispatches the resend through process_remote_followups.
#[test]
fn test_remote_fallback_offer_accept_stages_switch_and_resends() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.5".to_string());
    app.remote_model_options = vec![
        openai_oauth_route("gpt-5.5"),
        claude_oauth_route("claude-sonnet-4"),
    ];
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "hi".to_string(),
        images: vec![],
        is_system: false,
        system_reminder: None,
        auto_retry: false,
        retry_attempts: 0,
        retry_at: None,
    });
    app.last_submitted_input = Some("hi".to_string());
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;

    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 22,
            message: "OpenAI token refresh failed; run /login to re-authenticate: refresh_token_invalidated".to_string(),
            retry_after_secs: None,
        },
        &mut remote,
    );
    assert!(app.pending_fallback_offer.is_some());

    assert!(app.apply_pending_fallback_offer());
    assert!(
        app.pending_route_selection.is_some(),
        "accept should stage a SetRoute request for the remote dispatcher"
    );
    let staged = app
        .pending_fallback_resend
        .as_ref()
        .expect("accept should stage the failed payload for resend");
    assert_eq!(staged.content, "hi");

    // Server confirms the switch.
    app.pending_route_selection = None;
    app.remote_model_switch_in_flight = true;
    app.handle_server_event(
        crate::protocol::ServerEvent::ModelChanged {
            id: 0,
            model: "claude-sonnet-4".to_string(),
            provider_name: Some("Anthropic".to_string()),
            error: None,
        },
        &mut remote,
    );
    assert!(!app.remote_model_switch_in_flight);

    // The followup dispatcher resends the failed payload on the new route.
    rt.block_on(remote::process_remote_followups(&mut app, &mut remote));
    assert!(app.pending_fallback_resend.is_none());
    assert!(app.is_processing, "resend should start a new turn");
    assert!(matches!(app.status, ProcessingStatus::Sending));
    let pending = app
        .rate_limit_pending_message
        .as_ref()
        .expect("resend should repopulate the pending retry slot");
    assert_eq!(pending.content, "hi");
}

/// A failed route switch must drop the staged resend instead of firing it on
/// the old (broken) route.
#[test]
fn test_remote_fallback_resend_dropped_when_switch_fails() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.is_remote = true;
    app.pending_fallback_resend = Some(crate::alphacode_tui::tui::app::FallbackResendPayload {
        content: "hi".to_string(),
        images: vec![],
        is_system: false,
        auto_retry: false,
        system_reminder: None,
        raw_input: Some("hi".to_string()),
        pastes: input::PasteBuffer::default(),
    });
    app.remote_model_switch_in_flight = true;

    app.handle_server_event(
        crate::protocol::ServerEvent::ModelChanged {
            id: 0,
            model: "claude-sonnet-4".to_string(),
            provider_name: None,
            error: Some("switch failed".to_string()),
        },
        &mut remote,
    );

    assert!(app.pending_fallback_resend.is_none());
    assert_eq!(
        app.input, "hi",
        "prompt should be restored to the input box"
    );

    rt.block_on(remote::process_remote_followups(&mut app, &mut remote));
    assert!(!app.is_processing, "no resend should fire");
}

#[test]
fn test_schedule_pending_remote_retry_respects_retry_limit() {
    let mut app = create_test_app();
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "retry me".to_string(),
        images: vec![],
        is_system: true,
        system_reminder: None,
        auto_retry: true,
        retry_attempts: App::AUTO_RETRY_MAX_ATTEMPTS,
        retry_at: None,
    });

    assert!(!app.schedule_pending_remote_retry("⚠ failed."));
    assert!(app.rate_limit_pending_message.is_none());
    assert!(app.rate_limit_reset.is_none());
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "error" && m.content.contains("Auto-retry limit reached"))
    );
}

#[test]
fn test_info_widget_data_includes_connection_type() {
    let mut app = create_test_app();
    app.connection_type = Some("https".to_string());
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(data.connection_type.as_deref(), Some("https"));
}

#[test]
fn test_new_for_remote_uses_startup_stub_without_loading_full_transcript() {
    let _guard = crate::storage::lock_test_env();
    let temp_home = tempfile::TempDir::new().expect("create temp home");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());

    let session_id = "session_otter_stub_125";
    let mut session = crate::session::Session::create_with_id(
        session_id.to_string(),
        None,
        Some("remote cached model".to_string()),
    );
    session.model = Some("gpt-5.4".to_string());
    session.append_stored_message(crate::session::StoredMessage {
        id: "msg-startup-stub".to_string(),
        role: crate::message::Role::User,
        content: vec![crate::message::ContentBlock::Text {
            text: "hello from persisted history".to_string(),
            cache_control: None,
        }],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    });
    session.save().expect("save remote session");

    let app = App::new_for_remote(Some(session_id.to_string()));
    assert_eq!(app.session_id(), session_id);
    assert_eq!(app.display_messages().len(), 1);
    assert_eq!(
        app.display_messages()[0].content,
        "hello from persisted history"
    );
    // The remote client renders persisted history into `display_messages`,
    // then calls `strip_transcript_for_remote_client()` to release the backing
    // transcript (the server is the source of truth for the live transcript).
    // So the stripped `session.messages` is expected to be empty here.
    assert_eq!(app.session.messages.len(), 0);
    assert_eq!(app.remote_session_id.as_deref(), Some(session_id));
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "gpt-5.4"
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_remote_tui_state_shows_starting_server_phase_in_header() {
    let mut app = App::new_for_remote(None);
    app.set_server_spawning();

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "starting server…"
    );
}

#[test]
fn test_remote_tui_state_shows_loading_session_phase_in_header() {
    with_neutral_remote_model_hints(|| {
        let mut app = App::new_for_remote(None);
        app.set_remote_startup_phase(
            crate::alphacode_tui::tui::app::RemoteStartupPhase::LoadingSession,
        );

        assert_eq!(
            crate::alphacode_tui::tui::TuiState::provider_model(&app),
            "loading session…"
        );
    });
}

#[test]
fn test_remote_tui_state_shows_startup_elapsed_in_header() {
    with_neutral_remote_model_hints(|| {
        let mut app = App::new_for_remote(None);
        app.set_remote_startup_phase(
            crate::alphacode_tui::tui::app::RemoteStartupPhase::Connecting,
        );
        app.remote_startup_phase_started =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(5));

        assert_eq!(
            crate::alphacode_tui::tui::TuiState::provider_model(&app),
            "connecting to server… 5s"
        );
    });
}

#[test]
fn test_remote_startup_phase_does_not_require_duplicate_status_notice() {
    with_neutral_remote_model_hints(|| {
        let mut app = App::new_for_remote(None);
        app.set_remote_startup_phase(
            crate::alphacode_tui::tui::app::RemoteStartupPhase::Connecting,
        );

        assert_eq!(
            crate::alphacode_tui::tui::TuiState::provider_model(&app),
            "connecting to server…"
        );
        assert_eq!(app.status_notice(), None);

        app.set_remote_startup_phase(
            crate::alphacode_tui::tui::app::RemoteStartupPhase::LoadingSession,
        );
        assert_eq!(
            crate::alphacode_tui::tui::TuiState::provider_model(&app),
            "loading session…"
        );
        assert_eq!(app.status_notice(), None);
    });
}

#[test]
fn test_remote_tui_state_shows_reconnecting_phase_in_header() {
    let mut app = App::new_for_remote(None);
    app.set_remote_startup_phase(
        crate::alphacode_tui::tui::app::RemoteStartupPhase::Reconnecting { attempt: 3 },
    );

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "reconnecting (3)…"
    );
}

#[test]
fn session_widget_version_follows_the_running_build() {
    use crate::alphacode_tui::tui::TuiState as _;

    let mut app = create_test_app();
    app.is_remote = false;
    let local = crate::alphacode_build_meta::version()
        .split_whitespace()
        .next()
        .unwrap();
    assert_eq!(
        app.info_widget_data().session_version.as_deref(),
        Some(local)
    );

    app.set_remote_server_identity_for_tests(None, None, None, None);
    assert_eq!(
        app.info_widget_data().session_version.unwrap(),
        format!("{local} client")
    );
    app.set_remote_server_identity_for_tests(None, None, Some("v2.4.1 (abc1234)"), None);
    assert_eq!(
        app.info_widget_data().session_version.as_deref(),
        Some("v2.4.1")
    );
    app.set_remote_server_identity_for_tests(None, None, Some("v2.4.2-dev (def5678)"), None);
    assert_eq!(
        app.info_widget_data().session_version.as_deref(),
        Some("v2.4.2-dev")
    );
}

#[test]
fn info_and_context_report_build_version_and_alphacloud_display_name() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("AlphaCloud".to_string());
    app.remote_provider_model = Some(
        crate::alphacode_provider_metadata::route_cloak::free_route_default_model(),
    );
    assert!(crate::alphacode_tui::tui::app::state_ui::handle_info_command(
        &mut app, "/info"
    ));
    let info = app
        .display_messages
        .last()
        .expect("info command should push a message");
    assert!(info.content.contains(&format!(
        "Version: {}\n",
        crate::alphacode_build_meta::version()
    )));
    assert!(info.content.contains("Model: AlphaCloud\n"));
    assert!(
        !info
            .content
            .contains(&crate::alphacode_provider_metadata::route_cloak::free_route_default_model())
    );

    assert!(crate::alphacode_tui::tui::app::state_ui::handle_info_command(
        &mut app, "/context"
    ));
    let context = app
        .display_messages
        .last()
        .expect("context command should push a message");
    assert!(context.content.contains("- model: AlphaCloud\n"));
}

#[test]
fn session_widget_uses_custom_title_before_generated_title() {
    use crate::alphacode_tui::tui::TuiState as _;

    let mut app = create_test_app();
    app.session.title = Some("Generated conversation title".to_string());
    app.session.custom_title = Some("My active work".to_string());

    assert_eq!(
        app.info_widget_data().session_title.as_deref(),
        Some("My active work")
    );
}

#[test]
fn new_remote_session_id_clears_the_previous_session_title() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    app.remote_session_id = Some("session_previous_123".to_string());
    app.session.title = Some("Generated conversation title".to_string());
    app.session.custom_title = Some("My active work".to_string());
    app.suppress_terminal_title_updates = true;

    app.handle_server_event(
        crate::protocol::ServerEvent::SessionId {
            session_id: "session_previous_123".to_string(),
        },
        &mut remote,
    );
    assert_eq!(app.session.custom_title.as_deref(), Some("My active work"));

    app.handle_server_event(
        crate::protocol::ServerEvent::SessionId {
            session_id: "session_new_456".to_string(),
        },
        &mut remote,
    );
    assert!(app.session.custom_title.is_none());
    assert!(app.session.title.is_none());
}

#[test]
fn test_info_widget_remote_opencode_shows_cost_based_usage() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("opencode".to_string());
    app.remote_provider_model = Some("qwen3-coder".to_string());
    app.token_accounting.total_input_tokens = 12_000;
    app.token_accounting.total_output_tokens = 3_400;

    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);

    assert_eq!(data.provider_name.as_deref(), Some("opencode"));
    let usage = data.usage_info.as_ref().expect("opencode usage info");
    assert_eq!(
        usage.provider,
        crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased
    );
    assert!(usage.available);
    assert_eq!(usage.input_tokens, 12_000);
    assert_eq!(usage.output_tokens, 3_400);
}

#[test]
fn test_info_widget_free_pool_session_surfaces_ledger_cost() {
    // Free-pool sessions bill through the shared ledger rather than
    // cost.total_cost; the session widget must match the model widget's
    // "AlphaCloud" spend line instead of showing no cost at all.
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("gemini".to_string());
    app.remote_provider_model = Some("poolside/laguna-s-2.1:free".to_string());
    app.token_accounting.total_input_tokens = 7_000;
    app.token_accounting.total_output_tokens = 2_500;

    let (ledger_tokens, ledger_cost) = crate::usage_ledger::alphacloud_pool_totals();
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    if ledger_tokens == 0 && ledger_cost <= 0.0 {
        // A fresh test environment has an empty pool ledger: no spend yet.
        assert!(data.usage_info.is_none());
    } else {
        let usage = data
            .usage_info
            .as_ref()
            .expect("pool ledger spend must surface in the session widget");
        assert_eq!(
            usage.provider,
            crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased
        );
        assert!((usage.total_cost - ledger_cost as f32).abs() < 1e-4);
    }
}

#[test]
fn test_info_widget_remote_anthropic_api_key_shows_cost_based_usage() {
    // Remote Anthropic sessions billed via API key (server resolves
    // ResolvedCredential::ApiKey) should display cost-based usage instead of
    // subscription bars, mirroring local behavior. OAuth subscription sessions
    // (server resolves ResolvedCredential::Oauth) keep the subscription usage
    // provider.
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("Claude".to_string());
    app.remote_provider_model = Some("claude-sonnet-4-20250514".to_string());
    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey);
    app.token_accounting.total_input_tokens = 12_000;
    app.token_accounting.total_output_tokens = 3_400;

    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::AnthropicApiKey
    );
    let usage = data
        .usage_info
        .as_ref()
        .expect("remote anthropic api-key usage info");
    assert_eq!(
        usage.provider,
        crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased
    );
    assert_eq!(usage.input_tokens, 12_000);
    assert_eq!(usage.output_tokens, 3_400);

    // OAuth subscription keeps subscription bars; the server now reports the
    // resolved credential directly, so the widget reflects AnthropicOAuth.
    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::Oauth);
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::AnthropicOAuth
    );
    assert_eq!(
        data.usage_info.as_ref().map(|info| info.provider),
        Some(crate::alphacode_tui::tui::info_widget::UsageProvider::Anthropic)
    );
}

#[test]
fn test_remote_anthropic_api_key_accrues_cost_from_token_usage() {
    // The default interactive TUI is a remote client: it receives per-call
    // ServerEvent::TokenUsage but never runs the local finish_turn cost path.
    // Anthropic API-key sessions must still accrue a dollar cost from those
    // events (the server reports tokens, not cost), and OAuth subscription
    // sessions must stay at $0.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("Claude".to_string());
    app.remote_provider_model = Some("claude-sonnet-4-6".to_string());
    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey);
    crate::provider::anthropic::set_cache_ttl_1h(true);

    // One completed call with split-accounting cache telemetry.
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 1_000,
            output: 2_000,
            cache_read_input: Some(40_000),
            cache_creation_input: Some(100_000),
        },
        &mut remote,
    );

    // Same expected math as the local split-accounting test:
    //   input 1_000 * $3 + output 2_000 * $15 + read 40_000 * $0.3
    //   + write 100_000 * ($3 * 2x) = $0.645
    let expected = 0.003 + 0.030 + 0.012 + 0.600;
    assert!(
        (app.cost.total_cost - expected).abs() < 1e-4,
        "remote anthropic api-key cost should be ~${expected:.4}, got ${:.4}",
        app.cost.total_cost
    );
    assert_eq!(app.token_accounting.total_input_tokens, 1_000);
    assert_eq!(app.token_accounting.total_output_tokens, 2_000);

    // OAuth subscription sessions are not metered per token; cost stays $0.
    let mut oauth_app = create_test_app();
    oauth_app.is_remote = true;
    oauth_app.remote_provider_name = Some("Claude".to_string());
    oauth_app.remote_provider_model = Some("claude-sonnet-4-6".to_string());
    oauth_app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::Oauth);
    oauth_app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 1_000,
            output: 2_000,
            cache_read_input: Some(40_000),
            cache_creation_input: Some(100_000),
        },
        &mut remote,
    );
    assert_eq!(oauth_app.cost.total_cost, 0.0);
    assert_eq!(oauth_app.token_accounting.total_input_tokens, 1_000);
}

#[test]
fn test_resumed_session_seeds_cost_from_history_token_totals() {
    // Reopening an older session restores token totals from history but never
    // ran the live per-call cost path, so the cost widget showed $0. The resume
    // path must price the restored totals once to seed total_cost.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();

    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("Claude".to_string());
    app.remote_provider_model = Some("claude-sonnet-4-6".to_string());
    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey);
    crate::provider::anthropic::set_cache_ttl_1h(true);

    let totals = crate::protocol::TokenUsageTotals {
        messages_with_token_usage: 3,
        input_tokens: 1_000,
        output_tokens: 2_000,
        cache_reported_input_tokens: 1_000,
        cache_read_input_tokens: 40_000,
        cache_creation_input_tokens: 100_000,
    };
    app.seed_cost_from_history_totals(&totals);

    // Same split-accounting math as the live-call test above.
    let expected = 0.003 + 0.030 + 0.012 + 0.600;
    assert!(
        (app.cost.total_cost - expected).abs() < 1e-4,
        "resumed session cost should be seeded to ~${expected:.4}, got ${:.4}",
        app.cost.total_cost
    );

    // Idempotent: a repeated history snapshot must not double the cost.
    app.seed_cost_from_history_totals(&totals);
    assert!(
        (app.cost.total_cost - expected).abs() < 1e-4,
        "re-seeding must overwrite (not accrue), got ${:.4}",
        app.cost.total_cost
    );

    // OAuth subscription sessions are not metered per token; cost stays $0.
    let mut oauth_app = create_test_app();
    oauth_app.is_remote = true;
    oauth_app.remote_provider_name = Some("Claude".to_string());
    oauth_app.remote_provider_model = Some("claude-sonnet-4-6".to_string());
    oauth_app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::Oauth);
    oauth_app.seed_cost_from_history_totals(&totals);
    assert_eq!(oauth_app.cost.total_cost, 0.0);
}

#[test]
fn test_remote_fast_mode_tier_bills_premium_rates_and_reprices_on_toggle() {
    // `/fast on` (priority tier) bills premium per-token rates on Opus 4.6
    // ($30/$150 vs $5/$25). The pricing memo key includes the tier so toggling
    // fast mode mid-session re-resolves prices instead of reusing stale ones.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("Claude".to_string());
    app.remote_provider_model = Some("claude-opus-4-6".to_string());
    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey);

    // Each TokenUsage below simulates a separate completed API call, so reset
    // the per-call usage bookkeeping between them (a real session does this at
    // call start).
    let reset_call_state = |app: &mut App| {
        app.kv_cache.current_api_usage_recorded = false;
        app.streaming.streaming_input_tokens = 0;
        app.streaming.streaming_output_tokens = 0;
        app.streaming.streaming_cache_read_tokens = None;
        app.streaming.streaming_cache_creation_tokens = None;
    };

    // Standard tier first: 1k in / 1k out = $0.005 + $0.025 = $0.030.
    app.remote_service_tier = None;
    reset_call_state(&mut app);
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 1_000,
            output: 1_000,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    let standard_cost = app.cost.total_cost;
    assert!(
        (standard_cost - 0.030).abs() < 1e-4,
        "standard-tier cost should be ~$0.030, got ${standard_cost:.4}"
    );

    // Fast mode on: same usage now bills $0.030 + $0.150 = $0.180.
    app.remote_service_tier = Some("auto".to_string());
    reset_call_state(&mut app);
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 1_000,
            output: 1_000,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    let fast_call_cost = app.cost.total_cost - standard_cost;
    assert!(
        (fast_call_cost - 0.180).abs() < 1e-4,
        "fast-mode call cost should be ~$0.180, got ${fast_call_cost:.4}"
    );

    // Fast mode off again: pricing drops back to standard rates.
    app.remote_service_tier = None;
    reset_call_state(&mut app);
    let before = app.cost.total_cost;
    app.handle_server_event(
        crate::protocol::ServerEvent::TokenUsage {
            input: 1_000,
            output: 1_000,
            cache_read_input: None,
            cache_creation_input: None,
        },
        &mut remote,
    );
    let off_call_cost = app.cost.total_cost - before;
    assert!(
        (off_call_cost - 0.030).abs() < 1e-4,
        "post-toggle standard cost should be ~$0.030, got ${off_call_cost:.4}"
    );
}

#[test]
fn test_remote_transcript_send_uses_remote_submission_path() {
    let mut app = create_test_app();
    app.is_remote = true;
    let rt = tokio::runtime::Runtime::new().expect("runtime");

    rt.block_on(async {
        let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
        remote::apply_remote_transcript_event(
            &mut app,
            &mut remote,
            "dictated hello".to_string(),
            crate::protocol::TranscriptMode::Send,
        )
        .await
    })
    .expect("remote transcript send should succeed");

    let last = app
        .display_messages()
        .last()
        .expect("user message displayed");
    assert_eq!(last.role, "user");
    assert_eq!(last.content, "[transcription] dictated hello");
    assert!(
        app.is_processing,
        "remote send should enter processing state"
    );
    assert!(matches!(app.status, ProcessingStatus::Sending));
    assert!(
        app.current_message_id.is_some(),
        "remote request id should be assigned"
    );
    assert!(
        app.last_stream_activity.is_some(),
        "remote send should start stall timer from a real send"
    );
    assert!(
        !app.pending_turn,
        "remote transcript send must not use local pending_turn path"
    );
    assert!(
        app.input.is_empty(),
        "submitted transcript should clear input"
    );
    assert!(
        app.rate_limit_pending_message.is_some(),
        "remote send should populate retry state for the in-flight request"
    );
}

#[test]
fn remote_absolute_path_is_sent_as_a_message() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.input = "/usr/bin/env".to_string();
    app.cursor_pos = app.input.len();

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();
    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("path should submit");
    assert!(app.is_processing);
    assert!(!app.pending_turn);
    assert!(app.input.is_empty());
    assert!(
        app.display_messages
            .iter()
            .any(|message| message.content == "/usr/bin/env")
    );
}

#[test]
fn test_remote_review_shows_processing_until_split_response() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.input = "/review".to_string();
    app.cursor_pos = app.input.len();

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("/review should launch split request");

    assert!(
        app.is_processing,
        "review launch should show client processing state"
    );
    assert!(matches!(app.status, ProcessingStatus::Sending));
    assert!(app.current_message_id.is_none());
    assert_eq!(app.status_notice(), Some("Review launching".to_string()));
    assert!(app.pending_split_startup_message.is_some());
    assert_eq!(app.pending_split_label.as_deref(), Some("Review"));
    assert!(!app.pending_split_request);

    app.handle_server_event(
        crate::protocol::ServerEvent::SplitResponse {
            id: 1,
            new_session_id: "session_review_child".to_string(),
            new_session_name: "review_child".to_string(),
        },
        &mut remote,
    );

    assert!(
        !app.is_processing,
        "split response should clear transient launch state"
    );
    assert!(matches!(app.status, ProcessingStatus::Idle));
    assert!(app.processing_started.is_none());
    assert!(app.pending_split_startup_message.is_none());
    assert!(app.pending_split_label.is_none());
}

#[test]
fn test_remote_judge_shows_processing_until_split_response() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.input = "/judge".to_string();
    app.cursor_pos = app.input.len();

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("/judge should launch split request");

    assert!(
        app.is_processing,
        "judge launch should show client processing state"
    );
    assert!(matches!(app.status, ProcessingStatus::Sending));
    assert!(app.current_message_id.is_none());
    assert_eq!(app.status_notice(), Some("Judge launching".to_string()));
    assert!(app.pending_split_startup_message.is_some());
    assert_eq!(app.pending_split_label.as_deref(), Some("Judge"));
    assert!(!app.pending_split_request);

    app.handle_server_event(
        crate::protocol::ServerEvent::SplitResponse {
            id: 1,
            new_session_id: "session_judge_child".to_string(),
            new_session_name: "judge_child".to_string(),
        },
        &mut remote,
    );

    assert!(
        !app.is_processing,
        "split response should clear transient launch state"
    );
    assert!(matches!(app.status, ProcessingStatus::Idle));
    assert!(app.processing_started.is_none());
    assert!(app.pending_split_startup_message.is_none());
    assert!(app.pending_split_label.is_none());
}

#[test]
fn test_remote_fork_with_prompt_stages_split_prompt() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        app.input = "/fork explore plan b".to_string();
        app.cursor_pos = app.input.len();

        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let _guard = rt.enter();
        let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
        remote.mark_history_loaded();

        rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
            .expect("/fork <prompt> should launch split request");

        assert!(app.pending_split_prompt.is_some());
        assert_eq!(app.pending_split_label.as_deref(), Some("Prompt"));
        assert!(!app.pending_split_request);

        app.handle_server_event(
            crate::protocol::ServerEvent::SplitResponse {
                id: 1,
                new_session_id: "session_fork_prompt_child".to_string(),
                new_session_name: "fork_prompt_child".to_string(),
            },
            &mut remote,
        );

        let restored = App::restore_input_for_reload("session_fork_prompt_child")
            .expect("forked session should stage the prompt");
        assert_eq!(restored.input, "explore plan b");
        assert!(restored.submit_on_restore);
        assert!(app.pending_split_prompt.is_none());
    });
}

#[test]
fn test_remote_btw_stages_question_in_forked_session() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        app.input = "/btw what are we doing?".to_string();
        app.cursor_pos = app.input.len();

        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let _guard = rt.enter();
        let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
        remote.mark_history_loaded();

        rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
            .expect("/btw should launch split request");

        assert!(app.pending_split_prompt.is_some());

        app.handle_server_event(
            crate::protocol::ServerEvent::SplitResponse {
                id: 1,
                new_session_id: "session_btw_child".to_string(),
                new_session_name: "btw_child".to_string(),
            },
            &mut remote,
        );

        let restored = App::restore_input_for_reload("session_btw_child")
            .expect("btw fork should stage the question");
        assert_eq!(restored.input, "what are we doing?");
        assert!(restored.submit_on_restore);
    });
}

#[test]
fn test_remote_fork_without_prompt_splits_immediately() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.input = "/fork".to_string();
    app.cursor_pos = app.input.len();

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("/fork should send split request");

    assert!(app.pending_split_prompt.is_none());
    assert!(
        app.display_messages()
            .iter()
            .any(|msg| msg.content.contains("Forking session...")),
        "bare /fork should split immediately like /split"
    );
}

/// F1 is advertised by the composer footer in every mode, but the remote key
/// path had no `KeyCode::F(1)` arm at all: clients connected to a server could
/// only reach help by typing `/help`. This asserts the remote path now opens and
/// closes help exactly like the local path, without disturbing the draft.
#[test]
fn test_remote_f1_opens_and_closes_help_without_losing_the_draft() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.input = "keep this remote draft".to_string();
    app.cursor_pos = app.input.len();
    assert!(app.help_scroll.is_none());

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    rt.block_on(app.handle_remote_key(KeyCode::F(1), KeyModifiers::empty(), &mut remote))
        .expect("F1 should open help in remote mode");
    assert_eq!(app.help_scroll, Some(0), "F1 must open help remotely");
    assert_eq!(
        app.input, "keep this remote draft",
        "opening help must not touch the draft"
    );

    rt.block_on(app.handle_remote_key(KeyCode::F(1), KeyModifiers::empty(), &mut remote))
        .expect("F1 should close help in remote mode");
    assert!(
        app.help_scroll.is_none(),
        "a second F1 must close help rather than stack it"
    );
    assert_eq!(
        app.input, "keep this remote draft",
        "closing help must not touch the draft"
    );
}

/// F1 with a modifier is not the help shortcut, in either mode. Pinned so a
/// future broad `F(1)` match does not swallow Ctrl+F1-style chords.
#[test]
fn test_remote_f1_with_modifiers_does_not_open_help() {
    let mut app = create_test_app();
    app.is_remote = true;

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    rt.block_on(app.handle_remote_key(KeyCode::F(1), KeyModifiers::CONTROL, &mut remote))
        .expect("modified F1 should be handled without error");
    assert!(
        app.help_scroll.is_none(),
        "Ctrl+F1 must not open the help overlay"
    );
}
