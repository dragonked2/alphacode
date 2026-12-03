//! Input and commands regression scenarios.
use super::*;

#[test]
fn test_tui_cerebras_paste_key_lifecycle_has_no_degraded_success_messages() {
    let _env_lock = crate::storage::lock_test_env();
    // This test reads the process-global bus, so it has to be serialized
    // against the other bus participants in this file.
    let _bus_guard = crate::bus::Bus::test_bus_lock();
    let _guard = AzureLoginEnvGuard::save(&[
        "CEREBRAS_API_KEY",
        "ALPHACODE_OPENROUTER_API_BASE",
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
        "ALPHACODE_OPENROUTER_PROVIDER_FEATURES",
        "ALPHACODE_OPENROUTER_MODEL_CATALOG",
        "ALPHACODE_OPENROUTER_AUTH_HEADER",
        "ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
        "ALPHACODE_RUNTIME_PROVIDER",
        "ALPHACODE_ACTIVE_PROVIDER",
        "ALPHACODE_INITIAL_PROVIDER_EXPLICIT",
    ]);
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let fake_provider = AuthUxStateSpaceProvider {
        authed: StdArc::new(AtomicBool::new(false)),
        refreshes: StdArc::new(AtomicUsize::new(0)),
        model: StdArc::new(StdMutex::new("gpt-5.5".to_string())),
        set_model_requests: StdArc::new(StdMutex::new(Vec::new())),
        provider_id: "cerebras",
        provider_label: "Cerebras",
        models: &["qwen-3-235b-a22b-instruct-2507", "llama3.1-8b"],
        include_wrong_profile_first: true,
        include_generic_profile_duplicate: true,
    };
    let refreshes = fake_provider.refreshes.clone();
    let set_model_requests = fake_provider.set_model_requests.clone();
    let provider: Arc<dyn Provider> = Arc::new(fake_provider);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    let mut bus_rx = crate::bus::Bus::global().subscribe();
    while bus_rx.try_recv().is_ok() {}

    app.start_login_provider(
        crate::provider_catalog::resolve_login_provider("cerebras")
            .expect("Cerebras login provider"),
    );

    let prompt = app
        .display_messages
        .last()
        .expect("login prompt")
        .content
        .clone();
    assert!(prompt.contains("Cerebras API Key"), "{prompt}");
    assert!(
        prompt.contains("Stored variable: CEREBRAS_API_KEY"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Endpoint: https://api.cerebras.ai/v1"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Suggested default model: gpt-oss-120b"),
        "{prompt}"
    );
    assert!(prompt.contains("Paste your API key below"), "{prompt}");

    let pending = app
        .pending_login
        .take()
        .expect("pending Cerebras key login");
    let _runtime_guard = rt.enter();
    app.handle_login_input(pending, "test-cerebras-key".to_string());

    let mut saw_saved = false;
    let mut saw_catalog_started = false;
    let mut saw_activation = false;
    let mut saw_catalog_ready = false;
    let mut login_success_events = 0;
    let mut login_failure_events = 0;
    let mut catalog_warning_events = 0;
    let mut activation_events = 0;
    rt.block_on(async {
        while !(saw_saved && saw_catalog_started && saw_activation && saw_catalog_ready) {
            match tokio::time::timeout(Duration::from_secs(2), bus_rx.recv()).await {
                Ok(Ok(crate::bus::BusEvent::LoginCompleted(login))) => {
                    if login.success {
                        login_success_events += 1;
                    } else {
                        login_failure_events += 1;
                    }
                    assert!(login.success, "unexpected failed login event: {login:?}");
                    assert_eq!(login.provider, "Cerebras");
                    assert!(login.message.contains("Cerebras API key saved."));
                    assert!(
                        login
                            .message
                            .contains("Stored at ~/.config/alphacode/cerebras.env.")
                    );
                    assert!(login.message.contains("Fetching the model catalog."));
                    assert!(!login.message.contains("did not switch models"));
                    app.handle_login_completed(login);
                    saw_saved = true;
                }
                Ok(Ok(crate::bus::BusEvent::UiActivity(activity))) => {
                    if activity.message.contains("Auth Model Catalog Warning") {
                        catalog_warning_events += 1;
                    }
                    assert!(
                        !activity.message.contains("Auth Model Catalog Warning"),
                        "unexpected warning activity: {}",
                        activity.message
                    );
                    assert!(
                        !activity.message.contains("did not switch models"),
                        "unexpected degraded activity: {}",
                        activity.message
                    );
                    if activity.message.contains("Model Discovery Started") {
                        saw_catalog_started = true;
                    }
                    local::handle_bus_event(
                        &mut app,
                        Ok(crate::bus::BusEvent::UiActivity(activity)),
                    );
                }
                Ok(Ok(event @ crate::bus::BusEvent::ProviderModelActivated { .. }))
                    if matches!(
                        &event,
                        crate::bus::BusEvent::ProviderModelActivated {
                            provider_key: Some(key),
                            ..
                        } if key == "cerebras"
                    ) =>
                {
                    activation_events += 1;
                    if let crate::bus::BusEvent::ProviderModelActivated {
                        model,
                        provider_key,
                        message,
                        ..
                    } = &event
                    {
                        assert_eq!(model, "qwen-3-235b-a22b-instruct-2507");
                        assert_eq!(provider_key.as_deref(), Some("cerebras"));
                        assert!(message.contains("Cerebras is ready."), "{message}");
                        assert!(!message.contains("wrong-profile-first"), "{message}");
                    }
                    local::handle_bus_event(&mut app, Ok(event));
                    saw_activation = true;
                }
                Ok(Ok(event @ crate::bus::BusEvent::AuthCatalogRefreshReady)) => {
                    local::handle_bus_event(&mut app, Ok(event));
                    saw_catalog_ready = true;
                }
                Ok(Ok(_)) => {}
                other => panic!("expected local Cerebras auth lifecycle event, got {other:?}"),
            }
        }
    });

    while let Ok(event) = bus_rx.try_recv() {
        match event {
            crate::bus::BusEvent::LoginCompleted(login) => {
                if login.success {
                    login_success_events += 1;
                } else if login.provider == "Cerebras" {
                    panic!("late failed login event after successful auth: {login:?}");
                }
            }
            crate::bus::BusEvent::UiActivity(activity) => {
                if activity.message.contains("Auth Model Catalog Warning") {
                    panic!(
                        "late warning activity after successful auth: {}",
                        activity.message
                    );
                }
                assert!(
                    !activity.message.contains("did not switch models"),
                    "late degraded activity after successful auth: {}",
                    activity.message
                );
            }
            crate::bus::BusEvent::ProviderModelActivated {
                model,
                provider_key,
                message,
                ..
            } => {
                activation_events += 1;
                assert_eq!(model, "qwen-3-235b-a22b-instruct-2507");
                assert_eq!(provider_key.as_deref(), Some("cerebras"));
                assert!(message.contains("Cerebras is ready."), "{message}");
            }
            event @ crate::bus::BusEvent::AuthCatalogRefreshReady => {
                local::handle_bus_event(&mut app, Ok(event));
            }
            _ => {}
        }
    }

    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(
        login_success_events, 1,
        "expected exactly one successful login event"
    );
    assert_eq!(
        login_failure_events, 0,
        "happy auth must not publish failed login events"
    );
    assert_eq!(
        catalog_warning_events, 0,
        "happy auth must not publish catalog warnings"
    );
    assert_eq!(
        activation_events, 1,
        "expected exactly one provider activation event"
    );
    assert_eq!(
        app.session.model.as_deref(),
        Some("qwen-3-235b-a22b-instruct-2507")
    );
    assert_eq!(app.session.provider_key.as_deref(), Some("cerebras"));
    assert_eq!(
        set_model_requests.lock().unwrap().as_slice(),
        ["cerebras:qwen-3-235b-a22b-instruct-2507"],
        "post-login activation must preserve the authenticated Cerebras route instead of switching a bare model"
    );
    let transcript = app
        .display_messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    for forbidden in [
        "Auth Model Catalog Warning",
        "did not switch models",
        "contained no selectable",
        "Saved the API key and fetched the model catalog, but",
        "Login: Cerebras failed",
        "wrong-profile-first",
    ] {
        assert!(
            !transcript.contains(forbidden),
            "transcript contained forbidden degraded-success marker `{forbidden}`:\n{transcript}"
        );
    }

    set_model_requests.lock().unwrap().clear();
    app.open_model_picker();
    wait_for_model_picker_load(&mut app);
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should open after Cerebras auth");
    let qwen_entry = picker
        .entries
        .iter()
        .find(|entry| entry.name == "qwen-3-235b-a22b-instruct-2507")
        .expect("selected Cerebras model should be visible in /model");
    assert_eq!(
        picker
            .entries
            .iter()
            .filter(|entry| entry.name == "qwen-3-235b-a22b-instruct-2507")
            .count(),
        1,
        "Cerebras model picker should not show duplicate rows for the selected model"
    );
    assert!(qwen_entry.options.iter().any(|route| {
        route.provider == "Cerebras"
            && route.api_method == "openai-compatible:cerebras"
            && route.available
    }));
    assert!(
        !qwen_entry
            .options
            .iter()
            .any(|route| route.api_method == "openai-compatible"),
        "generic direct route should be de-duplicated in favor of the Cerebras profile route"
    );
    let llama_idx = picker
        .entries
        .iter()
        .position(|entry| entry.name == "llama3.1-8b")
        .expect("alternate Cerebras model should be visible in /model");
    let llama_entry = &picker.entries[llama_idx];
    assert_eq!(
        picker
            .entries
            .iter()
            .filter(|entry| entry.name == "llama3.1-8b")
            .count(),
        1,
        "Cerebras model picker should not show duplicate rows for alternate models"
    );
    assert!(llama_entry.options.iter().any(|route| {
        route.provider == "Cerebras"
            && route.api_method == "openai-compatible:cerebras"
            && route.available
    }));
    let llama_cerebras_option = llama_entry
        .options
        .iter()
        .position(|route| {
            route.provider == "Cerebras"
                && route.api_method == "openai-compatible:cerebras"
                && route.available
        })
        .expect("alternate model should expose its authenticated Cerebras route");
    assert!(
        !llama_entry
            .options
            .iter()
            .any(|route| route.api_method == "openai-compatible"),
        "generic direct route should be de-duplicated in favor of the Cerebras profile route"
    );
    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&idx| idx == llama_idx)
        .expect("alternate Cerebras model should be selectable in filtered picker list");

    let picker = app.inline_interactive_state.as_mut().unwrap();
    picker.selected = filtered_pos;
    picker.entries[llama_idx].selected_option = llama_cerebras_option;
    picker.column = picker.max_navigable_column();
    app.handle_inline_interactive_key(KeyCode::Enter, KeyModifiers::empty())
        .expect("Cerebras picker selection should switch models");

    assert_eq!(app.session.model.as_deref(), Some("llama3.1-8b"));
    assert_eq!(app.session.provider_key.as_deref(), Some("cerebras"));
    assert_eq!(app.provider.model(), "llama3.1-8b");
    assert_eq!(
        set_model_requests.lock().unwrap().as_slice(),
        ["cerebras:llama3.1-8b"],
        "model picker must route post-auth switches through the authenticated Cerebras profile"
    );
}

#[test]
fn test_tui_openai_compatible_empty_catalog_does_not_switch_to_profile_default() {
    let _env_lock = crate::storage::lock_test_env();
    // This test publishes to and reads from the process-global bus, so it has
    // to be serialized against the other bus participants in this file.
    let _bus_guard = crate::bus::Bus::test_bus_lock();
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let refreshes = StdArc::new(AtomicUsize::new(0));
    let set_model_attempts = StdArc::new(AtomicUsize::new(0));
    let provider: Arc<dyn Provider> = Arc::new(EmptyPostLoginCatalogProvider {
        refreshes: StdArc::clone(&refreshes),
        set_model_attempts: StdArc::clone(&set_model_attempts),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    let mut bus_rx = crate::bus::Bus::global().subscribe();
    while bus_rx.try_recv().is_ok() {}

    let _guard = rt.enter();
    app.start_openai_compatible_post_login_activation(
        "cerebras".to_string(),
        "Cerebras".to_string(),
    );

    let activity = rt.block_on(async {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), bus_rx.recv()).await {
                Ok(Ok(crate::bus::BusEvent::ProviderModelActivated { .. })) => {
                    panic!("empty catalog must not activate a provider model")
                }
                Ok(Ok(crate::bus::BusEvent::LoginCompleted(login))) => {
                    panic!("empty local catalog must not publish final login failure: {login:?}")
                }
                Ok(Ok(crate::bus::BusEvent::UiActivity(activity)))
                    if activity.message.contains("Model Discovery Still Updating") =>
                {
                    break activity;
                }
                Ok(Ok(_)) => continue,
                other => panic!("expected pending catalog activity, got {other:?}"),
            }
        }
    });

    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(
        set_model_attempts.load(Ordering::SeqCst),
        0,
        "post-login activation must not try the metadata default when the catalog has no selectable route"
    );
    assert!(activity.message.contains("Saved credentials are active"));
    assert!(activity.message.contains("Alphacode is still processing"));
    assert!(!activity.message.contains("did not switch models"));
    assert!(!activity.message.contains("documented default"));
    assert!(!activity.message.contains("qwen-3-coder-480b"));
}

#[test]
fn test_tui_openai_compatible_local_refresh_failure_is_pending_not_final_failure() {
    let _env_lock = crate::storage::lock_test_env();
    // This test reads the process-global bus and fails on any `LoginCompleted`
    // it sees, so it has to be serialized against the tests that publish one.
    let _bus_guard = crate::bus::Bus::test_bus_lock();
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let refreshes = StdArc::new(AtomicUsize::new(0));
    let set_model_attempts = StdArc::new(AtomicUsize::new(0));
    let provider: Arc<dyn Provider> = Arc::new(FailingPostLoginCatalogProvider {
        refreshes: StdArc::clone(&refreshes),
        set_model_attempts: StdArc::clone(&set_model_attempts),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    let mut bus_rx = crate::bus::Bus::global().subscribe();
    while bus_rx.try_recv().is_ok() {}

    let _guard = rt.enter();
    app.start_openai_compatible_post_login_activation(
        "cerebras".to_string(),
        "Cerebras".to_string(),
    );

    let activity = rt.block_on(async {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), bus_rx.recv()).await {
                Ok(Ok(crate::bus::BusEvent::ProviderModelActivated { .. })) => {
                    panic!("failing local refresh must not activate a provider model")
                }
                Ok(Ok(crate::bus::BusEvent::LoginCompleted(login))) => {
                    panic!(
                        "local refresh failure must not publish a final login failure while server auth-change recovery can still finish: {login:?}"
                    )
                }
                Ok(Ok(crate::bus::BusEvent::UiActivity(activity)))
                    if activity.message.contains("Model Discovery Still Updating") =>
                {
                    break activity;
                }
                Ok(Ok(_)) => continue,
                other => panic!("expected pending catalog activity, got {other:?}"),
            }
        }
    });

    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(
        set_model_attempts.load(Ordering::SeqCst),
        0,
        "local refresh failure must not try to switch models from an unavailable catalog"
    );
    assert!(activity.message.contains("Saved credentials are active"));
    assert!(
        activity
            .message
            .contains("server auth-change catalog refresh")
    );
    assert!(activity.message.contains("fixture refresh failed"));
    assert!(!activity.message.contains("Login: failed"));
    assert!(!activity.message.contains("Unable to sign in"));
    assert!(!activity.message.contains("did not switch models"));
}

#[test]
fn test_btw_forks_even_when_turn_is_in_progress() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_processing = true;

        assert!(commands::handle_session_command(
            &mut app,
            "/btw should this fork context?"
        ));

        assert!(app.is_processing, "parent turn should keep running");
        assert!(app.queued_messages().is_empty());
        assert!(app.hidden_queued_system_messages.is_empty());
        assert!(app.display_messages().iter().any(|msg| {
            msg.content.contains("created for the next prompt")
                || msg.content.contains("Next prompt launched in")
        }));
    });
}

#[test]
fn test_finish_turn_challenges_confidence_spike_once() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                id: "todo-1".to_string(),
                content: "Validate provider result".to_string(),
                status: "completed".to_string(),
                priority: "high".to_string(),
                confidence: Some(100),
                completion_confidence: Some(100),
                confidence_history: vec![70, 100],
                ..Default::default()
            }],
        )
        .expect("save todos");

        app.auto_poke_incomplete_todos = true;
        app.is_processing = true;
        local::finish_turn(&mut app);

        assert!(app.auto_poke_incomplete_todos);
        assert!(app.todo_confidence_spike_challenged);
        assert!(app.pending_queued_dispatch);
        assert_eq!(app.queued_messages.len(), 1);
        assert!(
            app.queued_messages[0]
                .starts_with(crate::todo::TODO_CONFIDENCE_SPIKE_CONTINUATION_MESSAGE)
        );
        assert!(
            app.display_messages()
                .iter()
                .any(|msg| { msg.content.contains("Double-checking a confidence jump") })
        );

        app.queued_messages.clear();
        app.pending_queued_dispatch = false;
        app.is_processing = true;
        local::finish_turn(&mut app);

        assert!(!app.auto_poke_incomplete_todos);
        assert!(!app.todo_confidence_spike_challenged);
        assert!(!app.pending_queued_dispatch);
    });
}

#[test]
fn test_help_topic_shows_overnight_command_details() {
    let mut app = create_test_app();
    app.input = "/help overnight".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/overnight <hours>[h|m] [mission]"));
    assert!(msg.content.contains("review HTML page"));
    assert!(msg.content.contains("/overnight status"));
}

#[test]
fn test_overnight_status_without_runs_is_handled() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        assert!(commands::handle_session_command(
            &mut app,
            "/overnight status"
        ));

        let msg = app
            .display_messages()
            .last()
            .expect("missing overnight status response");
        assert_eq!(msg.role, "system");
        assert!(msg.content.contains("No overnight runs found"));
    });
}

#[test]
fn test_overnight_help_command_is_handled() {
    let mut app = create_test_app();
    assert!(commands::handle_session_command(
        &mut app,
        "/overnight help"
    ));

    let msg = app
        .display_messages()
        .last()
        .expect("missing overnight help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/overnight <hours>[h|m] [mission]"));
    assert!(msg.content.contains("/overnight review"));
}

#[test]
fn test_overnight_start_runs_as_visible_local_turn() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        assert!(commands::handle_session_command(
            &mut app,
            "/overnight 1m hi"
        ));

        assert!(
            app.pending_turn,
            "local overnight should start a visible turn"
        );
        assert!(
            app.is_processing,
            "local overnight should enter processing state"
        );
        assert!(
            app.queued_messages.is_empty(),
            "local overnight should not use remote queue"
        );
        let last_message = app
            .session
            .messages
            .last()
            .expect("overnight prompt message");
        assert!(last_message.content.iter().any(|block| matches!(
            block,
            crate::message::ContentBlock::Text { text, .. }
                if text.contains("visible Overnight Coordinator")
        )));
    });
}
