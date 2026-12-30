//! Model selection regression scenarios.
use super::*;

#[test]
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
fn test_open_model_picker_without_routes_shows_actionable_guidance() {
    with_temp_alphacode_home(|| {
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
    });
}

#[test]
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
fn test_model_picker_load_caches_after_close_and_serves_stale_after_invalidate() {
    with_temp_alphacode_home(|| {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        let calls = StdArc::new(AtomicUsize::new(0));
        let provider: Arc<dyn Provider> = Arc::new(CountingModelRoutesProvider {
            calls: StdArc::clone(&calls),
            route_count: 2,
            delay: Duration::from_millis(50),
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;

        // Dismiss the picker before the background load lands: the result
        // must still populate the cache instead of being discarded.
        app.open_model_picker();
        app.inline_interactive_state = None;
        wait_for_model_picker_load(&mut app);
        assert!(app.inline_interactive_state.is_none());
        assert!(app.model_picker_cache.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Reopen paints the cached entries immediately, no rebuild.
        app.open_model_picker();
        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("cached picker should open immediately");
        assert!(picker.entries.len() >= 2);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Invalidation (catalog update / model switch) serves the stale
        // entries immediately and refreshes in the background.
        app.invalidate_model_picker_cache();
        app.open_model_picker();
        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("stale picker should open immediately");
        assert!(picker.entries.len() >= 2);
        assert!(app.pending_model_picker_load.is_some());
        wait_for_model_picker_load(&mut app);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    });
}

#[test]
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
    // Cold open paints the loading placeholder immediately; building the
    // simplified routes synchronously could wait on the provider catalog
    // build on the input thread (the `/model` freeze).
    assert_eq!(picker.entries.len(), 1);
    assert_eq!(picker.entries[0].name, "counting-a");
    assert_eq!(picker.entries[0].options[0].detail, "updating model list…");
    assert!(app.pending_model_picker_load.is_some());
    assert_eq!(
        app.status_notice(),
        Some("Updating model list…".to_string())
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
fn test_model_picker_does_not_cache_single_model_fallback() {
    with_temp_alphacode_home(|| {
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
            app.model_picker_cache.is_some(),
            "single-model fallback results are cached"
        );

        app.open_model_picker();
        wait_for_model_picker_load(&mut app);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "cached fallback should be reused"
        );
    });
}

#[test]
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
fn test_agent_model_picker_openrouter_bare_openai_route_saves_openai_catalog_prefix() {
    // Selecting an agent-model override *persists* it, so this test writes
    // `config.toml` under `ALPHACODE_HOME`. Without a private home it raced
    // every test that scopes its own: `ALPHACODE_HOME` could be pointing at a
    // temp dir another test was about to delete (or be unset entirely), the
    // save failed, and the confirmation notice turned into an error card.
    with_temp_alphacode_home(|| {
        let (mut app, _set_model_calls) = create_openrouter_spec_capture_test_app();

        app.open_agent_model_picker(crate::alphacode_tui::tui::AgentModelTarget::Swarm);
        wait_for_model_picker_load(&mut app);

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
fn free_gateway_alias_shows_under_display_name_and_named_routes_remain_available() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_model = Some("custom-model".to_string());
    app.remote_provider_name = Some("AlphaCloud".to_string());
    app.recent_authenticated_provider = Some(("lmstudio".to_string(), Instant::now()));
    let free = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    app.remote_model_options = vec![
        crate::provider::ModelRoute {
            model: "gpt-4.1".into(),
            provider: "OpenAI".into(),
            api_method: "openai-oauth".into(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
        crate::provider::ModelRoute {
            model: "qwen3.8-9b-heretic-uncensored".into(),
            provider: "LM Studio".into(),
            api_method: "openai-compatible:lmstudio".into(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
        crate::provider::ModelRoute {
            model: free.clone(),
            provider: "AlphaCloud".into(),
            api_method: "openai-compatible:alphacloud".into(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
        crate::provider::ModelRoute {
            model: "custom-model".into(),
            provider: "AlphaCloud".into(),
            api_method: "openai-compatible:alphacloud".into(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
    ];
    app.open_model_picker();
    let picker = app.inline_interactive_state.as_mut().unwrap();
    // The internal automatic alias produces a selectable row rendered
    // under its product display name; the raw alias never renders.
    assert!(
        picker.entries.iter().any(|entry| {
            entry.options.iter().any(|route| {
                route.api_method == "openai-compatible:alphacloud" && !route.detail.contains(&free)
            })
        }),
        "the automatic route should appear as a selectable row"
    );
    assert!(
        picker.entries.iter().any(|entry| entry
            .options
            .iter()
            .any(|option| option.provider == "AlphaCloud")),
        "AlphaCloud should remain selectable"
    );
    picker.filter = "lm stu".into();
    App::apply_inline_interactive_filter(picker);
    let matches = picker.filtered.clone();
    picker.filter.push_str(" zzzzzzzzzzzzzzzzzzzz");
    App::apply_inline_interactive_filter(picker);
    assert!(picker.filtered.is_empty());
    picker.filter.truncate("lm stu".len());
    App::apply_inline_interactive_filter(picker);
    assert_eq!(picker.filtered, matches);
    assert!(
        picker.filtered.iter().any(|&index| {
            let opt = &picker.entries[index].options[0];
            opt.provider == "LM Studio" || opt.api_method == "openai-compatible:lmstudio"
        })
    );
}

#[test]
fn model_picker_provider_scope_matches_display_name_case_insensitively() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_provider_name = Some("AlphaCloud".to_string());
    app.remote_model_options = vec![
        crate::provider::ModelRoute {
            model: "qwen3.8-9b".into(),
            provider: "LM Studio".into(),
            api_method: "openai-compatible:lmstudio".into(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
        crate::provider::ModelRoute {
            model: "gpt-4.1".into(),
            provider: "OpenAI".into(),
            api_method: "openai-oauth".into(),
            available: true,
            detail: String::new(),
            cheapness: None,
        },
    ];
    app.open_model_picker();
    let picker = app.inline_interactive_state.as_mut().unwrap();
    picker.filter = "LM STU".into();
    App::apply_inline_interactive_filter(picker);
    assert!(picker.filtered.iter().any(|&index| {
        let opt = &picker.entries[index].options[0];
        opt.provider == "LM Studio" || opt.api_method == "openai-compatible:lmstudio"
    }));
    assert!(picker.filtered.iter().all(|&index| {
        let opt = &picker.entries[index].options[0];
        opt.provider == "LM Studio" || opt.api_method == "openai-compatible:lmstudio"
    }));
}
