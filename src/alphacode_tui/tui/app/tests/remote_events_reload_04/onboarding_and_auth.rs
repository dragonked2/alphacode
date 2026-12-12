//! Onboarding and auth regression scenarios.
use super::*;

/// The motivating scenario: a remote session's OpenAI OAuth session expires
/// (token refresh fails, non-retryable), and a working Claude OAuth route
/// exists. The terminal error should arm a one-keypress fallback offer that
/// carries the failed payload for resend.
#[test]
fn test_remote_auth_error_arms_fallback_offer_with_resend_payload() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();

    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.5".to_string());
    app.remote_model_options = vec![
        openai_oauth_route("gpt-5.5"),
        openai_oauth_route("gpt-5.4"),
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
            id: 21,
            message: "OpenAI token refresh failed; run /login to re-authenticate: {\"error\":{\"message\":\"Your session has ended. Please log in again.\",\"type\":\"invalid_request_error\",\"code\":\"refresh_token_invalidated\"}}".to_string(),
            retry_after_secs: None,
        },
        &mut remote,
    );

    let offer = app
        .pending_fallback_offer
        .as_ref()
        .expect("terminal auth error should arm a fallback offer");
    // A credential failure must not offer a sibling model behind the same
    // broken OpenAI login; it must hop to the working Anthropic route.
    assert_eq!(offer.selection.provider_label, "Anthropic");
    let resend = offer
        .remote_resend
        .as_ref()
        .expect("remote offer should capture the failed payload");
    assert_eq!(resend.content, "hi");
    assert_eq!(resend.raw_input.as_deref(), Some("hi"));
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "system" && m.content.contains("Fallback available")),
        "offer message should be shown"
    );
}

#[test]
fn test_openai_compatible_login_preserves_profile_for_runtime_activation() {
    let mut app = create_test_app();

    app.start_login_provider(crate::provider_catalog::ZAI_LOGIN_PROVIDER);

    match app.pending_login {
        Some(crate::alphacode_tui::tui::app::PendingLogin::ApiKeyProfile {
            provider,
            openai_compatible_profile: Some(profile),
            ..
        }) => {
            assert_eq!(provider, "Z.AI");
            assert_eq!(profile.id, crate::provider_catalog::ZAI_PROFILE.id);
        }
        ref other => panic!("unexpected pending login state: {other:?}"),
    }
}

#[test]
fn test_tui_login_providers_have_real_tui_handlers() {
    // `start_login_provider` crosses the process-global bus for providers that
    // skip the interactive prompt (KingoRouter auto-saves its bundled key and
    // then publishes a `LoginCompleted`). Without this guard the loop leaks
    // that event into whatever other test is subscribed to the global bus,
    // which is exactly how an unrelated `LoginCompleted { provider: "KingoRouter
    // Free", success: false }` used to fail the Cerebras paste-key lifecycle
    // test under `--test-threads=4`. Hold the lock for the whole body, and
    // settle the scratch home first so nothing takes the env lock while the
    // bus lock is held (the established order is env-then-bus).
    ensure_test_alphacode_home_if_unset();
    let _bus_guard = crate::bus::Bus::test_bus_lock();
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
    let _guard = runtime.enter();
    let unsupported_needles = [
        "CLI-only",
        "only available from the CLI",
        "currently CLI-only",
    ];

    for provider in crate::provider_catalog::tui_login_providers() {
        let mut app = create_test_app();

        app.start_login_provider(provider);

        let rendered_messages = app
            .display_messages()
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for needle in unsupported_needles {
            assert!(
                !rendered_messages.contains(needle),
                "TUI-visible login provider `{}` emitted unsupported surface message `{}`: {}",
                provider.id,
                needle,
                rendered_messages
            );
        }
    }
}

#[test]
fn test_info_widget_remote_openai_billing_follows_resolved_credential() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.4".to_string());
    app.token_accounting.total_input_tokens = 12_000;
    app.token_accounting.total_output_tokens = 3_400;

    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey);
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIApiKey
    );
    let usage = data.usage_info.as_ref().expect("OpenAI API cost info");
    assert_eq!(
        usage.provider,
        crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased
    );
    assert_eq!(usage.input_tokens, 12_000);
    assert_eq!(usage.output_tokens, 3_400);

    app.remote_resolved_credential =
        Some(crate::alphacode_provider_core::ResolvedCredential::Oauth);
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIOAuth
    );
    assert_eq!(
        data.usage_info.as_ref().map(|usage| usage.provider),
        Some(crate::alphacode_tui::tui::info_widget::UsageProvider::OpenAI)
    );

    app.remote_resolved_credential = None;
    app.session.route_api_method = None;
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::Unknown
    );
    assert!(data.usage_info.is_none());
}

#[test]
fn test_info_widget_remote_openai_uses_explicit_route_when_credential_is_missing() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("OpenAI".to_string());
    app.remote_provider_model = Some("gpt-5.4".to_string());
    app.remote_resolved_credential = None;

    app.session.route_api_method = Some("openai-api-key".to_string());
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIApiKey
    );
    assert_eq!(
        data.usage_info.as_ref().map(|usage| usage.provider),
        Some(crate::alphacode_tui::tui::info_widget::UsageProvider::CostBased)
    );

    app.session.route_api_method = Some("openai-oauth".to_string());
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::OpenAIOAuth
    );
    assert_eq!(
        data.usage_info.as_ref().map(|usage| usage.provider),
        Some(crate::alphacode_tui::tui::info_widget::UsageProvider::OpenAI)
    );
}

#[test]
fn test_anthropic_api_cost_accounts_for_split_cache_tokens() {
    // Anthropic reports usage with *split* accounting: `input_tokens` already
    // excludes cache-read and cache-creation tokens. The cost figure must
    //   - bill fresh input at the input rate,
    //   - bill cache-read tokens at the (cheaper) cache-read rate WITHOUT also
    //     subtracting them from the fresh input (double subtraction), and
    //   - bill cache-creation (cache-write) tokens, which Anthropic charges at a
    //     premium over the input rate.
    let _guard = crate::storage::lock_test_env();
    let saved_runtime = std::env::var_os("ALPHACODE_RUNTIME_PROVIDER");
    crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", "claude-api");
    crate::alphacode_base::auth::AuthStatus::invalidate_cache();

    // claude-sonnet-4-6 API pricing: input $3/Mtok, output $15/Mtok,
    // cache-read $0.30/Mtok. Cache-write (1h TTL) is billed at 2x input = $6/Mtok.
    let mut app = create_named_provider_test_app("anthropic", "claude-sonnet-4-6");
    crate::provider::anthropic::set_cache_ttl_1h(true);

    // A representative cold turn: most of the prompt is freshly written to cache,
    // a little is read back, and only a small uncached remainder is fresh input.
    app.streaming.streaming_input_tokens = 1_000; // uncached fresh input
    app.streaming.streaming_cache_read_tokens = Some(40_000); // served from cache
    app.streaming.streaming_cache_creation_tokens = Some(100_000); // written to cache (premium)
    app.streaming.streaming_output_tokens = 2_000;
    app.update_cost_impl();

    // Expected:
    //   fresh input:    1_000  * $3   / 1e6 = $0.003
    //   output:         2_000  * $15  / 1e6 = $0.030
    //   cache read:    40_000  * $0.3 / 1e6 = $0.012
    //   cache write:  100_000  * $6   / 1e6 = $0.600
    //   total                                = $0.645
    let expected = 0.003 + 0.030 + 0.012 + 0.600;
    assert!(
        (app.cost.total_cost - expected).abs() < 1e-4,
        "anthropic split-accounting cost should be ~${expected:.4}, got ${:.4}",
        app.cost.total_cost
    );

    if let Some(value) = saved_runtime {
        crate::alphacode_core::env::set_var("ALPHACODE_RUNTIME_PROVIDER", value);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
    }
    crate::alphacode_base::auth::AuthStatus::invalidate_cache();
}

#[test]
fn test_info_widget_local_gemini_shows_oauth_auth_method() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().expect("create temp dir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let path = crate::alphacode_base::auth::gemini::tokens_path().expect("gemini tokens path");
    crate::storage::write_json_secret(
        &path,
        &serde_json::json!({
            "access_token": "at-123",
            "refresh_token": "rt-456",
            "expires_at": 4102444800000i64,
            "email": "user@example.com"
        }),
    )
    .expect("write gemini tokens");
    crate::alphacode_base::auth::AuthStatus::invalidate_cache();

    let app = create_gemini_test_app();
    let data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);

    assert_eq!(data.provider_name.as_deref(), Some("gemini"));
    assert_eq!(data.model.as_deref(), Some("gemini-2.5-pro"));
    assert_eq!(
        data.auth_method,
        crate::alphacode_tui::tui::info_widget::AuthMethod::GeminiOAuth
    );
    assert!(data.usage_info.is_none());

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
    crate::alphacode_base::auth::AuthStatus::invalidate_cache();
}

#[test]
fn test_credential_failure_breaker_trips_after_consecutive_auth_errors() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    // Auto-poke on with an auto-retryable pending message: this is the
    // runaway-loop shape that produced thousands of 401s per session.
    app.auto_poke_incomplete_todos = true;

    for attempt in 0..App::CREDENTIAL_FAILURE_BREAKER_THRESHOLD {
        app.rate_limit_pending_message = Some(PendingRemoteMessage {
            content: "poke".to_string(),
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
                id: 100 + u64::from(attempt),
                message: "401 Unauthorized: invalid api key".to_string(),
                retry_after_secs: None,
            },
            &mut remote,
        );
    }

    assert!(
        app.rate_limit_pending_message.is_none(),
        "breaker must clear the pending auto-retry"
    );
    assert!(
        !app.auto_poke_incomplete_todos,
        "breaker must disable auto-poke"
    );
    assert!(app.overnight_auto_poke.is_none());
    assert_eq!(app.consecutive_credential_failures, 0);
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.role == "error" && m.content.contains("Stopped automatic retries")),
        "breaker must surface an actionable stop message"
    );
}

#[test]
fn test_credential_failure_breaker_streak_resets_on_other_errors() {
    let mut app = create_test_app();

    assert!(!app.note_error_for_credential_breaker("401 unauthorized"));
    assert!(!app.note_error_for_credential_breaker("invalid api key"));
    // A non-credential error resets the streak: mixed transient failures must
    // not trip the breaker.
    assert!(!app.note_error_for_credential_breaker("500 internal server error"));
    assert_eq!(app.consecutive_credential_failures, 0);
    assert!(!app.note_error_for_credential_breaker("401 unauthorized"));
    assert!(!app.note_error_for_credential_breaker("token expired"));
    assert!(app.note_error_for_credential_breaker("unauthorized"));
}

#[test]
fn test_credential_failure_breaker_resets_on_turn_success() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    assert!(!app.note_error_for_credential_breaker("401 unauthorized"));
    assert!(!app.note_error_for_credential_breaker("401 unauthorized"));

    app.is_processing = true;
    app.current_message_id = Some(7);
    app.handle_server_event(crate::protocol::ServerEvent::Done { id: 7 }, &mut remote);

    assert_eq!(
        app.consecutive_credential_failures, 0,
        "a successful turn must reset the credential-failure streak"
    );
}
