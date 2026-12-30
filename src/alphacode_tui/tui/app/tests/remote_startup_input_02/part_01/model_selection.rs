//! Model selection regression scenarios.
use super::*;

#[test]
fn test_model_picker_copilot_selection_prefixes_model() {
    let mut app = create_test_app();
    configure_test_remote_models_with_copilot(&mut app);

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");

    // Find grok-code-fast-1 (which should only be a copilot route)
    let grok_idx = picker
        .entries
        .iter()
        .position(|m| m.name == "grok-code-fast-1")
        .expect("grok-code-fast-1 should be in picker");

    // Navigate to it and select
    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == grok_idx)
        .expect("grok-code-fast-1 should be in filtered list");

    // Set the selected position to grok's position
    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;

    // Press Enter to select
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    // In remote mode, selection should produce a pending_model_switch with copilot: prefix
    if let Some(ref spec) = app.pending_model_switch {
        assert!(
            spec.starts_with("copilot:"),
            "copilot model should be prefixed with 'copilot:', got: {}",
            spec
        );
    }
    // Picker should be closed
    assert!(app.inline_interactive_state.is_none());
}

#[test]
fn test_model_picker_cursor_models_have_cursor_route() {
    let mut app = create_test_app();
    configure_test_remote_models_with_cursor(&mut app);

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");

    let composer_entry = picker
        .entries
        .iter()
        .find(|m| m.name == "composer-2-fast")
        .expect("composer-2-fast should be in picker");

    assert!(
        composer_entry
            .options
            .iter()
            .any(|r| r.api_method == "cursor"),
        "composer-2-fast should have a cursor route, got: {:?}",
        composer_entry.options
    );
}

#[test]
fn test_model_picker_cursor_selection_prefixes_model() {
    let mut app = create_test_app();
    configure_test_remote_models_with_cursor(&mut app);

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");

    let composer_idx = picker
        .entries
        .iter()
        .position(|m| m.name == "composer-2-fast")
        .expect("composer-2-fast should be in picker");

    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == composer_idx)
        .expect("composer-2-fast should be in filtered list");

    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;

    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert_eq!(
        app.pending_model_switch.as_deref(),
        Some("cursor:composer-2-fast")
    );
    assert!(app.inline_interactive_state.is_none());
}

#[test]
fn test_model_picker_bedrock_selection_prefixes_model() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_available_entries = vec!["amazon.nova-pro-v1:0".to_string()];
    app.remote_model_options = vec![crate::provider::ModelRoute {
        model: "amazon.nova-pro-v1:0".to_string(),
        provider: "AWS Bedrock".to_string(),
        api_method: "bedrock".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    }];

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");
    let model_idx = picker
        .entries
        .iter()
        .position(|m| m.name == "amazon.nova-pro-v1:0")
        .expect("Bedrock model should be in picker");
    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == model_idx)
        .expect("Bedrock model should be in filtered list");

    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert_eq!(
        app.pending_model_switch.as_deref(),
        Some("bedrock:amazon.nova-pro-v1:0")
    );
    assert!(app.inline_interactive_state.is_none());
}

#[test]
fn test_model_picker_bedrock_arn_selection_prefixes_model() {
    let mut app = create_test_app();
    app.is_remote = true;
    let model = "arn:aws:bedrock:us-east-2:302154194530:inference-profile/us.deepseek.r1-v1:0";
    app.remote_available_entries = vec![model.to_string()];
    app.remote_model_options = vec![crate::provider::ModelRoute {
        model: model.to_string(),
        provider: "AWS Bedrock".to_string(),
        api_method: "bedrock".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    }];

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");
    let model_idx = picker
        .entries
        .iter()
        .position(|m| m.name == model)
        .expect("Bedrock ARN should be in picker");
    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == model_idx)
        .expect("Bedrock ARN should be in filtered list");

    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    let expected = format!("bedrock:{model}");
    assert_eq!(app.pending_model_switch.as_deref(), Some(expected.as_str()));
    assert!(app.inline_interactive_state.is_none());
}

#[test]
fn test_remote_fallback_bedrock_arn_does_not_create_openrouter_route() {
    let mut app = create_test_app();
    app.is_remote = true;
    let model = "arn:aws:bedrock:us-east-2:302154194530:inference-profile/us.deepseek.r1-v1:0";
    app.remote_available_entries = vec![model.to_string()];
    app.remote_model_options.clear();

    let routes = app.build_remote_model_routes_fallback();

    assert!(routes.iter().any(|route| {
        route.model == model && route.api_method == "bedrock" && route.provider == "AWS Bedrock"
    }));
    assert!(
        !routes
            .iter()
            .any(|route| route.model == model && route.api_method == "openrouter")
    );
}

#[test]
fn test_remote_placeholder_only_openai_routes_are_replaced_with_real_routes() {
    // A poisoned persisted catalog can pin OpenAI models to placeholder
    // "remote-catalog" routes (provider "OpenAI", detail "refreshing route
    // details…"). Opening the picker must re-synthesize the model's real
    // routes (OpenAI OAuth/API key) instead of showing the placeholder as
    // the only option.
    with_temp_alphacode_home(|| {
        crate::alphacode_core::env::set_var("OPENAI_API_KEY", "sk-test-openai-key");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let model = "gpt-5.5";
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("OpenAI".to_string());
        app.remote_available_entries = vec![model.to_string()];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: model.to_string(),
            provider: "OpenAI".to_string(),
            api_method: "remote-catalog".to_string(),
            available: true,
            detail: "refreshing route details…".to_string(),
            cheapness: None,
        }];

        app.open_model_picker();

        crate::alphacode_core::env::remove_var("OPENAI_API_KEY");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        assert!(
            app.remote_model_options.iter().any(|route| {
                route.model == model
                    && crate::provider::ModelRouteApiMethod::parse(&route.api_method)
                        .is_openai_credential_route()
            }),
            "expected a real OpenAI credential route for {model}, got {:?}",
            app.remote_model_options
        );
    });
}

#[test]
fn test_remote_hydrated_catalog_restores_missing_direct_bedrock_route() {
    with_temp_alphacode_home(|| {
        let previous_enable = std::env::var_os("ALPHACODE_BEDROCK_ENABLE");
        crate::alphacode_core::env::set_var("ALPHACODE_BEDROCK_ENABLE", "1");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let model = "amazon.nova-pro-v1:0";
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("OpenAI".to_string());
        app.remote_available_entries = vec![model.to_string()];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: model.to_string(),
            provider: "OpenAI".to_string(),
            api_method: "remote-catalog".to_string(),
            available: true,
            detail: "compacted route snapshot".to_string(),
            cheapness: None,
        }];

        app.open_model_picker();

        match previous_enable {
            Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_BEDROCK_ENABLE", value),
            None => crate::alphacode_core::env::remove_var("ALPHACODE_BEDROCK_ENABLE"),
        }
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        assert!(app.remote_model_options.iter().any(|route| {
            route.model == model
                && route.provider == "AWS Bedrock"
                && route.api_method == "bedrock"
                && route.available
        }));
        assert!(app.remote_model_options.iter().any(|route| {
            route.model == model
                && route.provider == "OpenAI"
                && route.api_method == "remote-catalog"
        }));
    });
}

#[test]
fn test_remote_current_fpt_live_model_uses_fpt_route_not_copilot_without_cache() {
    with_temp_alphacode_home(|| {
        crate::alphacode_core::env::set_var("FPT_API_KEY", "test-fpt-key");

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("FPT AI Marketplace".to_string());
        app.remote_available_entries = vec!["GLM-5.1".to_string()];
        app.remote_model_options.clear();

        let routes = app.build_remote_model_routes_fallback();

        assert!(
            routes.iter().any(|route| {
                route.model == "GLM-5.1"
                    && route.provider == "FPT AI Marketplace"
                    && route.api_method == "openai-compatible:fpt"
            }),
            "FPT current-provider live model should use FPT route, got {routes:?}"
        );
        assert!(
            !routes
                .iter()
                .any(|route| route.model == "GLM-5.1" && route.api_method == "copilot"),
            "FPT current-provider live model must not be guessed as Copilot: {routes:?}"
        );

        crate::alphacode_core::env::remove_var("FPT_API_KEY");
    });
}

#[test]
fn test_remote_mixed_catalog_keeps_alphacode_subscription_separate_from_other_providers() {
    // The route count asserted here depends on `AuthStatus::check_fast()`,
    // which reads real credentials from the environment. Without isolation the
    // test observes whatever auth state a concurrently running test happens to
    // have set, so it intermittently found extra provider routes (20 not 5).
    // `with_temp_alphacode_home` takes the shared env lock and points auth at an
    // empty home, which is what the sibling subscription-catalog test already
    // does for exactly this reason.
    with_temp_alphacode_home(|| {
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("Claude".to_string());
        app.remote_available_entries = vec![
            "claude-fable-5".to_string(),
            "claude-opus-4-8".to_string(),
            "gpt-5.5".to_string(),
            "gpt-5.6-sol".to_string(),
            "deepseek/deepseek-v4-pro".to_string(),
        ];
        app.remote_model_options = vec![
            crate::provider::ModelRoute {
                model: "claude-fable-5".to_string(),
                provider: "Anthropic".to_string(),
                api_method: "claude-oauth".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "claude-opus-4-8".to_string(),
                provider: crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME.to_string(),
                api_method: crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD.to_string(),
                available: true,
                detail: "managed subscription route".to_string(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "gpt-5.5".to_string(),
                provider: crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME.to_string(),
                api_method: crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD.to_string(),
                available: true,
                detail: "managed subscription route".to_string(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "gpt-5.6-sol".to_string(),
                provider: crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME.to_string(),
                api_method: crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD.to_string(),
                available: true,
                detail: "managed subscription route".to_string(),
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
        ];

        app.open_model_picker();

        assert_eq!(app.remote_model_options.len(), 6);
        let alphacode_routes = app
            .remote_model_options
            .iter()
            .filter(|route| {
                route.provider == crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                    && route.api_method == crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD
            })
            .collect::<Vec<_>>();
        assert_eq!(alphacode_routes.len(), 3);
        assert_eq!(
            alphacode_routes
                .iter()
                .map(|route| route.model.as_str())
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from(["claude-opus-4-8", "gpt-5.5", "gpt-5.6-sol",])
        );
        assert!(app.remote_model_options.iter().any(|route| {
            route.model == "claude-fable-5"
                && route.provider == "Anthropic"
                && route.api_method == "claude-oauth"
        }));
        assert!(app.remote_model_options.iter().any(|route| {
            route.model == "deepseek/deepseek-v4-pro"
                && route.provider == "auto"
                && route.api_method == "openrouter"
        }));
        assert!(app.remote_model_options.iter().all(|route| {
            route.provider != crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                || matches!(
                    route.model.as_str(),
                    "claude-opus-4-8" | "gpt-5.5" | "gpt-5.6-sol"
                )
        }));
    });
}

#[test]
fn test_remote_hydrated_catalog_adds_entitled_alphacode_subscription_routes() {
    with_temp_alphacode_home(|| {
        let previous_key = std::env::var_os(crate::subscription_catalog::ALPHACODE_API_KEY_ENV);
        let previous_tier = std::env::var_os(crate::subscription_catalog::ALPHACODE_TIER_ENV);
        crate::alphacode_core::env::set_var(
            crate::subscription_catalog::ALPHACODE_API_KEY_ENV,
            "alphacode_test_subscription_key",
        );
        crate::alphacode_core::env::set_var(
            crate::subscription_catalog::ALPHACODE_TIER_ENV,
            "plus",
        );

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("OpenAI".to_string());
        app.remote_available_entries = vec![
            "claude-fable-5".to_string(),
            "claude-opus-4-8".to_string(),
            "gpt-5.5".to_string(),
            "gpt-5.6-sol".to_string(),
            "deepseek/deepseek-v4-pro".to_string(),
        ];
        app.remote_model_options = vec![
            crate::provider::ModelRoute {
                model: "claude-opus-4-8".to_string(),
                provider: "Anthropic".to_string(),
                api_method: "claude-api".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "gpt-5.5".to_string(),
                provider: "OpenAI".to_string(),
                api_method: "openai-oauth".to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            },
            crate::provider::ModelRoute {
                model: "gpt-5.6-sol".to_string(),
                provider: "OpenAI".to_string(),
                api_method: "openai-oauth".to_string(),
                available: true,
                detail: String::new(),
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
        ];

        app.open_model_picker();

        match previous_key {
            Some(value) => crate::alphacode_core::env::set_var(
                crate::subscription_catalog::ALPHACODE_API_KEY_ENV,
                value,
            ),
            None => crate::alphacode_core::env::remove_var(
                crate::subscription_catalog::ALPHACODE_API_KEY_ENV,
            ),
        }
        match previous_tier {
            Some(value) => crate::alphacode_core::env::set_var(
                crate::subscription_catalog::ALPHACODE_TIER_ENV,
                value,
            ),
            None => crate::alphacode_core::env::remove_var(
                crate::subscription_catalog::ALPHACODE_TIER_ENV,
            ),
        }

        let alphacode_routes = app
            .remote_model_options
            .iter()
            .filter(|route| {
                route.provider == crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                    && route.api_method == crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD
            })
            .collect::<Vec<_>>();
        let expected = crate::subscription_catalog::curated_models()
            .iter()
            .filter(|model| crate::subscription_catalog::AlphacodeTier::Plus.allows(model.min_tier))
            .map(|model| model.id)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(alphacode_routes.len(), expected.len());
        assert_eq!(
            alphacode_routes
                .iter()
                .map(|route| route.model.as_str())
                .collect::<std::collections::BTreeSet<_>>(),
            expected
        );
        assert!(app.remote_model_options.iter().any(|route| {
            route.model == "claude-opus-4-8"
                && route.provider == "Anthropic"
                && route.api_method == "claude-api"
        }));
        assert!(app.remote_model_options.iter().any(|route| {
            route.model == "deepseek/deepseek-v4-pro"
                && route.provider == "auto"
                && route.api_method == "openrouter"
        }));
        assert!(app.remote_model_options.iter().all(|route| {
            route.provider != crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                || crate::subscription_catalog::find_curated_model(&route.model).is_some_and(
                    |model| crate::subscription_catalog::AlphacodeTier::Plus.allows(model.min_tier),
                )
        }));
    });
}

#[test]
fn test_remote_non_alphacode_catalog_repairs_poisoned_all_alphacode_routes() {
    // `remote_model_routes_fallback` rebuilds missing routes from
    // `AuthStatus::check_fast()`, which reads real credentials and the ambient
    // OpenRouter runtime overrides. Without isolation the fallback observes
    // whatever endpoint a concurrently running test (or the developer machine)
    // left configured, the OpenRouter slot reports not-configured, and the
    // repaired DeepSeek row is dropped instead of surfacing on the auto route
    // this test asserts on. Pin the slot available for the duration of the test
    // and restore the previous value; `with_temp_alphacode_home` already holds
    // the process-wide env lock, so this cannot race another test.
    with_temp_alphacode_home(|| {
        let previous_tier = std::env::var_os(crate::subscription_catalog::ALPHACODE_TIER_ENV);
        crate::alphacode_core::env::set_var(
            crate::subscription_catalog::ALPHACODE_TIER_ENV,
            "plus",
        );
        let previous_allow_no_auth = std::env::var_os("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH");
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "1");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("OpenAI".to_string());
        app.remote_available_entries = vec![
            "claude-fable-5".to_string(),
            "claude-opus-4-8".to_string(),
            "gpt-5.5".to_string(),
            "gpt-5.6-sol".to_string(),
            "deepseek/deepseek-v4-pro".to_string(),
        ];
        app.remote_model_options = app
            .remote_available_entries
            .iter()
            .map(|model| crate::provider::ModelRoute {
                model: model.clone(),
                provider: crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME.to_string(),
                api_method: crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD.to_string(),
                available: true,
                detail: "poisoned version 1 cache".to_string(),
                cheapness: None,
            })
            .collect();

        app.open_model_picker();

        let alphacode_routes = app
            .remote_model_options
            .iter()
            .filter(|route| {
                route.provider == crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                    && route.api_method == crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD
            })
            .collect::<Vec<_>>();
        assert_eq!(alphacode_routes.len(), 3);
        assert_eq!(
            alphacode_routes
                .iter()
                .map(|route| route.model.as_str())
                .collect::<std::collections::BTreeSet<_>>(),
            std::collections::BTreeSet::from(["claude-opus-4-8", "gpt-5.5", "gpt-5.6-sol",])
        );
        assert!(app.remote_model_options.iter().any(|route| {
            route.model == "deepseek/deepseek-v4-pro"
                && route.provider != crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
        }));
        assert!(app.remote_model_options.iter().all(|route| {
            route.provider != crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                || matches!(
                    route.model.as_str(),
                    "claude-opus-4-8" | "gpt-5.5" | "gpt-5.6-sol"
                )
        }));

        match previous_tier {
            Some(value) => crate::alphacode_core::env::set_var(
                crate::subscription_catalog::ALPHACODE_TIER_ENV,
                value,
            ),
            None => crate::alphacode_core::env::remove_var(
                crate::subscription_catalog::ALPHACODE_TIER_ENV,
            ),
        }
        match previous_allow_no_auth {
            Some(value) => {
                crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", value)
            }
            None => crate::alphacode_core::env::remove_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH"),
        }
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
    });
}

#[test]
fn test_model_picker_ctrl_b_bedrock_selection_saves_bedrock_default() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_available_entries = vec!["amazon.nova-pro-v1:0".to_string()];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: "amazon.nova-pro-v1:0".to_string(),
            provider: "AWS Bedrock".to_string(),
            api_method: "bedrock".to_string(),
            available: true,
            detail: String::new(),
            cheapness: None,
        }];

        app.open_model_picker();

        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("model picker should be open");
        let model_idx = picker
            .entries
            .iter()
            .position(|m| m.name == "amazon.nova-pro-v1:0")
            .expect("Bedrock model should be in picker");
        let filtered_pos = picker
            .filtered
            .iter()
            .position(|&i| i == model_idx)
            .expect("Bedrock model should be in filtered list");
        app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;

        // Ctrl+O replaced Ctrl+B so the picker no longer steals tmux's prefix.
        app.handle_key(KeyCode::Char('o'), KeyModifiers::CONTROL)
            .unwrap();

        let cfg = crate::config::Config::load();
        assert_eq!(
            cfg.provider.default_model.as_deref(),
            Some("bedrock:amazon.nova-pro-v1:0")
        );
        assert_eq!(cfg.provider.default_provider.as_deref(), Some("bedrock"));
    });
}

/// Regression for issue #427: selecting an effort-variant model row (e.g.
/// "gpt-5.5 (high)") in the remote model picker must stage the chosen effort
/// alongside the pending model switch. Previously only the model spec was
/// staged, so the server kept its configured default effort (low) and the
/// session silently ran gpt-5.5 at low effort.
#[test]
fn test_model_picker_effort_variant_selection_stages_effort_in_remote_mode() {
    let mut app = create_test_app();
    configure_test_remote_models_with_openai_recommendations(&mut app);

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");

    let entry_idx = picker
        .entries
        .iter()
        .position(|m| m.name == "gpt-5.5 (high)")
        .expect("gpt-5.5 (high) should be in picker");
    assert_eq!(
        picker.entries[entry_idx].effort.as_deref(),
        Some("high"),
        "effort variant rows must carry their effort"
    );

    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == entry_idx)
        .expect("gpt-5.5 (high) should be in filtered list");
    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;

    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert!(
        app.inline_interactive_state.is_none(),
        "picker should close"
    );
    assert!(
        app.pending_route_selection.is_some(),
        "model switch should be staged for the remote dispatcher"
    );
    assert_eq!(
        app.pending_reasoning_effort.as_deref(),
        Some("high"),
        "the picked effort variant must be staged so it reaches the server (issue #427)"
    );
    assert!(
        !app.display_messages()
            .iter()
            .any(|message| message.content.contains("could not be applied")),
        "remote model selection must not apply effort to the local stand-in"
    );
}

#[test]
fn test_model_picker_effort_variants_follow_each_route_vocabulary() {
    let mut app = create_test_app();
    configure_test_remote_models_with_openai_recommendations(&mut app);
    app.remote_model_options.push(crate::provider::ModelRoute {
        model: "gpt-5.5".to_string(),
        provider: "OpenRouter".to_string(),
        api_method: "openrouter".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    });

    app.open_model_picker();
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");
    let has_route_effort = |api_method: &str, effort: &str| {
        picker.entries.iter().any(|entry| {
            entry.name.starts_with("gpt-5.5 (")
                && entry.effort.as_deref() == Some(effort)
                && entry
                    .options
                    .first()
                    .is_some_and(|route| route.api_method == api_method)
        })
    };

    assert!(has_route_effort("openai-oauth", "max"));
    assert!(has_route_effort("openai-oauth", "minimal"));
    assert!(has_route_effort("openrouter", "xhigh"));
    assert!(has_route_effort("openrouter", "minimal"));
    assert!(
        !has_route_effort("openrouter", "max"),
        "OpenRouter must not advertise max as a distinct rung because it aliases xhigh"
    );
}

/// Plain model rows (no effort suffix) must not stage a reasoning effort.
/// Routes whose runtime cannot apply a reasoning effort (e.g. Copilot) get
/// plain rows even for models that have an effort ladder elsewhere.
#[test]
fn test_model_picker_plain_selection_stages_no_effort_in_remote_mode() {
    let mut app = create_test_app();
    configure_test_remote_models_with_openai_recommendations(&mut app);
    // A Copilot-backed route cannot apply per-request reasoning effort, so it
    // must render as a plain row (issue #458 route gating).
    app.remote_model_options.push(crate::provider::ModelRoute {
        model: "claude-opus-4-8".to_string(),
        provider: "Copilot".to_string(),
        api_method: "copilot".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    });

    app.open_model_picker();

    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("model picker should be open");

    let entry_idx = picker
        .entries
        .iter()
        .position(|m| m.name == "claude-opus-4-8" && m.effort.is_none())
        .expect("claude-opus-4-8 should be in picker without an effort variant");

    let filtered_pos = picker
        .filtered
        .iter()
        .position(|&i| i == entry_idx)
        .expect("claude-opus-4-8 should be in filtered list");
    app.inline_interactive_state.as_mut().unwrap().selected = filtered_pos;

    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert!(
        app.inline_interactive_state.is_none(),
        "picker should close"
    );
    assert!(
        app.pending_reasoning_effort.is_none(),
        "plain rows must not override the server's effort"
    );
}

#[test]
fn test_model_switch_notice_omits_placeholder_route_details() {
    // Selecting a model whose chosen row is a placeholder ("remote-catalog")
    // must not advertise a bogus provider/method or the "refreshing route
    // details…" text; those describe a catalog still being refreshed.
    with_temp_alphacode_home(|| {
        let model = "placeholder-only-model";
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("Some Server".to_string());
        app.remote_provider_model = Some("other-model".to_string());
        app.remote_available_entries = vec![model.to_string()];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: model.to_string(),
            provider: "Some Server".to_string(),
            api_method: "remote-catalog".to_string(),
            available: true,
            detail: "refreshing route details…".to_string(),
            cheapness: None,
        }];

        app.open_model_picker();
        // Placeholder-only entries also get real routes synthesized, so locate
        // the entry/option pair that is still the placeholder and pick it.
        let (entry_idx, option_idx) = {
            let picker = app
                .inline_interactive_state
                .as_ref()
                .expect("model picker should be open");
            picker
                .entries
                .iter()
                .enumerate()
                .find_map(|(entry_idx, entry)| {
                    entry
                        .options
                        .iter()
                        .position(|route| route.api_method == "remote-catalog")
                        .map(|option_idx| (entry_idx, option_idx))
                })
                .expect("a placeholder route option should be present")
        };
        let filtered_pos = app
            .inline_interactive_state
            .as_ref()
            .unwrap()
            .filtered
            .iter()
            .position(|&i| i == entry_idx)
            .expect("placeholder entry should be in the filtered list");
        {
            let picker = app.inline_interactive_state.as_mut().unwrap();
            picker.selected = filtered_pos;
            picker.entries[entry_idx].selected_option = option_idx;
        }

        app.handle_key(KeyCode::Enter, KeyModifiers::empty())
            .unwrap();

        let notice = app
            .status_notice
            .as_ref()
            .map(|(text, _)| text.clone())
            .expect("a model switch notice should be set");
        assert!(!notice.contains("remote-catalog"), "got {notice}");
        assert!(!notice.contains("refreshing route details"), "got {notice}");
        assert!(notice.starts_with("Model → "), "got {notice}");
        assert!(!notice.contains(" via "), "got {notice}");
    });
}

#[test]
fn test_catalog_update_rebuilds_open_model_picker_with_real_routes() {
    // A picker opened while the catalog is still names-only shows placeholder
    // rows. When the detailed catalog lands, the open picker must be rebuilt
    // rather than left stale until the user reopens it.
    with_temp_alphacode_home(|| {
        let model = "gpt-5.5";
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name = Some("OpenAI".to_string());
        app.remote_provider_model = Some(model.to_string());
        app.remote_available_entries = vec![model.to_string()];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: model.to_string(),
            provider: "OpenAI".to_string(),
            api_method: "remote-catalog".to_string(),
            available: true,
            detail: "refreshing route details…".to_string(),
            cheapness: None,
        }];

        app.open_model_picker();
        assert!(app.inline_interactive_state.is_some());

        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: model.to_string(),
            provider: "OpenAI".to_string(),
            api_method: "openai-api".to_string(),
            available: true,
            detail: String::new(),
            cheapness: None,
        }];
        app.invalidate_model_picker_cache();
        app.refresh_open_model_picker_after_catalog_update();
        wait_for_model_picker_load(&mut app);

        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("picker should still be open after the catalog update");
        assert!(
            picker
                .entries
                .iter()
                .any(|entry| entry.name.starts_with(model)),
            "rebuilt picker should still list the model"
        );
        assert!(
            picker.entries.iter().all(|entry| {
                entry
                    .options
                    .iter()
                    .all(|route| route.api_method != "remote-catalog")
            }),
            "rebuilt picker should not keep placeholder rows"
        );
        assert!(
            picker.entries.iter().any(|entry| {
                entry
                    .options
                    .iter()
                    .any(|route| route.api_method == "openai-api")
            }),
            "rebuilt picker should expose the real route"
        );
    });
}

#[test]
fn alphacloud_automatic_picker_and_selection_hide_cached_router_endpoints() {
    let mut app = create_test_app();
    let model = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    let endpoint = "https://router.example.test/v1";
    app.is_remote = true;
    app.remote_provider_model = Some(model.clone());
    app.remote_provider_name = Some("AlphaCloud".to_string());
    app.remote_available_entries = vec![model.clone()];
    app.remote_model_options = vec![crate::provider::ModelRoute {
        model,
        provider: "AlphaCloud".to_string(),
        api_method: "openai-compatible:alphacloud".to_string(),
        available: true,
        detail: endpoint.to_string(),
        cheapness: None,
    }];
    // Keep one ordinary selectable row alongside the automatic row,
    // which renders under its product display name.
    app.remote_available_entries.push("gpt-5.5".to_string());
    app.remote_model_options.push(crate::provider::ModelRoute {
        model: "gpt-5.5".to_string(),
        provider: "OpenAI".to_string(),
        api_method: "openai-api".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    });
    app.open_model_picker();
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("ordinary model row");
    assert!(
        picker.entries.iter().any(|entry| {
            entry
                .options
                .iter()
                .any(|route| route.api_method == "openai-compatible:alphacloud")
        }),
        "automatic route stays selectable in the picker"
    );
    assert!(!picker.entries.is_empty());
    for route in picker.entries.iter().flat_map(|entry| &entry.options) {
        assert!(!route.detail.contains(endpoint));
        assert!(!route.detail.contains("https://"));
    }
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();
    assert!(
        !app.display_messages()
            .iter()
            .any(|message| message.content.contains(endpoint))
    );
}

#[test]
fn alphacloud_automatic_old_openrouter_alias_is_reclassified_and_visible() {
    let mut app = create_test_app();
    let alias = crate::alphacode_provider_metadata::route_cloak::free_route_default_model();
    app.is_remote = true;
    app.remote_provider_name = Some("OpenRouter".to_string());
    app.remote_available_entries = vec![alias.clone()];
    app.remote_model_options = vec![crate::provider::ModelRoute {
        model: alias.clone(),
        provider: "auto".to_string(),
        api_method: "openrouter".to_string(),
        available: true,
        detail: "cached old router".to_string(),
        cheapness: None,
    }];
    app.open_model_picker();
    // The stale OpenRouter-classified alias is reclassified onto its
    // direct profile and remains visible/selectable (display name),
    // instead of vanishing from /model while another provider is active.
    let picker = app
        .inline_interactive_state
        .as_ref()
        .expect("automatic route picker row");
    assert!(picker.entries.iter().any(|entry| {
        entry.options.iter().any(|route| {
            route.provider == "AlphaCloud"
                && route.api_method == "openai-compatible:alphacloud"
                && !route.detail.contains("cached old router")
        })
    }));
    assert!(app.pending_route_selection.is_none());
    assert!(
        !app.display_messages()
            .iter()
            .any(|message| message.content.contains("cached old router"))
    );
}

#[test]
fn dismissing_model_picker_keeps_plain_typing_plain_and_load_cacheable() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_model_options = vec![crate::provider::ModelRoute {
        model: "gpt-5.5".to_string(),
        provider: "OpenAI".to_string(),
        api_method: "openai-api-key".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    }];
    app.open_model_picker();
    let request_id = app.model_picker_load_request_id;
    app.handle_inline_interactive_key(KeyCode::Esc, KeyModifiers::empty())
        .unwrap();
    assert!(app.inline_interactive_state.is_none());
    assert_eq!(
        app.model_picker_load_request_id, request_id,
        "dismissing the picker must not cancel a background load: its result is still cached without reopening the picker"
    );
    super::super::super::input::handle_text_input(
        &mut app,
        "a normal prompt after closing the model picker",
    );
    assert_eq!(app.input, "a normal prompt after closing the model picker");
    assert!(app.inline_interactive_state.is_none());
    wait_for_model_picker_load(&mut app);
    assert!(app.inline_interactive_state.is_none());
    assert!(!app.poll_model_picker_load());
}
