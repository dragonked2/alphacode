//! Provider lifecycle regression scenarios.
use super::*;

#[test]
fn typed_auth_request_provider_id_wins_over_legacy_hint() {
    let request = AuthActivationRequest::new(
        Some("openai".to_string()),
        Some(AuthChanged::new("cerebras")),
    );

    assert_eq!(request.provider_id().as_deref(), Some("cerebras"));
    assert_eq!(
        provider_display_label(request.provider_id().as_deref()).as_deref(),
        Some("Cerebras")
    );
}

#[test]
fn direct_login_provider_ids_are_normalized_with_display_labels() {
    for (hint, normalized, label) in [
        ("claude", "claude", "Anthropic/Claude"),
        ("anthropic", "claude", "Anthropic/Claude"),
        ("anthropic-api", "claude-api", "Anthropic API"),
        ("claude-api", "claude-api", "Anthropic API"),
        ("openai", "openai", "OpenAI"),
        ("openai-key", "openai-api", "OpenAI API"),
        ("openrouter", "openrouter", "OpenRouter"),
        ("subscription", "alphacode", "AlphaCode Subscription"),
        ("bedrock", "bedrock", "AWS Bedrock"),
        ("cursor", "cursor", "Cursor"),
        ("copilot", "copilot", "GitHub Copilot"),
        ("gemini", "gemini", "Google Gemini"),
        ("antigravity", "antigravity", "Antigravity"),
    ] {
        assert_eq!(normalized_auth_provider_id(Some(hint)), Some(normalized));
        assert_eq!(provider_display_label(Some(hint)).as_deref(), Some(label));
    }
}

#[test]
fn every_model_login_provider_has_explicit_lifecycle_normalization() {
    let mut missing = Vec::new();
    for provider in crate::provider_catalog::login_providers() {
        let is_non_model_auth_surface = matches!(
            provider.target,
            crate::provider_catalog::LoginProviderTarget::AutoImport
                | crate::provider_catalog::LoginProviderTarget::Google
        );
        let normalized = normalized_auth_provider_id(Some(provider.id));
        if is_non_model_auth_surface {
            assert!(
                normalized.is_none(),
                "non-model auth provider {} should stay out of model lifecycle normalization",
                provider.id
            );
        } else if normalized.is_none() {
            missing.push(provider.id);
        }
    }

    assert!(
        missing.is_empty(),
        "model login providers missing lifecycle normalization: {:?}",
        missing
    );
}

#[test]
fn direct_login_provider_activation_sets_runtime_identity_and_active_provider() {
    // Sandbox ALPHACODE_HOME so activation's env-file credential sync (#453)
    // cannot read the developer's real ~/.config/alphacode/*.env files and
    // leak keys into this process during the matrix run.
    let _sandbox =
        crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");

    for (provider, runtime, active) in [
        ("claude", "claude", "claude"),
        ("claude-api", "claude-api", "claude"),
        ("openai", "openai", "openai"),
        ("openai-api", "openai-api", "openai"),
        ("openrouter", "openrouter", "openrouter"),
        ("alphacode", "alphacode", "openrouter"),
        ("bedrock", "bedrock", "bedrock"),
        ("cursor", "cursor", "cursor"),
        ("copilot", "copilot", "copilot"),
        ("gemini", "gemini", "gemini"),
        ("antigravity", "antigravity", "antigravity"),
    ] {
        crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
        crate::alphacode_core::env::remove_var("ALPHACODE_ACTIVE_PROVIDER");
        crate::alphacode_core::env::remove_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");

        let activation = activate_auth_change(&AuthActivationRequest::new(
            None,
            Some(AuthChanged::new(provider)),
        ));

        assert_eq!(activation.provider_id.as_deref(), Some(provider));
        assert_eq!(
            std::env::var("ALPHACODE_RUNTIME_PROVIDER").as_deref(),
            Ok(runtime)
        );
        assert_eq!(
            std::env::var("ALPHACODE_ACTIVE_PROVIDER").as_deref(),
            Ok(active)
        );
        assert_eq!(
            std::env::var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT").as_deref(),
            Ok("1")
        );
    }
}

#[test]
fn direct_login_provider_descriptor_matrix_has_full_lifecycle_parity() {
    // Sandbox ALPHACODE_HOME for the same reason as the activation matrix
    // above: keep the #453 credential sync away from real env files.
    let _sandbox =
        crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");

    let mut covered = Vec::new();
    for provider in crate::provider_catalog::login_providers() {
        let Some((normalized, runtime, active, switch_prefix)) = (match provider.target {
            crate::provider_catalog::LoginProviderTarget::Alphacode => {
                Some(("alphacode", "alphacode", "openrouter", ""))
            }
            crate::provider_catalog::LoginProviderTarget::Claude => {
                Some(("claude", "claude", "claude", "claude-oauth"))
            }
            crate::provider_catalog::LoginProviderTarget::ClaudeApiKey => {
                Some(("claude-api", "claude-api", "claude", "claude-api"))
            }
            crate::provider_catalog::LoginProviderTarget::AgentRouterAnthropic => Some((
                "agentrouter-anthropic",
                "agentrouter-anthropic",
                "claude",
                "agentrouter-anthropic",
            )),
            crate::provider_catalog::LoginProviderTarget::OpenAi => {
                Some(("openai", "openai", "openai", "openai-oauth"))
            }
            crate::provider_catalog::LoginProviderTarget::OpenAiApiKey => {
                Some(("openai-api", "openai-api", "openai", "openai-api"))
            }
            crate::provider_catalog::LoginProviderTarget::OpenRouter => {
                Some(("openrouter", "openrouter", "openrouter", "openrouter"))
            }
            crate::provider_catalog::LoginProviderTarget::Bedrock => {
                Some(("bedrock", "bedrock", "bedrock", "bedrock"))
            }
            crate::provider_catalog::LoginProviderTarget::Cursor => {
                Some(("cursor", "cursor", "cursor", "cursor"))
            }
            crate::provider_catalog::LoginProviderTarget::Copilot => {
                Some(("copilot", "copilot", "copilot", "copilot"))
            }
            crate::provider_catalog::LoginProviderTarget::Gemini => {
                Some(("gemini", "gemini", "gemini", "gemini"))
            }
            crate::provider_catalog::LoginProviderTarget::Antigravity => {
                Some(("antigravity", "antigravity", "antigravity", "antigravity"))
            }
            crate::provider_catalog::LoginProviderTarget::Muse => {
                Some(("muse", "muse", "muse", "muse"))
            }
            _ => None,
        }) else {
            continue;
        };

        covered.push(provider.id);
        assert_eq!(
            normalized_auth_provider_id(Some(provider.id)),
            Some(normalized),
            "{} descriptor id must normalize into the auth lifecycle",
            provider.id
        );
        for alias in provider.aliases {
            assert_eq!(
                normalized_auth_provider_id(Some(alias)),
                Some(normalized),
                "{} alias `{}` must normalize into the same auth lifecycle provider",
                provider.id,
                alias
            );
        }
        assert_eq!(
            provider_display_label(Some(provider.id)).as_deref(),
            Some(provider.display_name),
            "{} descriptor display label must be user-visible auth label",
            provider.id
        );

        crate::alphacode_core::env::remove_var("ALPHACODE_RUNTIME_PROVIDER");
        crate::alphacode_core::env::remove_var("ALPHACODE_ACTIVE_PROVIDER");
        crate::alphacode_core::env::remove_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");

        let activation = activate_auth_change(&AuthActivationRequest::new(
            None,
            Some(AuthChanged::new(provider.id)),
        ));
        assert_eq!(activation.provider_id.as_deref(), Some(normalized));
        assert_eq!(
            activation.provider_label.as_deref(),
            Some(provider.display_name)
        );
        assert_eq!(
            std::env::var("ALPHACODE_RUNTIME_PROVIDER").as_deref(),
            Ok(runtime)
        );
        assert_eq!(
            std::env::var("ALPHACODE_ACTIVE_PROVIDER").as_deref(),
            Ok(active)
        );
        assert_eq!(
            std::env::var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT").as_deref(),
            Ok("1")
        );
        let expected_switch = if switch_prefix.is_empty() {
            "shared-model".to_string()
        } else {
            format!("{switch_prefix}:shared-model")
        };
        assert_eq!(
            activation.model_switch_request("ignored-runtime", "shared-model"),
            expected_switch,
            "{} direct auth model switch must preserve its canonical route identity",
            provider.id
        );
    }

    for expected in [
        "claude",
        "anthropic-api",
        "openai",
        "openai-api",
        "openrouter",
        "alphacode",
        "bedrock",
        "cursor",
        "copilot",
        "gemini",
        "antigravity",
        "muse",
    ] {
        assert!(
            covered.contains(&expected),
            "direct provider parity matrix did not cover {expected}: {covered:?}"
        );
    }
}

#[test]
fn model_switch_request_prefixes_openai_compatible_profiles_with_profile_id() {
    assert_eq!(
        model_switch_request_for_provider_id(Some("cerebras"), "mock-auth", "llama3.1-8b"),
        "cerebras:llama3.1-8b"
    );
    assert_eq!(
        model_switch_request_for_provider_id(Some("cerebras"), "openrouter", "llama3.1-8b"),
        "cerebras:llama3.1-8b"
    );
}

#[test]
fn model_switch_request_is_provider_explicit_for_all_auth_providers() {
    for (provider, expected) in [
        ("claude", "claude-oauth:shared-model"),
        ("anthropic", "claude-oauth:shared-model"),
        ("anthropic-api", "claude-api:shared-model"),
        ("openai", "openai-oauth:shared-model"),
        ("openai-api", "openai-api:shared-model"),
        ("openrouter", "openrouter:shared-model"),
        ("alphacode", "shared-model"),
        ("azure-openai", "openrouter:shared-model"),
        ("bedrock", "bedrock:shared-model"),
        ("cursor", "cursor:shared-model"),
        ("copilot", "copilot:shared-model"),
        ("gemini", "gemini:shared-model"),
        ("antigravity", "antigravity:shared-model"),
        ("cerebras", "cerebras:shared-model"),
    ] {
        assert_eq!(
            model_switch_request_for_provider_id(Some(provider), "mock-auth", "shared-model"),
            expected,
            "{provider} auth switch request must route explicitly so duplicate model IDs cannot select the wrong provider"
        );
    }
}

#[test]
fn orcarouter_logins_share_one_lifecycle_identity() {
    let _sandbox =
        crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");

    // Both OrcaRouter entry points must normalize to the *same* identity:
    // one inference profile, one credential slot, one catalog namespace.
    for hint in [
        "orcarouter",
        "orca-router",
        "orcarouter-api",
        "orcarouter-oauth",
        "orca-router-auth",
        "orcarouter-pkce",
        "orcarouter-auth",
    ] {
        assert_eq!(
            normalized_auth_provider_id(Some(hint)),
            Some("orcarouter"),
            "{hint} must normalize to the shared OrcaRouter profile"
        );
    }
    assert_eq!(
        model_switch_request_for_provider_id(Some("orcarouter-oauth"), "mock", "orcarouter/auto"),
        "orcarouter:orcarouter/auto"
    );
    assert_eq!(
        provider_display_label(Some("orcarouter-oauth")).as_deref(),
        Some("OrcaRouter")
    );

    let activation = activate_auth_change(&AuthActivationRequest::new(
        None,
        Some(AuthChanged::new("orcarouter-oauth")),
    ));
    assert_eq!(activation.provider_id.as_deref(), Some("orcarouter"));
    assert_eq!(
        std::env::var("ALPHACODE_OPENROUTER_API_BASE").as_deref(),
        Ok("https://api.orcarouter.ai/v1")
    );
}

#[test]
fn alphacode_auth_lifecycle_matches_only_managed_subscription_routes() {
    let activation = AuthActivationResult {
        provider_id: Some("alphacode".to_string()),
        provider_label: Some("AlphaCode Subscription".to_string()),
        activated_model: Some("gpt-5.5".to_string()),
        expected_runtime: Some("alphacode-subscription".to_string()),
        expected_catalog_namespace: Some("alphacode-subscription".to_string()),
    };
    let routes = vec![
        route("gpt-5.5", "OpenRouter", "openrouter", true),
        route(
            "gpt-5.5",
            "AlphaCode Subscription",
            crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD,
            true,
        ),
    ];

    let report = validate_catalog_invariants(&activation, Some("gpt-5.5"), &routes);
    assert!(
        report.ok(),
        "canonical AlphaCode route should match: {report:?}"
    );
    assert_eq!(report.selectable_provider_routes, 1);
    assert_eq!(
        report.route_sample,
        vec![format!(
            "`gpt-5.5` via {}",
            crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD
        )]
    );
    assert_eq!(
        activation.model_switch_request("AlphaCode Subscription", "gpt-5.5"),
        "gpt-5.5"
    );
}

#[test]
fn post_auth_model_selection_reselects_duplicate_model_name_from_matching_provider_route() {
    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: Some("llama3.1-8b".to_string()),
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![
        route(
            "llama3.1-8b",
            "Other Gateway",
            "openai-compatible:other",
            true,
        ),
        route(
            "llama3.1-8b",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, Some("llama3.1-8b"), &routes),
        Some("llama3.1-8b".to_string()),
        "duplicate model IDs must force an explicit provider-profile model switch"
    );
}

#[test]
fn catalog_invariants_pass_when_selected_model_matches_provider_route() {
    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: Some("llama3.1-8b".to_string()),
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![
        route("gpt-5.5", "OpenAI", "openai", true),
        route(
            "llama3.1-8b",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
    ];

    let report = validate_catalog_invariants(&activation, Some("llama3.1-8b"), &routes);

    assert!(
        report.ok(),
        "unexpected warning: {:?}",
        report.warning_message()
    );
    assert_eq!(report.selectable_provider_routes, 1);
}

#[test]
fn catalog_invariants_reject_generic_openai_compatible_route_for_namespaced_auth() {
    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: Some("llama3.1-8b".to_string()),
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![route("llama3.1-8b", "Cerebras", "openai-compatible", true)];

    let report = validate_catalog_invariants(&activation, Some("llama3.1-8b"), &routes);

    assert!(
        !report.ok(),
        "generic openai-compatible route should not satisfy namespaced auth: {report:?}"
    );
    assert_eq!(report.selectable_provider_routes, 0);
    assert!(
        report
            .warning_message()
            .expect("warning")
            .contains("Expected selectable Cerebras model routes")
    );
}

#[test]
fn catalog_invariants_warn_when_selected_model_is_from_stale_provider() {
    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: Some("llama3.1-8b".to_string()),
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![route("gpt-5.5", "OpenAI", "openai", true)];

    let report = validate_catalog_invariants(&activation, Some("gpt-5.5"), &routes);

    assert!(!report.ok());
    let warning = report.warning_message().expect("warning expected");
    assert!(warning.contains("Expected selectable Cerebras model routes"));
    assert!(warning.contains("Selected model: `gpt-5.5`"));
}

#[test]
fn post_auth_model_selection_prefers_matching_provider_route_over_stale_model() {
    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: Some("qwen-3-235b-a22b-instruct-2507".to_string()),
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![
        route("gpt-5.5", "OpenAI", "openai", true),
        route(
            "qwen-3-235b-a22b-instruct-2507",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
        route(
            "llama3.1-8b",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, Some("gpt-5.5"), &routes).as_deref(),
        Some("qwen-3-235b-a22b-instruct-2507")
    );
    assert_eq!(
        provider_model_to_select_after_auth(
            &activation,
            Some("qwen-3-235b-a22b-instruct-2507"),
            &routes
        ),
        None
    );
}

#[test]
fn post_auth_model_selection_prefers_anthropic_flagship_over_catalog_order() {
    // Live Anthropic catalogs list `claude-haiku-4-5-...` before the
    // flagship, and an API-key login supplies no activated model. Plain
    // catalog order would auto-select Haiku; the flagship-first fallback
    // must land on the curated quality-first default (Opus 5) instead.
    let activation = AuthActivationResult {
        provider_id: Some("claude-api".to_string()),
        provider_label: Some("Anthropic".to_string()),
        activated_model: None,
        expected_runtime: None,
        expected_catalog_namespace: None,
    };
    let routes = vec![
        route("claude-haiku-4-5-20251001", "Anthropic", "claude-api", true),
        route("claude-opus-4-6", "Anthropic", "claude-api", true),
        route("claude-opus-4-8", "Anthropic", "claude-api", true),
        route("claude-opus-5", "Anthropic", "claude-api", true),
        route("claude-fable-5", "Anthropic", "claude-api", true),
        route("claude-sonnet-4-6", "Anthropic", "claude-api", true),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("claude-opus-5"),
        "API-key login should auto-select the Anthropic flagship, not the first catalog route"
    );
}

#[test]
fn post_auth_model_selection_prefers_claude_oauth_flagship() {
    let activation = AuthActivationResult {
        provider_id: Some("claude".to_string()),
        provider_label: Some("Anthropic".to_string()),
        activated_model: None,
        expected_runtime: None,
        expected_catalog_namespace: None,
    };
    let routes = vec![
        route("claude-haiku-4-5", "Anthropic", "claude-oauth", true),
        route("claude-opus-4-8", "Anthropic", "claude-oauth", true),
        route("claude-opus-5", "Anthropic", "claude-oauth", true),
        route("claude-fable-5", "Anthropic", "claude-oauth", true),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("claude-opus-5")
    );
}

#[test]
fn post_auth_model_selection_prefers_openai_flagship_over_catalog_order() {
    let activation = AuthActivationResult {
        provider_id: Some("openai-api".to_string()),
        provider_label: Some("OpenAI".to_string()),
        activated_model: None,
        expected_runtime: None,
        expected_catalog_namespace: None,
    };
    let routes = vec![
        route("gpt-5.1", "OpenAI", "openai-api", true),
        route("gpt-5.5", "OpenAI", "openai-api", true),
        route("gpt-5.6-sol", "OpenAI", "openai-api", true),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("gpt-5.6-sol")
    );
}

#[test]
fn global_default_route_prefers_gpt_5_6_over_fable_and_preserves_route() {
    let routes = vec![
        route("gpt-5.5", "OpenAI", "openai-api-key", true),
        route("claude-fable-5", "Anthropic", "anthropic-api-key", true),
        route("gpt-5.6-sol", "OpenAI", "openai-oauth", true),
    ];

    let selected = globally_preferred_default_route(&routes).expect("strongest route");
    assert_eq!(selected.model, "gpt-5.6-sol");
    assert_eq!(selected.provider, "OpenAI");
    assert_eq!(selected.api_method, "openai-oauth");
}

#[test]
fn global_default_route_uses_clean_gpt_5_6_then_fable_before_weaker_models() {
    let clean_release = vec![
        route("claude-fable-5", "Anthropic", "claude-oauth", true),
        route("gpt-5.6", "OpenAI", "openai-api-key", true),
    ];
    assert_eq!(
        globally_preferred_default_route(&clean_release)
            .as_ref()
            .map(|route| route.model.as_str()),
        Some("gpt-5.6")
    );

    let unavailable_gpt = vec![
        route("gpt-5.6-sol", "OpenAI", "openai-api-key", false),
        route("gpt-5.5", "OpenAI", "openai-api-key", true),
        route("claude-fable-5", "Anthropic", "claude-oauth", true),
    ];
    assert_eq!(
        globally_preferred_default_route(&unavailable_gpt)
            .as_ref()
            .map(|route| route.model.as_str()),
        Some("claude-fable-5")
    );
}

#[test]
fn global_default_route_ignores_unavailable_routes_and_preserves_unknown_order() {
    let routes = vec![
        route("provider-a-frontier", "Provider A", "provider-a", true),
        route("gpt-5.6-sol", "OpenAI", "openai-api-key", false),
        route("provider-b-frontier", "Provider B", "provider-b", true),
    ];

    let selected = globally_preferred_default_route(&routes).expect("fallback route");
    assert_eq!(selected.model, "provider-a-frontier");
    assert_eq!(selected.api_method, "provider-a");
}

#[test]
fn post_auth_model_selection_falls_back_when_quality_first_model_is_unavailable() {
    let claude = activation_for_provider_id("claude-api");
    let claude_routes = vec![
        route("claude-opus-5", "Anthropic", "claude-api", false),
        route("claude-fable-5", "Anthropic", "claude-api", true),
        route("claude-opus-4-8", "Anthropic", "claude-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&claude, None, &claude_routes).as_deref(),
        Some("claude-fable-5")
    );

    let openai = activation_for_provider_id("openai-api");
    let openai_routes = vec![
        route("gpt-5.6-sol", "OpenAI", "openai-api", false),
        route("gpt-5.5", "OpenAI", "openai-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&openai, None, &openai_routes).as_deref(),
        Some("gpt-5.5")
    );

    let openai_routes_with_clean_release = vec![
        route("gpt-5.6-sol", "OpenAI", "openai-api", false),
        route("gpt-5.5", "OpenAI", "openai-api", true),
        route("gpt-5.6", "OpenAI", "openai-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&openai, None, &openai_routes_with_clean_release)
            .as_deref(),
        Some("gpt-5.6"),
        "a clean same-generation release should beat GPT 5.5 when Sol is unavailable"
    );
}

#[test]
fn post_auth_model_selection_keeps_catalog_order_for_unranked_providers() {
    // OpenAI-compatible / namespaced providers have no curated flagship
    // order; the fallback must preserve live-catalog order for them.
    //
    // Selection consults the process-global namespaced catalog, so hold the
    // shared test-env lock (and a private ALPHACODE_HOME) or a sibling test's
    // cached catalog decides this assertion depending on ordering.
    let _env = EnvGuard::new(&["ALPHACODE_HOME"]);
    let temp = tempfile::tempdir().expect("tempdir");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: None,
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![
        route(
            "llama3.1-8b",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
        route(
            "qwen-3-235b-a22b-instruct-2507",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("llama3.1-8b"),
        "providers without a curated flagship order keep live-catalog order"
    );
}

#[test]
fn post_auth_model_selection_prefers_newest_live_release_for_unranked_provider() {
    let _env = EnvGuard::new(&["ALPHACODE_HOME"]);
    let temp = tempfile::tempdir().expect("tempdir");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
    crate::alphacode_provider_openrouter::save_disk_cache_with_source_for_namespace(
        "cerebras",
        &[
            crate::alphacode_provider_openrouter::ModelInfo {
                id: "llama3.1-8b".to_string(),
                name: String::new(),
                context_length: None,
                pricing: Default::default(),
                created: Some(1_700_000_000),
                ..Default::default()
            },
            crate::alphacode_provider_openrouter::ModelInfo {
                id: "qwen-3-235b-a22b-instruct-2507".to_string(),
                name: String::new(),
                context_length: None,
                pricing: Default::default(),
                created: Some(1_800_000_000),
                ..Default::default()
            },
        ],
        Some("https://api.cerebras.ai/v1"),
    );

    let activation = AuthActivationResult {
        provider_id: Some("cerebras".to_string()),
        provider_label: Some("Cerebras".to_string()),
        activated_model: None,
        expected_runtime: Some("openai-compatible".to_string()),
        expected_catalog_namespace: Some("cerebras".to_string()),
    };
    let routes = vec![
        route(
            "llama3.1-8b",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
        route(
            "qwen-3-235b-a22b-instruct-2507",
            "Cerebras",
            "openai-compatible:cerebras",
            true,
        ),
    ];

    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("qwen-3-235b-a22b-instruct-2507"),
        "unranked providers should prefer the newest live release when the catalog includes release timestamps"
    );
}

#[test]
fn post_auth_auto_promotes_newer_frontier_release_not_yet_in_curated_list() {
    // The day Anthropic ships a stronger Opus than the curated flagship, the
    // live catalog carries it and it must auto-promote to the post-login
    // default without a code change. Here `claude-opus-4-9` beats the curated
    // baseline `claude-opus-4-8`.
    let activation = activation_for_provider_id("claude-api");
    let routes = vec![
        route("claude-haiku-4-5", "Anthropic", "claude-api", true),
        route("claude-opus-4-8", "Anthropic", "claude-api", true),
        route("claude-opus-4-9", "Anthropic", "claude-api", true),
        route("claude-sonnet-4-6", "Anthropic", "claude-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("claude-opus-4-9"),
        "a newer pure Opus flagship in the live catalog should auto-promote"
    );

    // Same for OpenAI: a future `gpt-5.7` beats the curated Sol 5.6 baseline.
    let activation = activation_for_provider_id("openai");
    let routes = vec![
        route("gpt-5-mini", "OpenAI", "openai", true),
        route("gpt-5.6-sol", "OpenAI", "openai", true),
        route("gpt-5.7", "OpenAI", "openai", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("gpt-5.7")
    );
}

#[test]
fn quality_first_defaults_are_not_displaced_by_lower_family_or_equal_release() {
    let claude = activation_for_provider_id("claude-api");
    let claude_routes = vec![
        route("claude-opus-4-9", "Anthropic", "claude-api", true),
        route("claude-fable-5", "Anthropic", "claude-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&claude, None, &claude_routes).as_deref(),
        Some("claude-fable-5"),
        "a newer lower-priority Opus release must not displace available Fable"
    );

    let openai = activation_for_provider_id("openai");
    let openai_routes = vec![
        route("gpt-5.6", "OpenAI", "openai", true),
        route("gpt-5.6-sol", "OpenAI", "openai", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&openai, None, &openai_routes).as_deref(),
        Some("gpt-5.6-sol"),
        "the base model at the same release must not displace the Sol quality profile"
    );
}

#[test]
fn post_auth_frontier_promotion_ignores_cheaper_and_specialized_variants() {
    // A newer *cheaper/specialized* variant must NOT auto-promote over the
    // curated flagship: only clean flagship ids qualify. Even though
    // `claude-haiku-5` and `gpt-6-mini`/`gpt-6-codex` have higher version
    // numbers, they carry non-flagship tier words and must be rejected, so
    // selection stays on the curated flagship.
    let activation = activation_for_provider_id("claude-api");
    let routes = vec![
        route("claude-haiku-5", "Anthropic", "claude-api", true),
        route("claude-opus-4-8", "Anthropic", "claude-api", true),
        route("claude-sonnet-5", "Anthropic", "claude-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("claude-opus-4-8"),
        "cheaper/other-family models must not auto-promote over the curated Opus flagship"
    );

    let activation = activation_for_provider_id("openai");
    let routes = vec![
        route("gpt-6-mini", "OpenAI", "openai", true),
        route("gpt-6-codex", "OpenAI", "openai", true),
        route("gpt-5.5", "OpenAI", "openai", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("gpt-5.5"),
        "mini/codex variants must not auto-promote over the clean gpt flagship"
    );
}

#[test]
fn post_auth_frontier_promotion_no_op_when_curated_is_still_newest() {
    // When the live catalog contains nothing newer than the curated flagship,
    // the curated quality order decides and frontier promotion is a no-op.
    let activation = activation_for_provider_id("claude-api");
    let routes = vec![
        route("claude-haiku-4-5-20251001", "Anthropic", "claude-api", true),
        route("claude-opus-4-6", "Anthropic", "claude-api", true),
        route("claude-opus-4-8", "Anthropic", "claude-api", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("claude-opus-4-8")
    );
}

#[test]
fn post_auth_frontier_promotion_covers_bedrock_and_gemini() {
    // Bedrock: a newer Opus 5 (vendor-prefixed + dated) auto-promotes over the
    // curated Opus 4 baseline, and never falls back to the year-old 3.5.
    let activation = activation_for_provider_id("bedrock");
    let routes = vec![
        route(
            "anthropic.claude-3-5-sonnet-20241022-v2:0",
            "AWS Bedrock",
            "bedrock",
            true,
        ),
        route(
            "anthropic.claude-opus-4-20250514-v1:0",
            "AWS Bedrock",
            "bedrock",
            true,
        ),
        route(
            "anthropic.claude-opus-5-20260101-v1:0",
            "AWS Bedrock",
            "bedrock",
            true,
        ),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("anthropic.claude-opus-5-20260101-v1:0"),
        "a newer Bedrock Opus must auto-promote over the curated Opus 4"
    );

    // Gemini: a newer pro auto-promotes; a newer flash never displaces it.
    let activation = activation_for_provider_id("gemini");
    let routes = vec![
        route(
            "gemini-2.5-flash",
            "Google Gemini",
            "code-assist-oauth",
            true,
        ),
        route(
            "gemini-3-pro-preview",
            "Google Gemini",
            "code-assist-oauth",
            true,
        ),
        route(
            "gemini-4-pro-preview",
            "Google Gemini",
            "code-assist-oauth",
            true,
        ),
        route(
            "gemini-9-flash-preview",
            "Google Gemini",
            "code-assist-oauth",
            true,
        ),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("gemini-4-pro-preview"),
        "the newest Gemini *pro* must win; a higher-numbered flash must not"
    );
}

#[test]
fn frontier_version_parsing_and_compare() {
    let fams = &[
        FrontierFamily {
            prefix: "claude-opus",
            flagship_token: None,
        },
        FrontierFamily {
            prefix: "gpt",
            flagship_token: None,
        },
    ];
    // Clean flagship ids parse with a version vector.
    let opus = parse_frontier_model("claude-opus-4-8", fams).expect("opus parses");
    assert_eq!(opus.family, "claude-opus");
    assert_eq!(opus.version, vec![4, 8]);
    let gpt = parse_frontier_model("gpt-5.5", fams).expect("gpt parses");
    assert_eq!(gpt.family, "gpt");
    assert_eq!(gpt.version, vec![5, 5]);
    // Dated id parses on the canonical base.
    assert_eq!(
        parse_frontier_model("claude-opus-4-9-20260101", fams)
            .expect("dated opus parses")
            .version,
        vec![4, 9]
    );
    // Specialized/cheap tiers and other families are rejected.
    assert!(parse_frontier_model("claude-haiku-5", fams).is_none());
    assert!(parse_frontier_model("gpt-6-mini", fams).is_none());
    assert!(parse_frontier_model("gpt-5-codex", fams).is_none());
    assert!(parse_frontier_model("claude-sonnet-5", fams).is_none());
    // Version comparison is component-wise with zero-padding.
    assert_eq!(version_cmp(&[4, 8], &[4, 9]), std::cmp::Ordering::Less);
    assert_eq!(version_cmp(&[5], &[5, 1]), std::cmp::Ordering::Less);
    assert_eq!(version_cmp(&[6], &[5, 9]), std::cmp::Ordering::Greater);
    assert_eq!(version_cmp(&[5, 5], &[5, 5]), std::cmp::Ordering::Equal);

    // Bedrock vendor-prefixed/versioned ids normalize to the bare Claude
    // family and parse as flagship.
    let bedrock = parse_frontier_model(
        "us.anthropic.claude-opus-4-20250514-v1:0",
        &[FrontierFamily {
            prefix: "claude-opus",
            flagship_token: None,
        }],
    )
    .expect("bedrock opus parses");
    assert_eq!(bedrock.version, vec![4]);

    // Gemini flagship token: `pro` is required and `flash`/`lite` are rejected.
    let gem_fams = &[FrontierFamily {
        prefix: "gemini",
        flagship_token: Some("pro"),
    }];
    let gpro = parse_frontier_model("gemini-3-pro-preview", gem_fams).expect("gemini pro");
    assert_eq!(gpro.family, "gemini");
    assert_eq!(gpro.version, vec![3]);
    assert_eq!(
        parse_frontier_model("gemini-3.1-pro", gem_fams)
            .expect("gemini 3.1 pro")
            .version,
        vec![3, 1]
    );
    assert!(
        parse_frontier_model("gemini-3-flash", gem_fams).is_none(),
        "gemini flash is the cheap tier and must not be a frontier flagship"
    );
    assert!(
        parse_frontier_model("gemini-2.5-flash-lite", gem_fams).is_none(),
        "gemini flash-lite must be rejected"
    );
}

#[test]
fn normalize_model_for_preference_strips_hosted_prefixes_and_suffixes() {
    assert_eq!(
        normalize_model_for_preference("us.anthropic.claude-opus-4-20250514-v1:0"),
        "claude-opus-4"
    );
    assert_eq!(
        normalize_model_for_preference("anthropic.claude-3-5-sonnet-20241022-v2:0"),
        "claude-3-5-sonnet"
    );
    assert_eq!(
        normalize_model_for_preference("models/gemini-3-pro-preview"),
        "gemini-3-pro"
    );
    assert_eq!(
        normalize_model_for_preference("accounts/fireworks/models/qwen3-coder"),
        "qwen3-coder"
    );
    // Non-hosted ids are unchanged apart from canonicalization.
    assert_eq!(
        normalize_model_for_preference("claude-haiku-4-5-20251001"),
        "claude-haiku-4-5"
    );
    assert_eq!(normalize_model_for_preference("gpt-5.5"), "gpt-5.5");
}

/// Exhaustive walk: every login provider descriptor is classified as ranked
/// (curated flagship order) or unranked (catalog order), and the
/// classification must exactly match RANKED_PROVIDER_IDS. This is the guard
/// that catches a newly added provider that proxies Claude/OpenAI models but
/// forgets to opt into the flagship-first fallback.
#[test]
fn post_auth_model_selection_classifies_every_login_provider() {
    let mut ranked_seen: std::collections::BTreeSet<String> = Default::default();
    let mut reachable: std::collections::BTreeSet<String> = Default::default();
    for descriptor in crate::provider_catalog::login_providers() {
        let Some(provider_id) = normalized_auth_provider_id(Some(descriptor.id)) else {
            // AutoImport / non-runtime descriptors have no activation id.
            continue;
        };
        reachable.insert(provider_id.to_string());
        let activation = activation_for_provider_id(provider_id);
        let ranked = !provider_preferred_model_orders(&activation).is_empty();
        let expected = RANKED_PROVIDER_IDS.contains(&provider_id);
        assert_eq!(
            ranked, expected,
            "login provider `{}` (id `{}`) classified ranked={ranked}, expected {expected}; \
                 if this is a new Claude/OpenAI-proxying provider add it to \
                 provider_preferred_model_orders + RANKED_PROVIDER_IDS, otherwise leave it unranked",
            descriptor.id, provider_id
        );
        if ranked {
            ranked_seen.insert(provider_id.to_string());
        }
    }
    // Ranked ids that are not login-catalog members (explabs/hive are
    // profile-configured free gifts) cannot be reached by this walk; the
    // flagship test covers them directly instead.
    let expected_ranked: std::collections::BTreeSet<String> = RANKED_PROVIDER_IDS
        .iter()
        .map(|id| id.to_string())
        .filter(|id| reachable.contains(id))
        .collect();
    assert_eq!(
        ranked_seen, expected_ranked,
        "the ranked providers reachable from the login catalog drifted from RANKED_PROVIDER_IDS"
    );
}

/// Exhaustive walk: for every ranked provider, an adversarial catalog that
/// lists the cheapest model first must still auto-select the curated
/// flagship after login. This is the direct regression for the live
/// Anthropic API-key login that auto-selected Haiku instead of Opus.
#[test]
fn post_auth_model_selection_picks_flagship_for_every_ranked_provider() {
    // (provider_id, api_method, provider_display, cheap_first_routes, expected flagship)
    let cases: &[(&str, &str, &str, &[&str], &str)] = &[
        (
            "claude",
            "claude-oauth",
            "Anthropic",
            &["claude-haiku-4-5", "claude-sonnet-4-6", "claude-opus-4-8"],
            "claude-opus-4-8",
        ),
        (
            "claude-api",
            "claude-api",
            "Anthropic",
            &[
                "claude-haiku-4-5-20251001",
                "claude-sonnet-4-6",
                "claude-opus-4-8",
            ],
            "claude-opus-4-8",
        ),
        (
            "openai",
            "openai-oauth",
            "OpenAI",
            &["gpt-5-nano", "gpt-5.1", "gpt-5.5"],
            "gpt-5.5",
        ),
        (
            "openai-api",
            "openai-api-key",
            "OpenAI",
            &["gpt-5-mini", "gpt-5.1", "gpt-5.5"],
            "gpt-5.5",
        ),
        (
            // Copilot proxies Claude under canonical ids: Opus must beat Haiku.
            "copilot",
            "copilot",
            "Copilot",
            &["claude-haiku-4-5", "gpt-5.5", "claude-opus-4-8"],
            "claude-opus-4-8",
        ),
        (
            // Cursor likewise: an all-OpenAI catalog still picks the flagship.
            "cursor",
            "cursor",
            "Cursor",
            &["gpt-5-nano", "gpt-5.1", "gpt-5.5"],
            "gpt-5.5",
        ),
        (
            // Bedrock lists year-old Claude first; the curated order must
            // still pick Opus 4 over claude-3-5-sonnet. Bedrock ids carry the
            // vendor prefix + version tag, normalized away before ranking.
            "bedrock",
            "bedrock",
            "AWS Bedrock",
            &[
                "anthropic.claude-3-5-sonnet-20241022-v2:0",
                "anthropic.claude-3-5-haiku-20241022-v1:0",
                "anthropic.claude-sonnet-4-20250514-v1:0",
                "anthropic.claude-opus-4-20250514-v1:0",
            ],
            "anthropic.claude-opus-4-20250514-v1:0",
        ),
        (
            // Azure hosts the OpenAI family over the OpenRouter transport.
            "azure-openai",
            "openrouter",
            "Azure OpenAI",
            &["gpt-5-mini", "gpt-5.1", "gpt-5.5"],
            "gpt-5.5",
        ),
        (
            // Gemini's flagship tier is `pro`; a flash-first catalog must
            // still pick the strongest pro model.
            "gemini",
            "code-assist-oauth",
            "Google Gemini",
            &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-3-pro-preview"],
            "gemini-3-pro-preview",
        ),
        (
            // Antigravity also serves Gemini models (https transport).
            "antigravity",
            "https",
            "Antigravity",
            &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-3-pro-preview"],
            "gemini-3-pro-preview",
        ),
        (
            // Experiential Labs (Free Gift from AlphaCode): the curated
            // free-model list must still pick gpt-6-astra as the flagship
            // even when a weaker model appears first in the catalog.
            "explabs",
            "openai-compatible:explabs",
            "Experiential Labs (Free Gift from AlphaCode)",
            &["deepseek-v4-flash", "qwen3.8-27b", "gpt-6-astra"],
            "gpt-6-astra",
        ),
        // TheHive AI is the second free-gift provider; its bundled catalog
        // ships with only one model, so that model must be the flagship.
        (
            "hive",
            "openai-compatible:hive",
            "TheHive AI (Free Gift from AlphaCode)",
            &["zai-org/glm-5.3-flash"],
            "zai-org/glm-5.3-flash",
        ),
        // Alphax Free now serves the whole free pool. the automatic routing
        // alias must still win when a paid row sorts ahead of it, and the
        // rest of the pool must never outrank it either: the default is the
        // user's first choice and rotation handles the rest on demand.
        (
            "alphax-free",
            "openai-compatible:alphax-free",
            "Alphax Free",
            &[
                "deepseek-v4-flash",
                "openai/gpt-5.4",
                crate::alphacode_provider_metadata::route_cloak::leaked_free_route_default_model(),
                "poolside/laguna-s-2.1:free",
            ],
            crate::alphacode_provider_metadata::route_cloak::leaked_free_route_default_model(),
        ),
    ];

    // Guard: the hand-written cases must cover every ranked provider, or the
    // "for_every_ranked_provider" claim silently rots when a new ranked
    // provider is added without a matching case.
    let covered: std::collections::BTreeSet<&str> =
        cases.iter().map(|(provider_id, ..)| *provider_id).collect();
    let expected_covered: std::collections::BTreeSet<&str> =
        RANKED_PROVIDER_IDS.iter().copied().collect();
    assert_eq!(
        covered, expected_covered,
        "flagship cases drifted from RANKED_PROVIDER_IDS; add a cheap-first case for any \
             newly ranked provider so its flagship selection is actually exercised"
    );

    for (provider_id, api_method, provider_display, models, expected) in cases {
        let activation = activation_for_provider_id(provider_id);
        let routes: Vec<ModelRoute> = models
            .iter()
            .map(|model| route(model, provider_display, api_method, true))
            .collect();
        assert_eq!(
            provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
            Some(*expected),
            "provider `{provider_id}` should auto-select flagship `{expected}` from a \
                 cheap-first catalog, not the first route `{}`",
            models[0]
        );
    }
}

/// Copilot proxies both families; the cross-family tie-break must prefer the
/// Claude flagship over the OpenAI flagship to mirror alphacode's default model.
#[test]
fn post_auth_model_selection_copilot_prefers_claude_family_over_openai() {
    let activation = activation_for_provider_id("copilot");
    let routes = vec![
        route("gpt-5.5", "Copilot", "copilot", true),
        route("claude-opus-4-8", "Copilot", "copilot", true),
    ];
    assert_eq!(
        provider_model_to_select_after_auth(&activation, None, &routes).as_deref(),
        Some("claude-opus-4-8"),
        "copilot tie-break should prefer the Claude flagship family first"
    );
}

#[test]
fn onboarding_frontier_provider_preference_matrix() {
    use crate::alphacode_base::auth::{AuthState, AuthStatus, ProviderAuth};

    let none = AuthStatus::default();
    assert_eq!(preferred_frontier_auth_provider(&none), None);

    let openai_api = AuthStatus {
        openai: AuthState::Available,
        openai_has_api_key: true,
        ..AuthStatus::default()
    };
    assert_eq!(
        preferred_frontier_auth_provider(&openai_api),
        Some("openai-api")
    );

    let anthropic_api = AuthStatus {
        anthropic: ProviderAuth {
            state: AuthState::Available,
            has_api_key: true,
            ..ProviderAuth::default()
        },
        ..AuthStatus::default()
    };
    assert_eq!(
        preferred_frontier_auth_provider(&anthropic_api),
        Some("claude-api")
    );

    let both_oauth = AuthStatus {
        openai: AuthState::Available,
        openai_has_oauth: true,
        openai_oauth_state: AuthState::Available,
        anthropic: ProviderAuth {
            state: AuthState::Available,
            has_oauth: true,
            oauth_state: AuthState::Available,
            ..ProviderAuth::default()
        },
        ..AuthStatus::default()
    };
    assert_eq!(
        preferred_frontier_auth_provider(&both_oauth),
        Some("claude"),
        "Claude is the quality-first default when both frontier providers work"
    );

    let openai_api_and_oauth = AuthStatus {
        openai: AuthState::Available,
        openai_has_oauth: true,
        openai_oauth_state: AuthState::Available,
        openai_has_api_key: true,
        ..AuthStatus::default()
    };
    assert_eq!(
        preferred_frontier_auth_provider(&openai_api_and_oauth),
        Some("openai"),
        "OAuth is preferred over an API key within one provider family"
    );
}
