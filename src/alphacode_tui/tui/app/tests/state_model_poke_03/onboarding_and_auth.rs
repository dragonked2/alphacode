//! Onboarding and auth regression scenarios.
use super::*;

#[test]
fn test_tui_api_key_auth_refreshes_catalog_shows_diff_without_opening_picker() {
    let _env_lock = crate::storage::lock_test_env();
    // This test publishes to the process-global bus, so it has to be
    // serialized against the other bus participants in this file.
    let _bus_guard = crate::bus::Bus::test_bus_lock();
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let provider = AuthUxStateSpaceProvider {
        authed: StdArc::new(AtomicBool::new(false)),
        refreshes: StdArc::new(AtomicUsize::new(0)),
        model: StdArc::new(StdMutex::new("pre-auth-model".to_string())),
        set_model_requests: StdArc::new(StdMutex::new(Vec::new())),
        provider_id: "state-space",
        provider_label: "StateSpace",
        models: &["state-space-alpha", "state-space-beta"],
        include_wrong_profile_first: true,
        include_generic_profile_duplicate: false,
    };
    let refreshes = provider.refreshes.clone();
    let provider: Arc<dyn Provider> = Arc::new(provider);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    let mut bus_rx = crate::bus::Bus::global().subscribe();
    while bus_rx.try_recv().is_ok() {}

    let _guard = rt.enter();
    app.start_openai_compatible_post_login_activation(
        "state-space".to_string(),
        "StateSpace".to_string(),
    );
    assert_eq!(
        app.status_notice(),
        Some("StateSpace: fetching models...".to_string())
    );
    assert!(
        app.inline_interactive_state.is_none(),
        "auth-triggered discovery should not open /model automatically"
    );

    let activation = rt.block_on(async {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), bus_rx.recv()).await {
                Ok(Ok(event @ crate::bus::BusEvent::ProviderModelActivated { .. }))
                    if matches!(
                        &event,
                        crate::bus::BusEvent::ProviderModelActivated {
                            model,
                            ..
                        } if model == "state-space-alpha"
                    ) =>
                {
                    break event;
                }
                Ok(Ok(_)) => continue,
                other => panic!("expected ProviderModelActivated event, got {other:?}"),
            }
        }
    });
    assert_eq!(
        refreshes.load(Ordering::SeqCst),
        1,
        "auth completion must refresh the model catalog exactly once"
    );

    local::handle_bus_event(&mut app, Ok(activation));
    assert!(
        app.inline_interactive_state.is_none(),
        "activation completion should still not open /model automatically"
    );
    assert_eq!(app.session.model.as_deref(), Some("state-space-alpha"));
    let last = app.display_messages.last().expect("activation message");
    assert!(last.content.contains("Added models:"));
    assert!(last.content.contains("state-space-alpha"));
    assert!(last.content.contains("state-space-beta"));
    assert!(last.content.contains("Use /model"));
    assert!(!last.content.contains("model picker is open"));

    assert!(model_context::handle_model_command(
        &mut app,
        "/model state-space-beta"
    ));
    assert_eq!(app.session.model.as_deref(), Some("state-space-beta"));
    assert_eq!(
        app.status_notice(),
        Some("Model → state-space-beta".to_string())
    );
}

#[test]
fn test_login_completed_spawns_auth_refresh_when_runtime_is_available() {
    let _env_lock = crate::storage::lock_test_env();
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let started = StdArc::new(AtomicBool::new(false));
    let completed = StdArc::new(AtomicBool::new(false));
    let provider: Arc<dyn Provider> = Arc::new(AsyncAuthRefreshingMockProvider {
        started: StdArc::clone(&started),
        completed: StdArc::clone(&completed),
        delay: Duration::from_millis(150),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    let _guard = rt.enter();
    let start = Instant::now();
    app.handle_login_completed(crate::bus::LoginCompleted {
        provider: "openrouter".to_string(),
        success: true,
        message: "OpenRouter ready".to_string(),
    });
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_millis(100),
        "login completion should not block on auth refresh, took {:?}",
        elapsed
    );

    let wait_start = Instant::now();
    while !started.load(Ordering::SeqCst) || !completed.load(Ordering::SeqCst) {
        assert!(
            wait_start.elapsed() < Duration::from_secs(2),
            "background auth refresh did not complete"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn test_model_picker_stays_usable_during_async_post_login_catalog_activation() {
    let _env_lock = crate::storage::lock_test_env();
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let logged_in = StdArc::new(StdMutex::new(false));
    let provider: Arc<dyn Provider> = Arc::new(AuthRefreshingMockProvider {
        logged_in: StdArc::clone(&logged_in),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    let mut bus_rx = crate::bus::Bus::global().subscribe();

    {
        let _guard = rt.enter();
        app.handle_login_completed(crate::bus::LoginCompleted {
            provider: "auto-import".to_string(),
            success: true,
            message: "Imported existing logins".to_string(),
        });
        app.open_model_picker();
    }

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("loading model picker should be open");
    assert!(!picker.entries.is_empty(), "existing routes remain usable during discovery");
    assert!(app.auth_catalog_refresh_pending, "showing routes must not release queued prompts");

    let ready = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let event = bus_rx.recv().await.expect("auth catalog event");
                if matches!(event, crate::bus::BusEvent::AuthCatalogRefreshReady) {
                    break event;
                }
            }
        })
        .await
        .expect("post-login activation should finish")
    });
    assert!(crate::alphacode_tui::tui::app::local::handle_bus_event(
        &mut app,
        Ok(ready)
    ));
    assert!(*logged_in.lock().unwrap());
    wait_for_model_picker_load(&mut app);

    // Completion refreshes the picker in place with the activated catalog.
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should refresh in place");
    assert!(
        picker
            .entries
            .iter()
            .any(|entry| entry.name == "test-model"),
        "provider route should appear after catalog activation"
    );
}

#[test]
fn test_login_completed_surfaces_new_provider_models_in_local_model_picker() {
    // `/model` after a login reflects process-global auth + catalog state, so
    // this has to be serialized against the tests that scope their own
    // `ALPHACODE_HOME` and auth store; otherwise a sibling test's credentials
    // decide which routes the picker keeps and the Copilot entries vanish.
    let _env_lock = crate::storage::lock_test_env();
    let mut app = create_auth_refresh_test_app();

    app.handle_login_completed(crate::bus::LoginCompleted {
        provider: "copilot".to_string(),
        success: true,
        message: "Authenticated as **octocat** via GitHub Copilot.\n\nCopilot models are now available in `/model`."
            .to_string(),
    });

    app.open_model_picker();
    wait_for_model_picker_load(&mut app);

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");

    let copilot_entry = picker
        .entries
        .iter()
        .find(|entry| entry.name == "claude-opus-4.6")
        .expect("copilot model should be shown after login");

    assert!(
        picker
            .entries
            .iter()
            .any(|entry| entry.name == "grok-code-fast-1"),
        "all newly available Copilot models should appear in /model"
    );
    assert!(copilot_entry.options.iter().any(|route| {
        route.provider == "Copilot" && route.api_method == "copilot" && route.available
    }));

    assert!(
        picker.entries[0]
            .options
            .iter()
            .any(|route| route.provider == "Copilot" && route.detail.contains("recently added")),
        "recently authenticated provider should be prioritized and marked in /model"
    );
}

#[test]
fn test_azure_login_completion_switches_local_model_without_completion() {
    let _env_lock = crate::storage::lock_test_env();
    let _guard = AzureLoginEnvGuard::save(&[
        "AZURE_OPENAI_ENDPOINT",
        "AZURE_OPENAI_MODEL",
        "AZURE_OPENAI_API_KEY",
        "AZURE_OPENAI_USE_ENTRA",
        "ALPHACODE_OPENROUTER_API_BASE",
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
        "ALPHACODE_OPENROUTER_PROVIDER_FEATURES",
        "ALPHACODE_OPENROUTER_MODEL_CATALOG",
        "ALPHACODE_OPENROUTER_AUTH_HEADER",
        "ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
        "ALPHACODE_OPENROUTER_MODEL",
        "ALPHACODE_RUNTIME_PROVIDER",
        "ALPHACODE_ACTIVE_PROVIDER",
        "ALPHACODE_INITIAL_PROVIDER_EXPLICIT",
    ]);
    crate::alphacode_core::env::set_var(
        "AZURE_OPENAI_ENDPOINT",
        "https://example.openai.azure.com",
    );
    crate::alphacode_core::env::set_var("AZURE_OPENAI_MODEL", "azure-deployment");
    crate::alphacode_core::env::set_var("AZURE_OPENAI_API_KEY", "test-key");
    crate::alphacode_core::env::set_var("AZURE_OPENAI_USE_ENTRA", "0");

    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let model = StdArc::new(StdMutex::new("old-model".to_string()));
    let auth_changed = StdArc::new(AtomicUsize::new(0));
    let complete_calls = StdArc::new(AtomicUsize::new(0));
    let provider: Arc<dyn Provider> = Arc::new(AzureLoginMockProvider {
        model: StdArc::clone(&model),
        auth_changed: StdArc::clone(&auth_changed),
        complete_calls: StdArc::clone(&complete_calls),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    // This test asserts the login-completed status notice; a brand-new-install
    // classification would let first-run onboarding overwrite it with the
    // StartChoice prompt. Pre-commit the onboarding guard so the flow never
    // starts.
    app.onboarding_startup_checked = true;
    app.onboarding_flow = Some(
        crate::alphacode_tui::tui::app::onboarding_flow::OnboardingFlow {
            phase: crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase::Done,
        },
    );
    app.diff_mode = crate::config::DiffDisplayMode::Inline;
    app.provider_session_id = Some("stale-upstream".to_string());
    app.session.provider_session_id = Some("stale-upstream".to_string());
    app.session.model = Some("old-model".to_string());

    app.handle_login_completed(crate::bus::LoginCompleted {
        provider: "Azure OpenAI".to_string(),
        success: true,
        message: "Azure OpenAI ready".to_string(),
    });

    assert_eq!(&*model.lock().unwrap(), "azure-deployment");
    assert_eq!(app.session.model.as_deref(), Some("azure-deployment"));
    assert_eq!(app.provider_session_id, None);
    assert_eq!(app.session.provider_session_id, None);
    assert_eq!(auth_changed.load(Ordering::SeqCst), 1);
    assert_eq!(complete_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        std::env::var("ALPHACODE_RUNTIME_PROVIDER").as_deref(),
        Ok("azure-openai")
    );
    assert_eq!(
        app.status_notice(),
        Some("Login: Azure OpenAI ready (azure-deployment)".to_string())
    );
}

#[test]
fn test_login_smoke_model_picker_renders_unstacked_provider_rows() {
    // The render asserts the "new" badge that `handle_login_completed` produces,
    // which is derived from process-global auth/catalog state. Serialize with the
    // tests that scope their own home and auth store, or a sibling's credentials
    // decide which rows survive the filter and the whole view renders empty.
    let _env_lock = crate::storage::lock_test_env();
    let mut app = create_login_smoke_model_app();
    app.display_messages = vec![DisplayMessage::system("seed render state")];
    app.bump_display_messages_version();
    // The "new" badge has exactly one producer - `handle_login_completed` marks
    // the freshly authenticated provider as recently added - so a smoke test that
    // never logs in cannot observe it.
    app.handle_login_completed(crate::bus::LoginCompleted {
        provider: "comtegra".to_string(),
        success: true,
        message: "Authenticated with **Comtegra GPU Cloud**.".to_string(),
    });
    app.open_model_picker();
    wait_for_model_picker_load(&mut app);

    let render_filtered = |app: &mut App, filter: &str| {
        let picker = app
            .inline_interactive_state
            .as_mut()
            .expect("model picker should be open");
        picker.filter = filter.to_string();
        App::apply_inline_interactive_filter(picker);
        let _render_lock = scroll_render_test_lock();
        let backend = ratatui::backend::TestBackend::new(180, 48);
        let mut terminal = ratatui::Terminal::new(backend).expect("failed to create test terminal");
        render_and_snap(app, &mut terminal)
    };

    // Effort-capable routes now expand into multiple rows. Render focused
    // slices so each provider remains observable without assuming the complete
    // catalog fits in one terminal viewport.
    let openai_text = render_filtered(&mut app, "gpt-5.4");
    let comtegra_text = render_filtered(&mut app, "glm-51-nvfp4");
    let copilot_text = render_filtered(&mut app, "claude-opus-4.6");
    let deepseek_text = render_filtered(&mut app, "deepseek/deepseek-v4-pro");
    let kimi_text = render_filtered(&mut app, "moonshotai/kimi-k2.5");
    let openrouter_openai_text = render_filtered(&mut app, "openai/gpt-5.5");

    assert!(
        openai_text.contains("MODEL")
            && openai_text.contains("PROVIDER")
            && openai_text.contains("METHOD"),
        "rendered /model view should include user-visible picker columns, got:\n{}",
        openai_text
    );
    assert!(
        openai_text.contains("GPT-5.4")
            && openai_text.contains("OpenAI")
            && openai_text.contains("oauth")
            && openai_text.contains("api key"),
        "OpenAI OAuth and API-key routes should be separately visible, got:\n{}",
        openai_text
    );
    let glm_row = comtegra_text
        .lines()
        .find(|line| line.starts_with('│') && line.contains("glm-51-nvfp4"))
        .unwrap_or("");
    assert!(
        glm_row.contains("Comtegra GPU Cloud")
            && glm_row.contains("api key")
            && !glm_row.contains("copilot"),
        "Comtegra GLM row should show its provider and API-key method, got row `{}` in:\n{}",
        glm_row,
        comtegra_text
    );
    assert!(
        comtegra_text.contains("glm-51-nvfp4")
            && comtegra_text.contains("Comtegra GPU Cloud")
            && comtegra_text.contains("new"),
        "Comtegra login route should be visible and marked new, got:\n{}",
        comtegra_text
    );
    assert!(
        copilot_text.contains("Claude Opus 4.6") && copilot_text.contains("Copilot"),
        "Copilot route should be visible, got:\n{}",
        copilot_text
    );
    let deepseek_rows: Vec<_> = deepseek_text
        .lines()
        .filter(|line| line.starts_with('│') && line.contains("deepseek/deepseek-v4-pro"))
        .collect();
    assert!(
        deepseek_rows.iter().any(|row| row.contains("openrouter")),
        "OpenRouter route should be visible, got:\n{}",
        deepseek_text
    );
    assert!(
        deepseek_rows.iter().all(|row| !row.contains('★')),
        "OpenRouter DeepSeek rows should not carry the recommended marker: {deepseek_rows:?}"
    );
    let kimi25_row = kimi_text
        .lines()
        .find(|line| line.starts_with('│') && line.contains("moonshotai/kimi-k2.5"))
        .expect("rendered Kimi K2.5 route");
    assert!(
        !kimi25_row.contains('★'),
        "Kimi K2.5 should not be recommended, got row `{}` in:\n{}",
        kimi25_row,
        kimi_text
    );
    let openrouter_openai_row = openrouter_openai_text
        .lines()
        .find(|line| line.starts_with('│') && line.contains("openai/gpt-5.5"))
        .unwrap_or("");
    assert!(
        openrouter_openai_row.contains("OpenRou")
            && openrouter_openai_row.contains("openrouter")
            && !openrouter_openai_row.contains("api key"),
        "OpenRouter endpoint routes should not look like native OpenAI API-key rows, got row `{}` in:\n{}",
        openrouter_openai_row,
        openrouter_openai_text
    );
    for text in [
        &openai_text,
        &comtegra_text,
        &copilot_text,
        &deepseek_text,
        &kimi_text,
        &openrouter_openai_text,
    ] {
        assert!(
            !text.contains("(2)"),
            "provider routes should not be hidden behind stacked option counts, got:\n{}",
            text
        );
    }
}

#[test]
fn test_login_picker_preview_stays_open_and_updates_filter() {
    let mut app = create_test_app();

    for c in "/login za".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("login picker preview should be open");
    assert!(picker.preview);
    assert_eq!(picker.kind, crate::alphacode_tui::tui::PickerKind::Login);
    assert_eq!(picker.filter, "za");
    assert!(
        picker
            .filtered
            .iter()
            .any(|&i| picker.entries[i].name == "Z.AI")
    );
    assert_eq!(app.input(), "/login za");
}

#[test]
fn test_login_picker_preview_enter_starts_login_flow() {
    let mut app = create_test_app();

    for c in "/login zai".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert!(app.inline_interactive_state.is_none());
    match app.pending_login {
        Some(crate::alphacode_tui::tui::app::auth::PendingLogin::ApiKeyProfile {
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
fn test_typing_login_auto_inserts_filter_space() {
    let mut app = create_test_app();

    for c in "/login".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }

    // The trailing space arms provider filtering immediately, so the next
    // keystrokes filter the login picker instead of extending the command.
    assert_eq!(app.input(), "/login ");
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("login picker preview should be open");
    assert!(picker.preview);
    assert_eq!(picker.kind, crate::alphacode_tui::tui::PickerKind::Login);
    assert_eq!(picker.filter, "");

    // A habitual manually-typed space is swallowed instead of doubling up.
    app.handle_key(KeyCode::Char(' '), KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.input(), "/login ");

    for c in "za".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    assert_eq!(app.input(), "/login za");
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("login picker preview should stay open");
    assert_eq!(picker.filter, "za");
}

#[test]
fn test_login_preview_enter_without_selection_focuses_picker_instead_of_logging_in() {
    let mut app = create_test_app();

    for c in "/login".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    // No filter and no explicit selection: Enter must not launch the first
    // provider's login flow. It focuses the picker for a deliberate choice.
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("login picker should stay open after bare Enter");
    assert!(!picker.preview, "picker should be focused (not preview)");
    assert_eq!(picker.kind, crate::alphacode_tui::tui::PickerKind::Login);
    assert!(app.pending_login.is_none());
    assert_eq!(app.input(), "");
}

#[test]
fn test_login_preview_enter_after_navigation_starts_selected_login() {
    let mut app = create_test_app();

    for c in "/login".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    // Explicit navigation makes the selection deliberate, so Enter activates.
    // Navigate to the Anthropic API key row (an offline api-key prompt flow).
    app.handle_key(KeyCode::Down, KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Down, KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert!(
        app.inline_interactive_state.is_none(),
        "picker should close after selecting a provider"
    );
    assert!(
        app.pending_login.is_some(),
        "selected provider login flow should start"
    );
}

#[test]
fn alphax_free_remote_login_delegates_activation_to_server() {
    with_temp_alphacode_home(|| {
        // This test publishes a `LoginCompleted` to the process-global bus, so
        // it has to be serialized against the tests that read that bus.
        let _bus_guard = crate::bus::Bus::test_bus_lock();
        let mut app = App::new_for_remote(None);
        let session_id = app.session.id.clone();
        let mut bus_rx = crate::bus::Bus::global().subscribe();
        while bus_rx.try_recv().is_ok() {}

        app.start_openai_compatible_post_login_activation(
            "alphax-free".to_string(),
            "Alphax Free".to_string(),
        );

        assert!(app.post_login_profile_activation_pending);
        assert_eq!(
            app.status_notice(),
            Some("Alphax Free: activating automatic route...".to_string())
        );

        let mut login_completed = None;
        while let Ok(event) = bus_rx.try_recv() {
            match event {
                crate::bus::BusEvent::LoginCompleted(login)
                    if login.provider == "Alphax Free"
                        && login.message.contains("activating for this session") =>
                {
                    login_completed = Some(login);
                }
                crate::bus::BusEvent::ProviderModelActivated {
                    session_id: activated_session,
                    ..
                } if activated_session == session_id => {
                    panic!("remote client must not activate models locally")
                }
                _ => {}
            }
        }

        let login = login_completed.expect("successful login event for server activation");
        assert!(login.success);
        app.push_display_message(DisplayMessage::system(login.message));
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(130, 35))
            .expect("test terminal");
        let rendered = render_and_snap(&app, &mut terminal);
        assert!(rendered.contains("Credentials are saved. Alphax Free is activating for this session."));
    });
}
