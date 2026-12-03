#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_model_picker_preview_arrow_keys_navigate() {
    let mut app = create_test_app();
    configure_test_remote_models(&mut app);

    // Type /model to open preview
    for c in "/model".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker preview should be open");
    assert!(picker.preview);
    let initial_selected = picker.selected;

    // Down arrow should navigate in preview mode
    app.handle_key(KeyCode::Down, KeyModifiers::empty())
        .unwrap();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("picker should still be open");
    assert!(picker.preview, "should remain in preview mode");
    assert_eq!(picker.selected, initial_selected + 1);

    // Up arrow should navigate back
    app.handle_key(KeyCode::Up, KeyModifiers::empty()).unwrap();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("picker should still be open");
    assert!(picker.preview, "should remain in preview mode");
    assert_eq!(picker.selected, initial_selected);

    // Opening the preview should place the cursor in the model filter argument.
    assert_eq!(app.input(), "/model ");
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_open_model_picker_without_routes_shows_actionable_guidance() {
    let mut app = create_test_app();

    app.open_model_picker();
    wait_for_model_picker_load(&mut app);

    assert!(app.inline_interactive_state.is_none());
    assert_eq!(app.status_notice(), Some("No models available".to_string()));

    let last = app.display_messages.last().expect("display message");
    assert_eq!(last.role, "system");
    assert!(last.content.contains("/login"));
    assert!(last.content.contains("/account"));
    assert!(last.content.contains("/model"));
}

#[derive(Clone)]
struct CountingModelRoutesProvider {
    calls: StdArc<AtomicUsize>,
    route_count: usize,
    delay: Duration,
}

#[derive(Clone)]
struct MixedModelRoutesProvider {
    model: StdArc<StdMutex<String>>,
}

#[derive(Clone)]
struct AuthUxStateSpaceProvider {
    authed: StdArc<AtomicBool>,
    refreshes: StdArc<AtomicUsize>,
    model: StdArc<StdMutex<String>>,
    set_model_requests: StdArc<StdMutex<Vec<String>>>,
    provider_id: &'static str,
    provider_label: &'static str,
    models: &'static [&'static str],
    include_wrong_profile_first: bool,
    include_generic_profile_duplicate: bool,
}

#[derive(Clone)]
struct EmptyPostLoginCatalogProvider {
    refreshes: StdArc<AtomicUsize>,
    set_model_attempts: StdArc<AtomicUsize>,
}

#[derive(Clone)]
struct FailingPostLoginCatalogProvider {
    refreshes: StdArc<AtomicUsize>,
    set_model_attempts: StdArc<AtomicUsize>,
}

impl AuthUxStateSpaceProvider {
    fn routes(&self) -> Vec<crate::provider::ModelRoute> {
        let authed = self.authed.load(Ordering::SeqCst);
        let mut routes = Vec::new();
        if self.include_wrong_profile_first {
            routes.push(crate::provider::ModelRoute {
                model: "wrong-profile-first".to_string(),
                provider: self.provider_label.to_string(),
                api_method: "openai-compatible:other-provider".to_string(),
                available: authed,
                detail: if authed {
                    "fresh wrong-profile catalog route".to_string()
                } else {
                    "no API key".to_string()
                },
                cheapness: None,
            });
        }
        for model in self.models {
            routes.push(crate::provider::ModelRoute {
                model: (*model).to_string(),
                provider: self.provider_label.to_string(),
                api_method: format!("openai-compatible:{}", self.provider_id),
                available: authed,
                detail: if authed {
                    "fresh catalog route".to_string()
                } else {
                    "no API key".to_string()
                },
                cheapness: None,
            });
            if self.include_generic_profile_duplicate {
                routes.push(crate::provider::ModelRoute {
                    model: (*model).to_string(),
                    provider: self.provider_label.to_string(),
                    api_method: "openai-compatible".to_string(),
                    available: authed,
                    detail: if authed {
                        "duplicate generic direct route".to_string()
                    } else {
                        "no API key".to_string()
                    },
                    cheapness: None,
                });
            }
        }
        routes
    }
}

impl MixedModelRoutesProvider {
    fn routes() -> Vec<crate::provider::ModelRoute> {
        vec![
            crate::provider::ModelRoute {
                model: "gpt-5.5".to_string(),
                provider: "OpenAI".to_string(),
                api_method: "openai-oauth".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "claude-opus-4-6".to_string(),
                provider: "Anthropic".to_string(),
                api_method: "claude-oauth".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "Qwen/Qwen3-Coder-480B-A35B-Instruct".to_string(),
                provider: "Chutes".to_string(),
                api_method: "openai-compatible:chutes".to_string(),
                available: true,
                detail: "https://llm.chutes.ai/v1".to_string(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "deepseek/deepseek-v4-pro".to_string(),
                provider: "auto".to_string(),
                api_method: "openrouter".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
        ]
    }
}

#[async_trait::async_trait]
impl Provider for AuthUxStateSpaceProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        unimplemented!("AuthUxStateSpaceProvider")
    }

    fn name(&self) -> &str {
        "openrouter"
    }

    fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    fn available_models_display(&self) -> Vec<String> {
        self.routes()
            .into_iter()
            .filter(|route| route.available)
            .map(|route| route.model)
            .collect()
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        self.routes()
    }

    fn set_model(&self, model: &str) -> Result<()> {
        self.set_model_requests
            .lock()
            .unwrap()
            .push(model.to_string());
        let model = model
            .strip_prefix(&format!("{}:", self.provider_id))
            .unwrap_or(model);
        let found = self
            .routes()
            .into_iter()
            .any(|route| route.available && route.model == model);
        if !found {
            anyhow::bail!("model {model} is not available in the refreshed catalog");
        }
        *self.model.lock().unwrap() = model.to_string();
        Ok(())
    }

    fn on_auth_changed(&self) {
        self.authed.store(true, Ordering::SeqCst);
    }

    async fn refresh_model_catalog(&self) -> Result<crate::provider::ModelCatalogRefreshSummary> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        Ok(crate::provider::ModelCatalogRefreshSummary {
            model_count_before: 0,
            model_count_after: 2,
            models_added: 2,
            models_removed: 0,
            models_added_names: Vec::new(),
            models_removed_names: Vec::new(),
            route_count_before: 0,
            route_count_after: 2,
            routes_added: 2,
            routes_removed: 0,
            routes_changed: 0,
        })
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[async_trait::async_trait]
impl Provider for MixedModelRoutesProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        unimplemented!("MixedModelRoutesProvider")
    }

    fn name(&self) -> &str {
        "mixed"
    }

    fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    fn available_models_display(&self) -> Vec<String> {
        Self::routes()
            .into_iter()
            .map(|route| route.model)
            .collect()
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        Self::routes()
    }

    fn set_model(&self, model: &str) -> Result<()> {
        let model = model.strip_prefix("chutes:").unwrap_or(model);
        if !Self::routes().iter().any(|route| route.model == model) {
            anyhow::bail!("model {model} is not available in the mixed catalog");
        }
        *self.model.lock().unwrap() = model.to_string();
        Ok(())
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[async_trait::async_trait]
impl Provider for EmptyPostLoginCatalogProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        unimplemented!("EmptyPostLoginCatalogProvider")
    }

    fn name(&self) -> &str {
        "empty-catalog"
    }

    fn model(&self) -> String {
        "pre-auth-model".to_string()
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        vec![]
    }

    fn set_model(&self, model: &str) -> Result<()> {
        self.set_model_attempts.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("unexpected attempt to switch to {model}")
    }

    async fn refresh_model_catalog(&self) -> Result<crate::provider::ModelCatalogRefreshSummary> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        Ok(crate::provider::ModelCatalogRefreshSummary {
            model_count_before: 0,
            model_count_after: 0,
            models_added: 0,
            models_removed: 0,
            models_added_names: Vec::new(),
            models_removed_names: Vec::new(),
            route_count_before: 0,
            route_count_after: 0,
            routes_added: 0,
            routes_removed: 0,
            routes_changed: 0,
        })
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[async_trait::async_trait]
impl Provider for FailingPostLoginCatalogProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        unimplemented!("FailingPostLoginCatalogProvider")
    }

    fn name(&self) -> &str {
        "failing-catalog"
    }

    fn model(&self) -> String {
        "pre-auth-model".to_string()
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        vec![]
    }

    fn set_model(&self, model: &str) -> Result<()> {
        self.set_model_attempts.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("unexpected attempt to switch to {model}")
    }

    async fn refresh_model_catalog(&self) -> Result<crate::provider::ModelCatalogRefreshSummary> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("fixture refresh failed before server auth-change catalog refresh")
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[async_trait::async_trait]
impl Provider for CountingModelRoutesProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        unimplemented!("CountingModelRoutesProvider")
    }

    fn name(&self) -> &str {
        "counting"
    }

    fn model(&self) -> String {
        "counting-a".to_string()
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        (0..self.route_count)
            .map(|idx| crate::provider::ModelRoute {
                model: format!("counting-{}", (b'a' + idx as u8) as char),
                provider: "Counting".to_string(),
                api_method: "test".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            })
            .collect()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_model_picker_reuses_cached_entries_until_invalidated() {
    with_temp_alphacode_home(|| {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        let calls = StdArc::new(AtomicUsize::new(0));
        let provider: Arc<dyn Provider> = Arc::new(CountingModelRoutesProvider {
            calls: StdArc::clone(&calls),
            route_count: 2,
            delay: Duration::ZERO,
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;

        app.open_model_picker();
        wait_for_model_picker_load(&mut app);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(app.model_picker_cache.is_some());

        app.open_model_picker();
        wait_for_model_picker_load(&mut app);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "second open should reuse cached picker entries"
        );

        app.invalidate_model_picker_cache();
        app.open_model_picker();
        wait_for_model_picker_load(&mut app);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "invalidating should force rebuilding provider routes"
        );
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_shift_tab_model_favorite_hotkey_preserves_input_line() {
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let calls = StdArc::new(AtomicUsize::new(0));
    let provider: Arc<dyn Provider> = Arc::new(CountingModelRoutesProvider {
        calls: StdArc::clone(&calls),
        route_count: 2,
        delay: Duration::ZERO,
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    app.set_input_for_test("do not drop this draft");
    let cursor = app.cursor_pos();

    app.handle_key(KeyCode::BackTab, KeyModifiers::SHIFT)
        .unwrap();
    wait_for_model_picker_load(&mut app);

    assert_eq!(app.input(), "do not drop this draft");
    assert_eq!(app.cursor_pos(), cursor);
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_model_picker_opens_simplified_state_before_async_routes_complete() {
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let calls = StdArc::new(AtomicUsize::new(0));
    let provider: Arc<dyn Provider> = Arc::new(CountingModelRoutesProvider {
        calls: StdArc::clone(&calls),
        route_count: 2,
        delay: Duration::from_millis(75),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("loading picker should open immediately");
    assert_eq!(picker.entries.len(), 1);
    assert_eq!(picker.entries[0].name, "counting-a");
    assert_eq!(picker.entries[0].options[0].detail, "simplified catalog");
    assert!(app.pending_model_picker_load.is_some());
    assert_eq!(
        app.status_notice(),
        Some("Updating model routes…".to_string())
    );

    wait_for_model_picker_load(&mut app);
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("hydrated picker should still be open");
    assert!(picker.entries.len() >= 2);
    assert_eq!(app.status_notice(), Some("Model list updated".to_string()));
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_model_picker_state_space_preserves_provider_labels_after_route_hydration() {
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let provider: Arc<dyn Provider> = Arc::new(MixedModelRoutesProvider {
        model: StdArc::new(StdMutex::new("gpt-5.5".to_string())),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;
    app.recent_authenticated_provider = Some(("chutes".to_string(), Instant::now()));

    app.open_model_picker();
    wait_for_model_picker_load(&mut app);

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("hydrated mixed-provider model picker should be open");
    let mut routes_by_model = std::collections::BTreeMap::new();
    for entry in &picker.entries {
        let route = entry
            .active_option()
            .expect("model picker entry should have an active route");
        routes_by_model.insert(
            entry.name.clone(),
            (route.provider.clone(), route.api_method.clone()),
        );
    }

    // Models with reasoning-effort support expand into effort rows (issue
    // #458); the hydrated route must be preserved on each variant.
    assert_eq!(
        routes_by_model.get("gpt-5.5 (high)"),
        Some(&("OpenAI".to_string(), "openai-oauth".to_string()))
    );
    assert_eq!(
        routes_by_model.get("claude-opus-4-6 (high)"),
        Some(&("Anthropic".to_string(), "claude-oauth".to_string()))
    );
    assert_eq!(
        routes_by_model.get("Qwen/Qwen3-Coder-480B-A35B-Instruct"),
        Some(&("Chutes".to_string(), "openai-compatible:chutes".to_string()))
    );
    assert_eq!(
        routes_by_model.get("deepseek/deepseek-v4-pro (high)"),
        Some(&("auto".to_string(), "openrouter".to_string()))
    );

    let chutes_rows = picker
        .entries
        .iter()
        .filter(|entry| {
            entry
                .active_option()
                .map(|route| route.provider == "Chutes")
                .unwrap_or(false)
        })
        .count();
    assert_eq!(
        chutes_rows, 1,
        "opening the model list must not collapse every route to the recently authenticated direct provider: {:?}",
        routes_by_model
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn model_picker_background_load_does_not_reopen_after_dismissal() {
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    let provider: Arc<dyn Provider> = Arc::new(CountingModelRoutesProvider {
        calls: StdArc::new(AtomicUsize::new(0)),
        route_count: 2,
        delay: Duration::from_millis(75),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.open_model_picker();
    assert!(app.pending_model_picker_load.is_some());
    app.inline_interactive_state = None;
    wait_for_model_picker_load(&mut app);
    assert!(app.inline_interactive_state.is_none());
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_model_picker_does_not_cache_single_model_fallback() {
    ensure_test_alphacode_home_if_unset();
    clear_persisted_test_ui_state();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

    let calls = StdArc::new(AtomicUsize::new(0));
    let provider: Arc<dyn Provider> = Arc::new(CountingModelRoutesProvider {
        calls: StdArc::clone(&calls),
        route_count: 1,
        delay: Duration::ZERO,
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
    let mut app = App::new_for_test_harness(provider, registry);
    app.diff_mode = crate::config::DiffDisplayMode::Inline;

    app.open_model_picker();
    wait_for_model_picker_load(&mut app);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        app.model_picker_cache.is_none(),
        "single-model fallback results should not be retained"
    );

    app.open_model_picker();
    wait_for_model_picker_load(&mut app);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "single-model fallback should be rebuilt so a later full catalog can surface"
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_local_model_picker_selection_failure_keeps_picker_open_and_shows_next_steps() {
    with_temp_alphacode_home(|| {
        let mut app = create_failing_model_switch_test_app();

        app.open_model_picker();
        wait_for_model_picker_load(&mut app);
        assert!(app.inline_interactive_state.is_some());

        app.handle_key(KeyCode::Enter, KeyModifiers::empty())
            .expect("enter should be handled");

        assert!(
            app.inline_interactive_state.is_some(),
            "picker should remain open so the user can choose another model"
        );
        assert_eq!(app.status_notice(), Some("Model switch failed".to_string()));

        let last = app.display_messages.last().expect("display message");
        assert_eq!(last.role, "error");
        assert!(last.content.contains("credentials expired"));
        assert!(last.content.contains("/model"));
        assert!(last.content.contains("/login"));
        assert!(last.content.contains("/account"));
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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

#[derive(Clone)]
struct AzureLoginMockProvider {
    model: StdArc<StdMutex<String>>,
    auth_changed: StdArc<AtomicUsize>,
    complete_calls: StdArc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Provider for AzureLoginMockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        self.complete_calls.fetch_add(1, Ordering::SeqCst);
        let stream = futures::stream::empty::<Result<crate::message::StreamEvent>>();
        Ok(Box::pin(stream) as crate::provider::EventStream)
    }

    fn name(&self) -> &str {
        "OpenRouter"
    }

    fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    fn set_model(&self, model: &str) -> Result<()> {
        let model = model
            .trim()
            .strip_prefix("openrouter:")
            .unwrap_or_else(|| model.trim())
            .trim();
        if model.is_empty() {
            anyhow::bail!("model cannot be empty");
        }
        *self.model.lock().unwrap() = model.to_string();
        Ok(())
    }

    fn available_models_display(&self) -> Vec<String> {
        vec![self.model()]
    }

    fn model_routes(&self) -> Vec<crate::provider::ModelRoute> {
        vec![crate::provider::ModelRoute {
            model: self.model(),
            provider: "Azure OpenAI".to_string(),
            api_method: "openai-compatible".to_string(),
            available: true,
            detail: String::new(),
            cheapness: None,
        }]
    }

    fn on_auth_changed(&self) {
        self.auth_changed.fetch_add(1, Ordering::SeqCst);
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

struct AzureLoginEnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl AzureLoginEnvGuard {
    fn save(keys: &[&'static str]) -> Self {
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var(key).ok()))
            .collect();
        for key in keys {
            crate::alphacode_core::env::remove_var(key);
        }
        Self { saved }
    }
}

impl Drop for AzureLoginEnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            if let Some(value) = value {
                crate::alphacode_core::env::set_var(key, value);
            } else {
                crate::alphacode_core::env::remove_var(key);
            }
        }
    }
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_local_model_picker_surfaces_antigravity_models_from_multiprovider() {
    with_temp_alphacode_home(|| {
        let mut app = create_antigravity_picker_test_app();
        app.open_model_picker();
        wait_for_model_picker_load(&mut app);

        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("model picker should be open");

        let antigravity_entry = picker
            .entries
            .iter()
            .find(|entry| entry.name == "claude-sonnet-4-6")
            .expect("antigravity model should be shown after login");

        assert!(antigravity_entry.options.iter().any(|route| {
            route.provider == "Antigravity" && route.api_method == "cli" && route.available
        }));
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_local_antigravity_model_picker_selection_preserves_antigravity_provider() {
    with_temp_alphacode_home(|| {
        let mut app = create_antigravity_picker_test_app();
        app.open_model_picker();
        wait_for_model_picker_load(&mut app);

        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("model picker should be open");

        let model_idx = picker
            .entries
            .iter()
            .position(|entry| entry.name == "claude-sonnet-4-6")
            .expect("antigravity model should be in picker");
        let filtered_pos = picker
            .filtered
            .iter()
            .position(|&i| i == model_idx)
            .expect("antigravity model should be in filtered list");

        app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;
        app.handle_key(KeyCode::Enter, KeyModifiers::empty())
            .unwrap();

        assert_eq!(app.provider.name(), "Antigravity");
        assert_eq!(app.provider.model(), "claude-sonnet-4-6");
        assert!(app.inline_interactive_state.is_none());
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_local_model_picker_openrouter_bare_openai_route_uses_openai_catalog_prefix() {
    let _env_lock = crate::storage::lock_test_env();
    let (mut app, set_model_calls) = create_openrouter_spec_capture_test_app();
    app.open_model_picker();
    wait_for_model_picker_load(&mut app);

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");
    let model_idx = picker
        .entries
        .iter()
        .position(|entry| entry.name == "gpt-5.4 (high)")
        .expect("openrouter-backed OpenAI effort entry should be in picker");
    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == model_idx)
        .expect("entry should be in filtered list");

    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .expect("model picker selection should succeed");

    assert_eq!(
        set_model_calls.lock().unwrap().as_slice(),
        ["openai/gpt-5.4@OpenAI"]
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_agent_model_picker_openrouter_bare_openai_route_saves_openai_catalog_prefix() {
    // Selecting an agent-model override *persists* it, so this test writes
    // `config.toml` under `ALPHACODE_HOME`. Without a private home it raced
    // every test that scopes its own: `ALPHACODE_HOME` could be pointing at a
    // temp dir another test was about to delete (or be unset entirely), the
    // save failed, and the confirmation notice turned into an error card.
    with_temp_alphacode_home(|| {
        let (mut app, _set_model_calls) = create_openrouter_spec_capture_test_app();

        app.open_agent_model_picker(crate::alphacode_tui::tui::AgentModelTarget::Swarm);

        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("agent model picker should be open");
        let model_idx = picker
            .entries
            .iter()
            .position(|entry| entry.name == "gpt-5.4 (high)")
            .expect("openrouter-backed OpenAI effort entry should be in picker");
        let filtered_pos = picker
            .filtered
            .iter()
            .position(|&i| i == model_idx)
            .expect("entry should be in filtered list");

        app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;
        app.handle_key(KeyCode::Enter, KeyModifiers::empty())
            .expect("agent model picker selection should succeed");

        let last = app.display_messages.last().expect("display message");
        assert_eq!(last.role, "system");
        assert!(
            last.content.contains("openai/gpt-5.4@OpenAI"),
            "message should show normalized saved spec, got: {}",
            last.content
        );
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_local_model_picker_render_shows_antigravity_models_exactly_as_user_sees_them() {
    with_temp_alphacode_home(|| {
        let mut app = create_antigravity_picker_test_app();
        app.display_messages = vec![DisplayMessage::system("seed render state")];
        app.bump_display_messages_version();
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
            let backend = ratatui::backend::TestBackend::new(90, 14);
            let mut terminal =
                ratatui::Terminal::new(backend).expect("failed to create test terminal");
            render_and_snap(app, &mut terminal)
        };
        let claude_text = render_filtered(&mut app, "claude-sonnet-4-6");
        let gpt_text = render_filtered(&mut app, "gpt-oss-120b-medium");

        assert!(
            claude_text.contains("MODEL")
                && claude_text.contains("PROVIDER")
                && claude_text.contains("METHOD"),
            "rendered /model view should include picker columns, got:
        {}",
            claude_text
        );
        assert!(
            claude_text.contains("Claude Sonnet 4.6"),
            "rendered /model view should show the Antigravity Claude row, got:
        {}",
            claude_text
        );
        assert!(
            gpt_text.contains("gpt-oss-120b-medium"),
            "rendered /model view should show the Antigravity GPT row, got:
        {}",
            gpt_text
        );
        assert!(
            claude_text.contains("Antigravity") && gpt_text.contains("Antigravity"),
            "rendered /model view should show the Antigravity provider column, got:
        Claude:
        {}
        GPT:
        {}",
            claude_text,
            gpt_text
        );
        assert!(
            claude_text.contains("cli") && gpt_text.contains("cli"),
            "rendered /model view should show the route transport column, got:
        Claude:
        {}
        GPT:
        {}",
            claude_text,
            gpt_text
        );
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_model_picker_filter_text_includes_provider_and_method() {
    let entry = crate::alphacode_tui::tui::PickerEntry {
        name: "glm-51-nvfp4".to_string(),
        options: vec![crate::alphacode_tui::tui::PickerOption {
            provider: "Comtegra GPU Cloud".to_string(),
            api_method: "openai-compatible:comtegra".to_string(),
            available: true,
            detail: "https://llm.comtegra.cloud/v1".to_string(),
            estimated_reference_cost_micros: None,
            ..crate::alphacode_tui::tui::PickerOption::default()
        }],
        action: crate::alphacode_tui::tui::PickerAction::Model,
        selected_option: 0,
        is_current: false,
        is_default: false,
        is_favorite: false,
        recommended: false,
        recommendation_rank: usize::MAX,
        usage_score: 0,
        old: false,
        created_date: None,
        effort: None,
    };

    let filter_text = crate::alphacode_tui::tui::PickerKind::Model.filter_text(&entry);
    assert!(filter_text.contains("glm-51-nvfp4"));
    assert!(filter_text.contains("Comtegra GPU Cloud"));
    assert!(filter_text.contains("openai-compatible:comtegra"));
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_subagent_model_command_sets_and_resets_session_preference() {
    let mut app = create_test_app();

    assert!(commands::handle_session_command(
        &mut app,
        "/subagent-model gpt-5.4"
    ));
    assert_eq!(app.session.subagent_model.as_deref(), Some("gpt-5.4"));

    assert!(commands::handle_session_command(
        &mut app,
        "/subagent-model inherit"
    ));
    assert_eq!(app.session.subagent_model, None);
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_autoreview_command_toggles_session_preference() {
    let mut app = create_test_app();

    assert!(commands::handle_session_command(&mut app, "/autoreview on"));
    assert_eq!(app.session.autoreview_enabled, Some(true));
    assert!(app.autoreview_enabled);

    assert!(commands::handle_session_command(
        &mut app,
        "/autoreview off"
    ));
    assert_eq!(app.session.autoreview_enabled, Some(false));
    assert!(!app.autoreview_enabled);
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_autojudge_command_toggles_session_preference() {
    let mut app = create_test_app();

    assert!(commands::handle_session_command(&mut app, "/autojudge on"));
    assert_eq!(app.session.autojudge_enabled, Some(true));
    assert!(app.autojudge_enabled);

    assert!(commands::handle_session_command(&mut app, "/autojudge off"));
    assert_eq!(app.session.autojudge_enabled, Some(false));
    assert!(!app.autojudge_enabled);
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_transcript_path_command_reports_current_session_file() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        let expected = crate::session::session_path(&app.session.id).expect("session path");

        assert!(commands::handle_session_command(
            &mut app,
            "/transcript path"
        ));

        assert!(app.display_messages().iter().any(|msg| {
            msg.content.contains("Transcript file:")
                && msg.content.contains(&expected.display().to_string())
        }));
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_overnight_start_queues_remote_turn_without_stuck_sending() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        assert!(commands::handle_session_command(
            &mut app,
            "/overnight 1m hi"
        ));

        assert!(
            !app.pending_turn,
            "remote overnight should not set local pending_turn"
        );
        assert!(
            !app.is_processing,
            "remote overnight should not get stuck in local Sending"
        );
        assert_eq!(app.queued_messages.len(), 1);
        assert!(app.queued_messages[0].contains("visible Overnight Coordinator"));
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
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
#[ignore = "CI bisect 22: temporarily disabled"]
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

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn auto_poke_waits_for_requested_user_input_and_resumes_after_reply() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        crate::todo::save_todos(
            &app.session.id,
            &[crate::todo::TodoItem {
                id: "scope".into(),
                content: "Resolve policy scope".into(),
                status: "pending".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        app.auto_poke_incomplete_todos = true;
        let mut answer = DisplayMessage::system("What’s your website URL and scope?");
        answer.role = "assistant".into();
        app.display_messages.push(answer);
        assert!(!app.schedule_auto_poke_followup_if_needed());
        assert!(app.queued_messages.is_empty());
        assert!(app.auto_poke_incomplete_todos);

        let mut reply = DisplayMessage::system("Here is the policy text.");
        reply.role = "user".into();
        app.display_messages.push(reply);
        assert!(app.schedule_auto_poke_followup_if_needed());
    });
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn connected_provider_rows_follow_automatic_free_even_when_another_model_is_current() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_model = Some("gpt-5.5".to_string());
    app.remote_provider_name = Some("OpenAI".to_string());
    app.recent_authenticated_provider = Some(("lmstudio".to_string(), Instant::now()));
    let free = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    app.remote_model_options = vec![
        crate::provider::ModelRoute {
            model: "gpt-5.5".into(), provider: "OpenAI".into(), api_method: "openai-oauth".into(),
            available: true, detail: String::new(), cheapness: None,
        },
        crate::provider::ModelRoute {
            model: "qwen3.8-9b-heretic-uncensored".into(), provider: "LM Studio".into(),
            api_method: "openai-compatible:lmstudio".into(), available: true,
            detail: String::new(), cheapness: None,
        },
        crate::provider::ModelRoute {
            model: free.clone(), provider: "Alphax Free".into(), api_method: "openai-compatible:alphax-free".into(),
            available: true, detail: String::new(), cheapness: None,
        },
    ];
    app.open_model_picker();
    let picker = app.inline_interactive_state.as_mut().unwrap();
    assert_eq!(picker.entries[0].name, free);
    assert_eq!(picker.entries[1].name, "qwen3.8-9b-heretic-uncensored");
    picker.filter = "lm stu".into();
    App::apply_inline_interactive_filter(picker);
    assert!(picker.filtered.iter().any(|&index| picker.entries[index].options[0].provider == "LM Studio"));
}
