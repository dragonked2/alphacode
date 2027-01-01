//! Model selection regression scenarios.
use super::*;

#[test]
fn terminal_provider_error_preserves_partial_output_without_replaying_turn() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.last_submitted_input = Some("retry me".to_string());
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "retry me".to_string(),
        images: vec![],
        is_system: false,
        system_reminder: None,
        auto_retry: true,
        retry_attempts: 0,
        retry_at: None,
    });
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.current_message_id = Some(11);
    app.replace_streaming_text("Partial provider response".to_string());

    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 11,
            message: "HTTP 503 Service Unavailable: upstream timed out".to_string(),
            retry_after_secs: Some(10),
        },
        &mut remote,
    );

    assert!(app.rate_limit_pending_message.is_none());
    assert!(app.rate_limit_reset.is_none());
    assert_eq!(app.input(), "retry me");
    assert!(app.streaming.streaming_text.is_empty());

    let backend = ratatui::backend::TestBackend::new(120, 35);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered = (0..35)
        .map(|y| {
            (0..120)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Partial provider response"), "{rendered}");
    assert!(rendered.contains("503 Service Unavailable"), "{rendered}");
    assert!(!rendered.contains("Retrying in "), "{rendered}");
}

#[test]
fn alphacloud_400_restores_input_without_model_mismatch_or_resend() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    app.is_remote = true;
    app.auto_poke_incomplete_todos = true;
    app.last_submitted_input = Some("Keep working on this task".to_string());
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "Keep working on this task".to_string(),
        images: vec![],
        is_system: false,
        system_reminder: None,
        auto_retry: true,
        retry_attempts: 0,
        retry_at: None,
    });
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;

    let message = "HTTP 400 (bad request): the provider rejected the request payload.\nCommon causes: unsupported model/parameter for this endpoint.\n\nUpstream says: AlphaCloud request failed (status: 400 Bad Request).";
    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 21,
            message: message.to_owned(),
            retry_after_secs: Some(5),
        },
        &mut remote,
    );

    assert!(app.rate_limit_pending_message.is_none());
    assert!(app.rate_limit_reset.is_none());
    assert!(!app.auto_poke_incomplete_todos);
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 35)).unwrap();
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered = (0..35)
        .map(|y| {
            (0..140)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Keep working on this task"), "{rendered}");
    assert!(!rendered.contains("model/endpoint mismatch"), "{rendered}");
    assert!(!rendered.contains("Ark coding-plan"), "{rendered}");
}

#[test]
fn test_remote_fatal_model_endpoint_error_fails_fast_without_retry_budget() {
    // Volcengine Ark coding-plan endpoint returning 404 UnsupportedModel can
    // never succeed on resend, so the recovery/reconnect continuation must NOT
    // burn the auto-retry budget on it (#387).
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.auto_poke_incomplete_todos = true;
    app.queued_messages
        .push("You have 1 incomplete todo. Continue working, or update the todo tool.".to_string());
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "continue".to_string(),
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
            id: 21,
            message: "OpenAI-compatible chat request failed\n  endpoint: https://ark.cn-beijing.volces.com/api/coding/v3/chat/completions\n  model: volcengine:ark-code-latest\n  auth: ARK_API_KEY\n  status: 404 Not Found\n  response: {\"error\":{\"code\":\"UnsupportedModel\",\"message\":\"The requested model does not support the coding plan feature.\"}}".to_string(),
            retry_after_secs: None,
        },
        &mut remote,
    );

    // No retry scheduled: pending cleared immediately, no backoff timer set.
    assert!(app.rate_limit_pending_message.is_none());
    assert!(app.rate_limit_reset.is_none());
    // Auto-poke is stopped, and an actionable hint is shown.
    assert!(!app.auto_poke_incomplete_todos);
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "system" && m.content.contains("Not retrying")),
        "expected a fail-fast model/endpoint hint, got: {:?}",
        app.display_messages()
            .iter()
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
    );
    // It must not have produced a "retrying (attempt N/M)" message.
    assert!(
        !app.display_messages()
            .iter()
            .any(|m| m.content.contains("attempt 1/"))
    );
}

#[test]
fn provider_busy_does_not_restart_retry_cycle_or_claim_network_is_offline() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "continue".to_string(),
        images: vec![],
        is_system: false,
        system_reminder: None,
        auto_retry: true,
        retry_attempts: 0,
        retry_at: None,
    });
    app.is_processing = true;
    app.status = ProcessingStatus::Streaming;
    app.handle_server_event(crate::protocol::ServerEvent::Error {
        id: 15,
        message: "OpenAI-compatible chat request failed\n  timeout: 180s\n  status: 429 Too Many Requests\n  response: server_busy".into(),
        retry_after_secs: None,
    }, &mut remote);
    assert!(!matches!(
        app.status,
        ProcessingStatus::WaitingForNetwork { .. }
    ));
    assert!(app.rate_limit_pending_message.is_none());
    let text = app
        .display_messages()
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !text.to_ascii_lowercase().contains("deferred temporarily")
            && !text.to_ascii_lowercase().contains("retry in")
            && !text.to_ascii_lowercase().contains("cooldown"),
        "{text}"
    );
    assert!(!text.contains("Network appears offline"));
    assert!(!text.contains("timeout: 180s"));
    let backend = ratatui::backend::TestBackend::new(120, 35);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rendered = (0..35)
        .map(|y| {
            (0..120)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !rendered.to_ascii_lowercase().contains("deferred temporarily")
            && !rendered.to_ascii_lowercase().contains("retry in")
            && !rendered.to_ascii_lowercase().contains("cooldown"),
        "{rendered}"
    );
    assert!(!rendered.contains("Network appears offline"));
    assert!(!rendered.contains("Waiting 59s before retry"));

    app.handle_server_event(
        crate::protocol::ServerEvent::Error {
            id: 16,
            message: "OpenAI-compatible request failed: Provider request deferred\n  status: 429\n  rate limit cooldown\n\"retry_after_seconds\":12".into(),
            retry_after_secs: None,
        },
        &mut remote,
    );
    // No cooldown/limitation block: no deferral message, task stays available.
    assert!(app.rate_limit_reset.is_none());
    assert!(app.rate_limit_pending_message.is_none());
    let last = app.display_messages().last().map(|m| m.content.as_str()).unwrap_or("");
    assert!(
        !last.to_ascii_lowercase().contains("paused this request locally")
            && !last.to_ascii_lowercase().contains("deferred temporarily")
            && !last.to_ascii_lowercase().contains("cooldown"),
        "{last}"
    );
}

/// A provider guardrail refusal (e.g. Anthropic stop_reason "refusal") should
/// arm a one-keypress reroute offer to claude-opus-4-8, carrying the refused
/// payload so accepting the offer resends it on the stronger route.
#[test]
fn test_provider_guardrail_event_offers_opus_reroute_with_resend_payload() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.5".to_string());
    app.remote_model_options = vec![
        openai_oauth_route("gpt-5.5"),
        claude_oauth_route("claude-sonnet-4"),
        claude_oauth_route("claude-opus-4-8"),
    ];
    app.rate_limit_pending_message = Some(PendingRemoteMessage {
        content: "please help".to_string(),
        images: vec![],
        is_system: false,
        system_reminder: None,
        auto_retry: false,
        retry_attempts: 0,
        retry_at: None,
    });
    app.last_submitted_input = Some("please help".to_string());

    app.handle_server_event(
        crate::protocol::ServerEvent::ProviderGuardrail {
            stop_reason: Some("refusal".to_string()),
            message: "Provider guardrail stopped the response (stop_reason: refusal). The model declined to answer this request.".to_string(),
            transient_empty: false,
        },
        &mut remote,
    );

    let offer = app
        .pending_fallback_offer
        .as_ref()
        .expect("guardrail event should arm a reroute offer");
    assert_eq!(offer.selection.model, "claude-opus-4-8");
    assert_eq!(offer.selection.provider_label, "Anthropic");
    let resend = offer
        .remote_resend
        .as_ref()
        .expect("offer should capture the refused payload for resend");
    assert_eq!(resend.content, "please help");
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "system" && m.content.contains("Reroute available")),
        "reroute offer message should be shown"
    );
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "system" && m.content.contains("[guardrail]")),
        "guardrail notice itself should still be shown"
    );
}

/// The reroute offer must prefer native Anthropic auth over aggregator routes
/// that also expose claude-opus-4-8.
#[test]
fn test_guardrail_reroute_prefers_native_anthropic_route() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.5".to_string());
    app.remote_model_options = vec![
        openai_oauth_route("gpt-5.5"),
        crate::provider::ModelRoute {
            model: "claude-opus-4-8".to_string(),
            provider: "OpenRouter".to_string(),
            api_method: "openrouter".to_string(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
        claude_oauth_route("claude-opus-4-8"),
    ];

    app.handle_server_event(
        crate::protocol::ServerEvent::ProviderGuardrail {
            stop_reason: Some("refusal".to_string()),
            message: "refused".to_string(),
            transient_empty: false,
        },
        &mut remote,
    );

    let offer = app
        .pending_fallback_offer
        .as_ref()
        .expect("guardrail event should arm a reroute offer");
    assert_eq!(offer.selection.provider_label, "Anthropic");
    assert_eq!(offer.selection.api_method, "claude-oauth");
}

/// No reroute offer when the session is already on claude-opus-4-8: there is
/// nothing stronger to hop to, so only the guardrail notice should appear.
#[test]
fn test_guardrail_reroute_not_offered_when_already_on_opus() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_remote = true;
    app.remote_provider_name = Some("Anthropic".to_string());
    app.remote_provider_model = Some("claude-opus-4-8".to_string());
    app.remote_model_options = vec![
        claude_oauth_route("claude-opus-4-8"),
        claude_oauth_route("claude-sonnet-4"),
    ];

    app.handle_server_event(
        crate::protocol::ServerEvent::ProviderGuardrail {
            stop_reason: Some("refusal".to_string()),
            message: "refused".to_string(),
            transient_empty: false,
        },
        &mut remote,
    );

    assert!(
        app.pending_fallback_offer.is_none(),
        "no reroute offer when already on the reroute target"
    );
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "system" && m.content.contains("[guardrail]")),
        "guardrail notice should still be shown"
    );
}

/// No reroute offer when no claude-opus-4-8 route exists in the catalog.
#[test]
fn test_guardrail_reroute_not_offered_without_opus_route() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.5".to_string());
    app.remote_model_options = vec![openai_oauth_route("gpt-5.5"), openai_oauth_route("gpt-5.4")];

    app.handle_server_event(
        crate::protocol::ServerEvent::ProviderGuardrail {
            stop_reason: Some("refusal".to_string()),
            message: "refused".to_string(),
            transient_empty: false,
        },
        &mut remote,
    );

    assert!(app.pending_fallback_offer.is_none());
}

#[test]
fn test_remote_tui_state_prefers_cached_model_during_brief_connecting_phase() {
    let _guard = crate::storage::lock_test_env();
    let temp_home = tempfile::TempDir::new().expect("create temp home");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());

    let session_id = "session_otter_123";
    let mut session = crate::session::Session::create_with_id(
        session_id.to_string(),
        None,
        Some("remote cached model".to_string()),
    );
    session.model = Some("gpt-5.4".to_string());
    session.save().expect("save remote session");

    let app = App::new_for_remote(Some(session_id.to_string()));

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "gpt-5.4"
    );
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_name(&app),
        "openai"
    );
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::session_display_name(&app).as_deref(),
        Some("otter")
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_remote_tui_state_falls_back_to_cached_model_after_startup_phase_clears() {
    let _guard = crate::storage::lock_test_env();
    let temp_home = tempfile::TempDir::new().expect("create temp home");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp_home.path());

    let session_id = "session_otter_124";
    let mut session = crate::session::Session::create_with_id(
        session_id.to_string(),
        None,
        Some("remote cached model".to_string()),
    );
    session.model = Some("gpt-5.4".to_string());
    session.save().expect("save remote session");

    let mut app = App::new_for_remote(Some(session_id.to_string()));
    app.clear_remote_startup_phase();

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "gpt-5.4"
    );
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_name(&app),
        "openai"
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_remote_tui_state_shows_connected_after_startup_phase_clears_without_model() {
    with_neutral_remote_model_hints(|| {
        let mut app = App::new_for_remote(None);
        app.remote_session_id = Some("session_connected_123".to_string());
        app.clear_remote_startup_phase();

        assert_eq!(
            crate::alphacode_tui::tui::TuiState::provider_model(&app),
            "connected"
        );
        assert_eq!(crate::alphacode_tui::tui::TuiState::provider_name(&app), "");
    });
}

#[test]
fn test_remote_tui_state_hides_brief_connecting_phase_without_cached_model() {
    let _guard = crate::storage::lock_test_env();
    let prev_model = std::env::var_os("ALPHACODE_MODEL");
    let prev_provider = std::env::var_os("ALPHACODE_PROVIDER");
    crate::alphacode_core::env::set_var("ALPHACODE_MODEL", "unknown");
    crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");

    let app = App::new_for_remote(None);

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "connecting to server…"
    );
    assert_eq!(crate::alphacode_tui::tui::TuiState::provider_name(&app), "");

    if let Some(prev_model) = prev_model {
        crate::alphacode_core::env::set_var("ALPHACODE_MODEL", prev_model);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_MODEL");
    }
    if let Some(prev_provider) = prev_provider {
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", prev_provider);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");
    }
}

#[test]
fn test_remote_tui_state_prefers_configured_model_during_brief_connecting_phase() {
    let _guard = crate::storage::lock_test_env();
    let prev_model = std::env::var_os("ALPHACODE_MODEL");
    let prev_provider = std::env::var_os("ALPHACODE_PROVIDER");
    crate::alphacode_core::env::set_var("ALPHACODE_MODEL", "gpt-5.4");
    crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", "openai");

    let app = App::new_for_remote(None);

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "gpt-5.4"
    );
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_name(&app),
        "openai"
    );

    if let Some(prev_model) = prev_model {
        crate::alphacode_core::env::set_var("ALPHACODE_MODEL", prev_model);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_MODEL");
    }
    if let Some(prev_provider) = prev_provider {
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", prev_provider);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");
    }
}

#[test]
fn test_remote_header_keeps_known_model_during_brief_loading_session_phase() {
    // Routine bootstrap: the model is already known (session stub / config
    // hint), so a short LoadingSession phase must not flash "loading session…"
    // over it. That pre-settle churn is exactly what made spawns look unstable.
    let mut app = App::new_for_remote(None);
    app.session.model = Some("claude-fable-5".to_string());
    app.set_remote_startup_phase(
        crate::alphacode_tui::tui::app::RemoteStartupPhase::LoadingSession,
    );

    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "claude-fable-5"
    );

    // A genuinely stuck load still surfaces the phase label after the grace
    // period so the user can tell something is wrong.
    app.remote_startup_phase_started =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::provider_model(&app),
        "loading session… 5s"
    );
}

#[test]
fn test_remote_effort_identity_falls_back_to_session_model_before_history() {
    // Before the server History payload lands, remote_provider_name/model are
    // None, but the session stub already knows the model. Effort cycling must
    // work off that hint instead of reporting "not available".
    let mut app = App::new_for_remote(None);
    app.session.model = Some("claude-fable-5".to_string());
    assert!(app.remote_provider_name.is_none());
    assert!(app.remote_provider_model.is_none());

    let (provider, model) = app.remote_effort_identity();
    assert_eq!(model.as_deref(), Some("claude-fable-5"));
    let efforts = crate::alphacode_tui::tui::app::inferred_reasoning_efforts(
        provider.as_deref(),
        model.as_deref(),
    );
    assert!(
        !efforts.is_empty(),
        "pre-History effort cycling must resolve levels from the model hint"
    );
    assert!(efforts.contains(&"xhigh"));

    // Server-reported values still win once they arrive.
    app.remote_provider_name = Some("openai".to_string());
    app.remote_provider_model = Some("gpt-5.3-codex".to_string());
    let (provider, model) = app.remote_effort_identity();
    assert_eq!(provider.as_deref(), Some("openai"));
    assert_eq!(model.as_deref(), Some("gpt-5.3-codex"));
}

#[test]
fn test_info_widget_remote_openai_uses_remote_provider_for_usage_and_context() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.4".to_string());
    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::Oauth);
    app.update_context_limit_for_model("gpt-5.4");

    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);

    assert_eq!(data.provider_name.as_deref(), Some("OpenAI"));
    assert_eq!(data.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(data.context_limit, Some(1_000_000));
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIOAuth
    );
    assert_eq!(
        data.usage_info.as_ref().map(|info| info.provider),
        Some(crate::alphacode_tui::tui::info_widget::UsageProvider::OpenAI)
    );
}

#[test]
fn test_info_widget_remote_model_falls_back_to_model_provider_detection() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_model = Some("gpt-5.4".to_string());
    app.update_context_limit_for_model("gpt-5.4");

    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);

    assert_eq!(data.context_limit, Some(1_000_000));
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
    );
    assert!(
        data.usage_info.is_none(),
        "provider/model detection alone must not guess subscription billing"
    );
}

#[test]
fn test_info_widget_dark_provider_falls_back_to_accrued_cost() {
    // Providers outside the cost-accounting table (custom gateways, Gemini,
    // unknown transports) used to leave the session widget with no cost row
    // at all, even after the client had accrued real dollars for the session.
    // The dark-kind fallback must surface accrued spend instead.
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("my-custom-gateway".to_string());
    app.remote_provider_model = Some("self-hosted-24b".to_string());
    app.token_accounting.total_input_tokens = 5_000;
    app.token_accounting.total_output_tokens = 1_000;

    // No accrued spend and a non-pool model: there is genuinely nothing to
    // show, so the widget stays dark (same contract as before the fallback).
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert!(
        data.usage_info.is_none(),
        "unbilled unknown provider must stay dark"
    );

    // Once dollars were accrued for the session, the widget exposes them.
    app.cost.total_cost = 0.37;
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    let usage = data.usage_info.as_ref().expect("accrued cost must surface");
    assert_eq!(
        usage.provider,
        crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased
    );
    assert!(usage.available);
    assert!((usage.total_cost - 0.37f32).abs() < f32::EPSILON);
    assert_eq!(usage.input_tokens, 5_000);
}

#[test]
fn test_remote_super_space_routes_next_prompt_to_new_session() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        app.input = "hello from split".to_string();
        app.cursor_pos = app.input.len();

        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let _guard = rt.enter();
        let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

        rt.block_on(app.handle_remote_key(KeyCode::Char(' '), KeyModifiers::SUPER, &mut remote))
            .expect("Super+Space should arm routing");
        assert!(app.route_next_prompt_to_new_session);

        app.is_processing = true;
        app.status = ProcessingStatus::Streaming;
        app.processing_started = Some(std::time::Instant::now());
        let active_started = app.processing_started;

        rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
            .expect("armed prompt should launch split request immediately");

        assert!(!app.route_next_prompt_to_new_session);
        assert!(app.pending_split_prompt.is_some());
        assert_eq!(app.pending_split_label.as_deref(), Some("Prompt"));
        assert!(!app.pending_split_request);
        assert!(app.is_processing);
        assert!(matches!(app.status, ProcessingStatus::Streaming));
        assert_eq!(app.processing_started, active_started);
        assert!(app.current_message_id.is_none());

        app.handle_server_event(
            crate::protocol::ServerEvent::SplitResponse {
                id: 1,
                new_session_id: "session_prompt_child".to_string(),
                new_session_name: "prompt_child".to_string(),
            },
            &mut remote,
        );

        let restored = App::restore_input_for_reload("session_prompt_child")
            .expect("new prompt session should have startup submission saved");
        assert_eq!(restored.input, "hello from split");
        assert!(restored.submit_on_restore);
        assert!(restored.pending_images.is_empty());
        assert!(app.pending_split_prompt.is_none());
        assert!(app.pending_split_label.is_none());
    });
}

#[test]
fn effort_acknowledgments_preserve_confirmed_state_and_ignore_older_requests() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_reasoning_effort = Some("high".into());
    app.note_remote_effort_request(19, "low".into());
    app.note_remote_effort_request(20, "xhigh".into());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    assert!(app.handle_server_event(
        crate::protocol::ServerEvent::ReasoningEffortChanged {
            id: 19,
            effort: Some("low".into()),
            error: None
        },
        &mut remote
    ));
    assert_eq!(app.remote_reasoning_effort.as_deref(), Some("low"));
    assert_eq!(
        app.remote_requested_reasoning_effort.as_ref().map(|v| v.0),
        Some(20)
    );
    assert!(app.handle_server_event(
        crate::protocol::ServerEvent::ReasoningEffortChanged {
            id: 20,
            effort: None,
            error: Some("unsupported".into())
        },
        &mut remote
    ));
    assert_eq!(app.remote_reasoning_effort.as_deref(), Some("low"));
    assert!(app.remote_requested_reasoning_effort.is_none());
    app.note_remote_effort_request(21, "medium".into());
    assert!(app.handle_server_event(
        crate::protocol::ServerEvent::ReasoningEffortChanged {
            id: 21,
            effort: Some("medium".into()),
            error: None
        },
        &mut remote
    ));
    assert_eq!(app.remote_reasoning_effort.as_deref(), Some("medium"));
    assert!(app.remote_requested_reasoning_effort.is_none());
    assert!(!app.handle_server_event(
        crate::protocol::ServerEvent::ReasoningEffortChanged {
            id: 19,
            effort: Some("high".into()),
            error: None
        },
        &mut remote
    ));
    assert_eq!(app.remote_reasoning_effort.as_deref(), Some("medium"));
}

#[test]
fn effort_controls_use_remote_capabilities_and_do_not_mutate_the_local_stand_in() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("anthropic".into());
    app.remote_provider_model = Some("claude-sonnet-4-6".into());
    app.remote_reasoning_effort = Some("high".into());
    let suggestions = app.get_suggestions_for("/effort ");
    assert!(
        suggestions
            .iter()
            .any(|(command, _)| command == "/effort swarm-deep")
    );
    assert!(
        suggestions
            .iter()
            .any(|(command, _)| command == "/effort default")
    );
    assert!(
        !suggestions
            .iter()
            .any(|(command, _)| command == "/effort minimal")
    );
    let before = app.provider.reasoning_effort();
    app.cycle_effort(-1);
    assert_eq!(app.provider.reasoning_effort(), before);
    assert_eq!(app.remote_reasoning_effort.as_deref(), Some("high"));
    assert!(app.status_notice().unwrap_or_default().contains("Connect"));
}

#[test]
fn saving_local_effort_replaces_stale_session_effort_with_the_effective_value() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.session.reasoning_effort = Some("swarm-deep".into());
        app.persist_local_reasoning_effort();
        let effective = app.provider.reasoning_effort();
        assert_eq!(app.session.reasoning_effort, effective);
        let persisted =
            crate::session::Session::load(&app.session.id).expect("reload saved session");
        assert_eq!(persisted.reasoning_effort, effective);
        crate::alphacode_app_core::session_effort::forget_session_effort(&app.session.id);
    });
}

#[test]
fn effort_requests_survive_initial_history_but_not_a_session_switch() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_session_id = None;
        app.note_remote_effort_request(5, "high".into());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = rt.enter();
        let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
        let history = |id, session: &str| {
            serde_json::from_value::<crate::protocol::ServerEvent>(
                serde_json::json!({"type":"history", "id":id, "session_id":session, "messages":[]}),
            )
            .expect("minimal history payload")
        };
        app.handle_server_event(history(1, "effort_initial_attach"), &mut remote);
        assert!(app.remote_effort_requests.contains(&5));
        assert!(app.handle_server_event(
            crate::protocol::ServerEvent::ReasoningEffortChanged {
                id: 5,
                effort: Some("high".into()),
                error: None
            },
            &mut remote
        ));
        assert_eq!(app.remote_reasoning_effort.as_deref(), Some("high"));
        app.note_remote_effort_request(6, "low".into());
        app.handle_server_event(history(2, "effort_different_session"), &mut remote);
        assert!(app.remote_effort_requests.is_empty());
        assert!(!app.handle_server_event(
            crate::protocol::ServerEvent::ReasoningEffortChanged {
                id: 6,
                effort: Some("low".into()),
                error: None
            },
            &mut remote
        ));
        assert!(app.remote_reasoning_effort.is_none());
    });
}

#[test]
fn tool_policy_errors_do_not_offer_provider_fallback() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".into());
    app.remote_provider_model = Some("gpt-5.5".into());
    app.remote_model_options = vec![
        openai_oauth_route("gpt-5.5"),
        claude_oauth_route("claude-sonnet-4"),
    ];
    assert!(!app.offer_fallback_after_error("Tool 'write' is not allowed"));
    assert!(app.pending_fallback_offer.is_none());
}
