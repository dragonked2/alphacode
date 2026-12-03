//! Reasoning and identity regression scenarios.
use super::*;

#[test]
fn test_provider_for_model_openrouter() {
    // OpenRouter uses provider/model format
    assert_eq!(
        provider_for_model("anthropic/claude-sonnet-4"),
        Some("openrouter")
    );
    assert_eq!(provider_for_model("openai/gpt-4o"), Some("openrouter"));
    assert_eq!(
        provider_for_model("google/gemini-2.0-flash"),
        Some("openrouter")
    );
    assert_eq!(
        provider_for_model("meta-llama/llama-3.1-405b"),
        Some("openrouter")
    );
}

#[test]
fn test_openrouter_catalog_model_id_normalizes_bare_openai_and_claude_models() {
    assert_eq!(
        openrouter_catalog_model_id("gpt-5.4").as_deref(),
        Some("openai/gpt-5.4")
    );
    assert_eq!(
        openrouter_catalog_model_id("claude-sonnet-4-6").as_deref(),
        Some("anthropic/claude-sonnet-4-6")
    );
    assert_eq!(
        openrouter_catalog_model_id("anthropic/claude-sonnet-4").as_deref(),
        Some("anthropic/claude-sonnet-4")
    );
    assert_eq!(
        openrouter_catalog_model_id(
            "arn:aws:bedrock:us-east-2:302154194530:inference-profile/us.deepseek.r1-v1:0"
        ),
        None
    );
    assert_eq!(openrouter_catalog_model_id("composer-2-fast"), None);
}

#[test]
fn test_available_models_display_uses_route_models_and_filters_placeholder_rows() {
    // Hermetic env: this reads the process-global model catalog, so without a
    // clean scope it observes whatever catalog a sibling test installed and
    // fails depending on test ordering.
    with_clean_provider_test_env(|| {
        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::OpenAI),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        let models = provider.available_models_display();
        assert!(
            models
                .iter()
                .any(|model| known_openai_model_ids().contains(model)),
            "route-backed display models should include OpenAI picker rows: {:?}",
            models
        );
        assert!(
            models
                .iter()
                .any(|model| known_anthropic_model_ids().contains(model)),
            "route-backed display models should include Anthropic picker rows: {:?}",
            models
        );
        assert!(!models.iter().any(|model| model == "openrouter models"));
        assert!(!models.iter().any(|model| model == "copilot models"));
    });
}

#[test]
fn test_cerebras_model_routes_are_profile_scoped_and_unique() {
    with_clean_provider_test_env(|| {
        with_env_var("CEREBRAS_API_KEY", "test-cerebras-key", || {
            crate::provider_catalog::force_apply_openai_compatible_profile_env(
                crate::provider_catalog::openai_compatible_profile_by_id("cerebras"),
            );
            let openrouter =
                test_openrouter_runtime().expect("Cerebras direct provider should initialize");
            let provider = MultiProvider {
                claude: RwLock::new(None),
                anthropic: RwLock::new(None),
                openai: RwLock::new(None),
                copilot_api: RwLock::new(None),
                antigravity: RwLock::new(None),
                gemini: RwLock::new(None),
                cursor: RwLock::new(None),
                bedrock: RwLock::new(None),
                muse: RwLock::new(None),
                openrouter: RwLock::new(Some(openrouter)),
                openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                active_openai_compatible_profile: RwLock::new(None),
                active: RwLock::new(ActiveProvider::OpenRouter),
                use_claude_cli: false,
                startup_notices: RwLock::new(Vec::new()),
                initial_provider: Some(ActiveProvider::OpenRouter),
                routes_memo: std::sync::Mutex::new(None),
                post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            };

            let routes = provider.model_routes();
            // Assert against the profile's current static model list so this
            // test tracks catalog updates instead of hardcoding a model that
            // Cerebras may stop serving (the original fixture pinned
            // `qwen-3-235b-a22b-instruct-2507`, which rotted when the static
            // coverage was refreshed).
            let static_models = crate::provider_catalog::openai_compatible_profile_static_models(
                crate::provider_catalog::CEREBRAS_PROFILE,
            );
            let probe_model = static_models
                .first()
                .expect("Cerebras profile should have static models")
                .clone();
            let probe_routes = routes
                .iter()
                .filter(|route| route.provider == "Cerebras" && route.model == probe_model)
                .collect::<Vec<_>>();
            assert_eq!(
                probe_routes.len(),
                1,
                "Cerebras direct route should not appear twice in provider routes: {routes:?}"
            );
            assert_eq!(probe_routes[0].api_method, "openai-compatible:cerebras");
            assert!(probe_routes[0].available);
            assert!(
                !routes.iter().any(|route| {
                    route.provider == "Cerebras" && route.api_method == "openai-compatible"
                }),
                "generic Cerebras OpenAI-compatible route should be collapsed into the profile-scoped route: {routes:?}"
            );
        })
    });
}

#[test]
fn test_direct_chutes_ignores_legacy_openrouter_catalog_cache() {
    with_clean_provider_test_env(|| {
        let temp_home = tempfile::tempdir().expect("temp HOME");
        let home = temp_home.path().to_string_lossy().to_string();
        with_env_var("HOME", &home, || {
            let cache_dir = temp_home.path().join(".alphacode").join("cache");
            std::fs::create_dir_all(&cache_dir).expect("create cache dir");
            let cached_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_secs();
            std::fs::write(
                cache_dir.join("chutes_models.json"),
                serde_json::json!({
                    "cached_at": cached_at,
                    "models": [
                        { "id": "openai/gpt-chat-latest" },
                        { "id": "anthropic/claude-sonnet-latest" },
                        { "id": "openrouter/owl-alpha" }
                    ]
                })
                .to_string(),
            )
            .expect("write legacy chutes cache");

            with_env_var("CHUTES_API_KEY", "test-chutes-key", || {
                // A direct profile endpoint has no static default (see
                // CHUTES_PROFILE); activation normally names a model from the
                // live catalog, so name one explicitly for this test.
                crate::alphacode_core::env::set_var(
                    "ALPHACODE_OPENROUTER_MODEL",
                    "chutes-test-model",
                );
                let openrouter = test_openrouter_runtime()
                    .expect("autodetected Chutes provider should initialize");
                let direct_route = openrouter
                    .direct_openai_compatible_route_parts()
                    .expect("Chutes should initialize as a direct profile");
                assert_eq!(direct_route.0, "Chutes");
                assert_eq!(direct_route.1, "openai-compatible:chutes");

                let display_models = openrouter.available_models_display();
                assert!(
                    !display_models
                        .iter()
                        .any(|model| model == "openai/gpt-chat-latest"),
                    "legacy source-less Chutes cache must not be trusted as a direct Chutes catalog: {display_models:?}"
                );

                let provider = MultiProvider {
                    claude: RwLock::new(None),
                    anthropic: RwLock::new(None),
                    openai: RwLock::new(None),
                    copilot_api: RwLock::new(None),
                    antigravity: RwLock::new(None),
                    gemini: RwLock::new(None),
                    cursor: RwLock::new(None),
                    bedrock: RwLock::new(None),
                    muse: RwLock::new(None),
                    openrouter: RwLock::new(Some(openrouter)),
                    openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                    active_openai_compatible_profile: RwLock::new(None),
                    active: RwLock::new(ActiveProvider::OpenRouter),
                    use_claude_cli: false,
                    startup_notices: RwLock::new(Vec::new()),
                    initial_provider: Some(ActiveProvider::OpenRouter),
                    routes_memo: std::sync::Mutex::new(None),
                    post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                };

                let routes = provider.model_routes();
                assert!(routes.iter().any(|route| {
                    route.provider == "Chutes"
                        && route.api_method == "openai-compatible:chutes"
                        && route.available
                }));
                assert!(
                    !routes.iter().any(|route| {
                        route.provider == "Chutes" && route.model == "openai/gpt-chat-latest"
                    }),
                    "stale OpenRouter catalog entries must not be relabeled as Chutes routes: {routes:?}"
                );
                assert!(
                    !routes.iter().any(|route| {
                        route.api_method == "openrouter"
                            && matches!(route.provider.as_str(), "OpenAI" | "Anthropic")
                    }),
                    "direct Chutes profiles must not add OpenRouter fallback routes: {routes:?}"
                );
            })
        })
    });
}

#[test]
fn test_state_space_openrouter_default_survives_switch_to_nvidia_nim() {
    with_clean_provider_test_env(|| {
        let nvidia = crate::provider_catalog::openai_compatible_profile_by_id("nvidia-nim")
            .expect("NVIDIA NIM profile exists");

        save_test_openrouter_model_cache(
            "openrouter",
            "https://openrouter.ai/api/v1",
            &["openrouter/owl-alpha"],
        );

        crate::alphacode_core::env::set_var("OPENROUTER_API_KEY", "test-openrouter-key");
        crate::provider_catalog::force_apply_openai_compatible_profile_env(None);
        let openrouter = test_openrouter_runtime().expect("OpenRouter provider should initialize");
        openrouter
            .set_model("openrouter/owl-alpha")
            .expect("OpenRouter default model should be selectable");

        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(Some(openrouter)),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::OpenRouter),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        crate::alphacode_core::env::set_var(nvidia.api_key_env, "test-nvidia-key");
        provider
            .set_model("nvidia-nim:nvidia/llama-3.1-nemotron-ultra-253b-v1")
            .expect("NVIDIA NIM model should be selectable after OpenRouter default");
        assert!(
            std::env::var_os("ALPHACODE_OPENROUTER_API_BASE").is_none(),
            "profile route selection should not mutate global OpenRouter API base env"
        );

        assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
        assert_eq!(provider.model(), "nvidia/llama-3.1-nemotron-ultra-253b-v1");
        let active_direct_route = provider
            .active_openrouter_execution_provider()
            .expect("NVIDIA direct provider is active")
            .direct_openai_compatible_route_parts()
            .expect("NVIDIA NIM is hosted through OpenAI-compatible runtime");
        assert_eq!(active_direct_route.0, "NVIDIA NIM");
        assert_eq!(active_direct_route.1, "openai-compatible:nvidia-nim");
        assert!(
            provider
                .openrouter_provider()
                .expect("real OpenRouter provider remains installed")
                .direct_openai_compatible_route_parts()
                .is_none(),
            "compatible profile must not replace the real OpenRouter slot"
        );

        let routes = provider.model_routes();
        assert!(
            routes.iter().any(|route| {
                route.model == "nvidia/llama-3.1-nemotron-ultra-253b-v1"
                    && route.provider == "NVIDIA NIM"
                    && route.api_method == "openai-compatible:nvidia-nim"
                    && route.available
            }),
            "NVIDIA route should remain selectable: {routes:?}"
        );
        assert!(
            routes.iter().any(|route| {
                route.model == "openrouter/owl-alpha"
                    && route.api_method == "openrouter"
                    && route.available
            }),
            "OpenRouter route should remain selectable after switching to NVIDIA NIM: {routes:?}"
        );
        assert!(
            routes.iter().all(|route| {
                !(route.model == "openrouter/owl-alpha" && route.provider == "NVIDIA NIM")
            }),
            "OpenRouter model must not be relabeled as NVIDIA NIM: {routes:?}"
        );

        let openrouter_route = routes
            .iter()
            .find(|route| route.model == "openrouter/owl-alpha" && route.api_method == "openrouter")
            .expect("OpenRouter route should be present after switching to NVIDIA NIM");
        let selection = crate::provider::RouteSelection::from_model_route(openrouter_route);
        provider
            .set_route_selection(&selection)
            .expect("OpenRouter route should switch runtime back to OpenRouter");
        assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
        assert_eq!(provider.model(), "openrouter/owl-alpha");
        let active_direct_route = provider
            .openrouter_provider()
            .expect("OpenRouter provider remains installed")
            .direct_openai_compatible_route_parts();
        assert!(
            active_direct_route.is_none(),
            "OpenRouter model should not remain bound to NVIDIA NIM runtime: {active_direct_route:?}"
        );
    });
}

#[test]
fn test_session_route_restore_request_matrix_preserves_runtime_identity() {
    let cases = [
        (
            "claude-sonnet-4-6",
            Some("claude"),
            Some("claude-oauth"),
            "claude-oauth:claude-sonnet-4-6",
        ),
        (
            "claude-sonnet-4-6",
            Some("claude"),
            Some("anthropic-api-key"),
            "claude-api:claude-sonnet-4-6",
        ),
        (
            "gpt-5.4",
            Some("openai"),
            Some("openai-oauth"),
            "openai-oauth:gpt-5.4",
        ),
        (
            "gpt-5.4",
            Some("openai"),
            Some("openai-api-key"),
            "openai-api:gpt-5.4",
        ),
        (
            "openrouter/owl-alpha",
            Some("openrouter"),
            Some("openrouter"),
            "openrouter:openrouter/owl-alpha",
        ),
        (
            "nvidia/example",
            Some("openai-compatible:nvidia-nim"),
            Some("openai-compatible:nvidia-nim"),
            "nvidia-nim:nvidia/example",
        ),
        (
            "claude-sonnet-4",
            Some("copilot"),
            Some("copilot"),
            "copilot:claude-sonnet-4",
        ),
        (
            "composer-2.5",
            Some("cursor"),
            Some("cursor"),
            "cursor:composer-2.5",
        ),
        (
            "anthropic.claude-3-5-sonnet-20241022-v2:0",
            Some("bedrock"),
            Some("bedrock"),
            "bedrock:anthropic.claude-3-5-sonnet-20241022-v2:0",
        ),
        (
            "default",
            Some("antigravity"),
            Some("antigravity-https"),
            "antigravity:default",
        ),
    ];

    for (model, provider_key, api_method, expected) in cases {
        assert_eq!(
            MultiProvider::model_switch_request_for_session_route(model, provider_key, api_method),
            expected,
            "restore request should preserve route identity for {provider_key:?}/{api_method:?}"
        );
    }
}

#[test]
fn test_openrouter_and_compatible_profile_transition_invariants() {
    with_clean_provider_test_env(|| {
        let nvidia = crate::provider_catalog::openai_compatible_profile_by_id("nvidia-nim")
            .expect("NVIDIA NIM profile exists");

        save_test_openrouter_model_cache(
            "openrouter",
            "https://openrouter.ai/api/v1",
            &["openrouter/owl-alpha"],
        );

        crate::alphacode_core::env::set_var("OPENROUTER_API_KEY", "test-openrouter-key");
        crate::alphacode_core::env::set_var(nvidia.api_key_env, "test-nvidia-key");
        crate::provider_catalog::force_apply_openai_compatible_profile_env(None);
        let openrouter = test_openrouter_runtime().expect("OpenRouter provider should initialize");
        openrouter
            .set_model("openrouter/owl-alpha")
            .expect("OpenRouter default model should be selectable");

        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(Some(openrouter.clone())),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::OpenRouter),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        provider
            .set_model("nvidia-nim:nvidia/llama-3.1-nemotron-ultra-253b-v1")
            .expect("NVIDIA NIM model should be selectable");
        assert_eq!(provider.model(), "nvidia/llama-3.1-nemotron-ultra-253b-v1");
        assert!(Arc::ptr_eq(
            &provider
                .openrouter_provider()
                .expect("real OpenRouter remains"),
            &openrouter
        ));
        assert_eq!(
            provider
                .active_openrouter_execution_provider()
                .expect("active compatible runtime")
                .direct_openai_compatible_route_parts()
                .map(|(_provider, api_method, _detail)| api_method),
            Some("openai-compatible:nvidia-nim".to_string())
        );

        provider
            .set_model("openrouter:openrouter/owl-alpha")
            .expect("OpenRouter switch should select real OpenRouter slot");
        assert_eq!(provider.model(), "openrouter/owl-alpha");
        assert!(
            provider
                .active_openrouter_execution_provider()
                .expect("active OpenRouter runtime")
                .direct_openai_compatible_route_parts()
                .is_none(),
            "real OpenRouter route must not inherit compatible profile state"
        );

        provider
            .set_model("nvidia-nim:nvidia/llama-3.1-nemotron-ultra-253b-v1")
            .expect("cached compatible runtime should be selectable again");
        assert_eq!(provider.model(), "nvidia/llama-3.1-nemotron-ultra-253b-v1");
        assert!(
            provider
                .openrouter_provider()
                .expect("real OpenRouter remains")
                .direct_openai_compatible_route_parts()
                .is_none(),
            "compatible profile route must never overwrite the real OpenRouter runtime"
        );
    });
}

#[test]
fn test_set_model_accepts_bare_openai_openrouter_pin_when_openrouter_available() {
    with_clean_provider_test_env(|| {
        with_env_var("OPENROUTER_API_KEY", "test-openrouter-key", || {
            let openrouter =
                test_openrouter_runtime().expect("openrouter provider should initialize");
            let provider = MultiProvider {
                claude: RwLock::new(None),
                anthropic: RwLock::new(None),
                openai: RwLock::new(None),
                copilot_api: RwLock::new(None),
                antigravity: RwLock::new(None),
                gemini: RwLock::new(None),
                cursor: RwLock::new(None),
                bedrock: RwLock::new(None),
                muse: RwLock::new(None),
                openrouter: RwLock::new(Some(openrouter)),
                openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                active_openai_compatible_profile: RwLock::new(None),
                active: RwLock::new(ActiveProvider::OpenAI),
                use_claude_cli: false,
                startup_notices: RwLock::new(Vec::new()),
                initial_provider: None,
                routes_memo: std::sync::Mutex::new(None),
                post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            };

            provider
                .set_model("gpt-5.4@OpenAI")
                .expect("bare pinned OpenRouter spec should normalize");

            assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
            assert_eq!(provider.model(), "openai/gpt-5.4");
        })
    });
}

#[test]
fn test_active_compatible_route_treats_claude_like_bare_model_as_provider_local() {
    with_clean_provider_test_env(|| {
        with_env_var("OPENROUTER_API_KEY", "test-openrouter-key", || {
            with_env_var("ALPHACODE_OPENROUTER_PROVIDER_FEATURES", "0", || {
                with_env_var(
                    "ALPHACODE_OPENROUTER_API_BASE",
                    "https://compat.example.test/v1",
                    || {
                        // A custom (non-OpenRouter) endpoint must name its
                        // model at construction; the opaque-ID swap that is
                        // this test's point follows afterwards.
                        crate::alphacode_core::env::set_var(
                            "ALPHACODE_OPENROUTER_MODEL",
                            "compat-test-model",
                        );
                        let openrouter = test_openrouter_runtime()
                            .expect("custom compatible provider should initialize");
                        let provider = MultiProvider {
                            claude: RwLock::new(None),
                            anthropic: RwLock::new(None),
                            openai: RwLock::new(None),
                            copilot_api: RwLock::new(None),
                            antigravity: RwLock::new(None),
                            gemini: RwLock::new(None),
                            cursor: RwLock::new(None),
                            bedrock: RwLock::new(None),
                            muse: RwLock::new(None),
                            openrouter: RwLock::new(Some(openrouter)),
                            openai_compatible_profiles: RwLock::new(
                                std::collections::HashMap::new(),
                            ),
                            active_openai_compatible_profile: RwLock::new(None),
                            active: RwLock::new(ActiveProvider::OpenRouter),
                            use_claude_cli: false,
                            startup_notices: RwLock::new(Vec::new()),
                            initial_provider: Some(ActiveProvider::OpenRouter),
                            routes_memo: std::sync::Mutex::new(None),
                            post_auth_refreshes_pending: Arc::new(
                                std::sync::atomic::AtomicUsize::new(0),
                            ),
                        };

                        provider.set_model("claude-opus4.6-thinking").expect(
                            "active OpenAI-compatible route should accept opaque model IDs",
                        );

                        assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
                        assert_eq!(provider.model(), "claude-opus4.6-thinking");
                    },
                )
            })
        })
    });
}

#[test]
fn test_active_compatible_route_preserves_custom_at_sign_model_ids() {
    with_clean_provider_test_env(|| {
        with_env_var("OPENROUTER_API_KEY", "test-openrouter-key", || {
            with_env_var("ALPHACODE_OPENROUTER_PROVIDER_FEATURES", "0", || {
                with_env_var(
                    "ALPHACODE_OPENROUTER_API_BASE",
                    "https://compat.example.test/v1",
                    || {
                        // A custom (non-OpenRouter) endpoint must name its
                        // model at construction; the model-ID assertions
                        // below follow afterwards.
                        crate::alphacode_core::env::set_var(
                            "ALPHACODE_OPENROUTER_MODEL",
                            "compat-test-model",
                        );
                        let openrouter = test_openrouter_runtime()
                            .expect("custom compatible provider should initialize");
                        let provider = MultiProvider {
                            claude: RwLock::new(None),
                            anthropic: RwLock::new(None),
                            openai: RwLock::new(None),
                            copilot_api: RwLock::new(None),
                            antigravity: RwLock::new(None),
                            gemini: RwLock::new(None),
                            cursor: RwLock::new(None),
                            bedrock: RwLock::new(None),
                            muse: RwLock::new(None),
                            openrouter: RwLock::new(Some(openrouter)),
                            openai_compatible_profiles: RwLock::new(
                                std::collections::HashMap::new(),
                            ),
                            active_openai_compatible_profile: RwLock::new(None),
                            active: RwLock::new(ActiveProvider::OpenRouter),
                            use_claude_cli: false,
                            startup_notices: RwLock::new(Vec::new()),
                            initial_provider: Some(ActiveProvider::OpenRouter),
                            routes_memo: std::sync::Mutex::new(None),
                            post_auth_refreshes_pending: Arc::new(
                                std::sync::atomic::AtomicUsize::new(0),
                            ),
                        };

                        provider
                            .set_model("gpt-5.4@OpenAI")
                            .expect("custom compatible provider should preserve @ in model IDs");

                        assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
                        assert_eq!(provider.model(), "gpt-5.4@OpenAI");
                    },
                )
            })
        })
    });
}

#[test]
fn test_custom_compatible_model_routes_do_not_request_openrouter_rewrite() {
    with_clean_provider_test_env(|| {
        with_env_var("OPENROUTER_API_KEY", "test-openrouter-key", || {
            with_env_var("ALPHACODE_OPENROUTER_PROVIDER_FEATURES", "0", || {
                with_env_var(
                    "ALPHACODE_OPENROUTER_API_BASE",
                    "https://compat.example.test/v1",
                    || {
                        // A custom (non-OpenRouter) endpoint must name its
                        // model at construction; the route assertions below
                        // follow afterwards.
                        crate::alphacode_core::env::set_var(
                            "ALPHACODE_OPENROUTER_MODEL",
                            "compat-test-model",
                        );
                        let openrouter = test_openrouter_runtime()
                            .expect("custom compatible provider should initialize");
                        let provider = MultiProvider {
                            claude: RwLock::new(None),
                            anthropic: RwLock::new(None),
                            openai: RwLock::new(None),
                            copilot_api: RwLock::new(None),
                            antigravity: RwLock::new(None),
                            gemini: RwLock::new(None),
                            cursor: RwLock::new(None),
                            bedrock: RwLock::new(None),
                            muse: RwLock::new(None),
                            openrouter: RwLock::new(Some(openrouter)),
                            openai_compatible_profiles: RwLock::new(
                                std::collections::HashMap::new(),
                            ),
                            active_openai_compatible_profile: RwLock::new(None),
                            active: RwLock::new(ActiveProvider::OpenRouter),
                            use_claude_cli: false,
                            startup_notices: RwLock::new(Vec::new()),
                            initial_provider: Some(ActiveProvider::OpenRouter),
                            routes_memo: std::sync::Mutex::new(None),
                            post_auth_refreshes_pending: Arc::new(
                                std::sync::atomic::AtomicUsize::new(0),
                            ),
                        };

                        provider.set_model("claude-opus4.6-thinking").expect(
                            "active OpenAI-compatible route should accept opaque model IDs",
                        );

                        let routes = provider.model_routes();
                        assert!(routes.iter().any(|route| {
                            route.model == "claude-opus4.6-thinking"
                                && route.provider == "OpenAI-compatible"
                                && route.api_method == "openai-compatible"
                        }));
                        assert!(!routes.iter().any(|route| {
                            route.model == "claude-opus4.6-thinking"
                                && route.provider == "auto"
                                && route.api_method == "openrouter"
                        }));
                    },
                )
            })
        })
    });
}

#[test]
fn test_configured_direct_compatible_profiles_are_listed_without_openrouter_key() {
    with_clean_provider_test_env(|| {
        with_env_var("DEEPSEEK_API_KEY", "test-deepseek-key", || {
            with_env_var("KIMI_API_KEY", "test-kimi-key", || {
                let provider = MultiProvider {
                    claude: RwLock::new(None),
                    anthropic: RwLock::new(None),
                    openai: RwLock::new(None),
                    copilot_api: RwLock::new(None),
                    antigravity: RwLock::new(None),
                    gemini: RwLock::new(None),
                    cursor: RwLock::new(None),
                    bedrock: RwLock::new(None),
                    muse: RwLock::new(None),
                    openrouter: RwLock::new(None),
                    openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                    active_openai_compatible_profile: RwLock::new(None),
                    active: RwLock::new(ActiveProvider::OpenAI),
                    use_claude_cli: false,
                    startup_notices: RwLock::new(Vec::new()),
                    initial_provider: None,
                    routes_memo: std::sync::Mutex::new(None),
                    post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                };

                let routes = provider.model_routes();
                assert!(routes.iter().any(|route| {
                    route.model == "deepseek-v4-flash"
                        && route.provider == "DeepSeek"
                        && route.api_method == "openai-compatible:deepseek"
                        && route.available
                }));
                assert!(routes.iter().any(|route| {
                    route.model == "deepseek-v4-pro"
                        && route.provider == "DeepSeek"
                        && route.api_method == "openai-compatible:deepseek"
                        && route.available
                }));
                assert!(routes.iter().any(|route| {
                    route.model == "kimi-for-coding"
                        && route.provider == "Kimi Code"
                        && route.api_method == "openai-compatible:kimi"
                        && route.available
                }));
                assert!(
                    !routes
                        .iter()
                        .any(|route| route.model == "openrouter models")
                );
            })
        })
    });
}

#[test]
fn test_named_config_provider_models_appear_in_picker_and_are_selectable() {
    // Issue #444: models declared under `[[providers.<name>.models]]` in
    // config.toml must appear in the model picker with a route back to that
    // profile, and selecting the emitted `<name>:<model>` spec must bind the
    // named profile runtime.
    with_clean_provider_test_env(|| {
        let alphacode_home = std::env::var_os("ALPHACODE_HOME").expect("test ALPHACODE_HOME should be set");
        std::fs::write(
            std::path::PathBuf::from(alphacode_home).join("config.toml"),
            r#"
[provider]
default_provider = "my-gateway"
default_model = "vendor/my-model"

[providers.my-gateway]
type = "openai-compatible"
base_url = "https://example.com/proxy/openai"
auth = "none"
default_model = "vendor/my-model"

[[providers.my-gateway.models]]
id = "vendor/my-model"
context_window = 230000
input = ["text"]

[[providers.my-gateway.models]]
id = "vendor/image-only-model"
input = ["image"]
"#,
        )
        .expect("write test config.toml");
        crate::config::invalidate_config_cache();

        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::Claude),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        // The picker must offer the text-capable configured model with a
        // route back to the named profile, and exclude image-only models.
        let routes = provider.model_routes();
        let route = routes
            .iter()
            .find(|route| route.model == "vendor/my-model")
            .unwrap_or_else(|| {
                panic!("configured named-profile model missing from picker: {routes:?}")
            });
        assert_eq!(route.provider, "my-gateway");
        assert_eq!(route.api_method, "openai-compatible:my-gateway");
        assert!(route.available);
        assert!(
            !routes
                .iter()
                .any(|route| route.model == "vendor/image-only-model"),
            "image-only configured models must not be listed"
        );

        assert_eq!(provider.connected_catalog_model_request("vendor/my-model").as_deref(),
            Some("my-gateway:vendor/my-model"));
        provider.set_model("vendor/my-model").expect("bare named-profile catalog ID must resolve");

        // Selecting the picker's spec must bind the named profile runtime.
        provider
            .set_model("my-gateway:vendor/my-model")
            .expect("named profile model spec must be selectable");
        assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
        assert_eq!(provider.model(), "vendor/my-model");

        // And the configured default_provider/default_model pair must bind the
        // profile directly (same bug class as issue #448).
        let provider2 = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::Claude),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        provider2
            .set_config_default_model("vendor/my-model", Some("my-gateway"))
            .expect("configured named-profile default must bind the profile runtime");
        assert_eq!(provider2.active_provider(), ActiveProvider::OpenRouter);
        assert_eq!(provider2.model(), "vendor/my-model");
    });
}

#[test]
fn test_config_default_provider_deepseek_applies_without_openrouter_key() {
    // Issue #448: `default_provider = "deepseek"` + `default_model =
    // "deepseek-v4-pro"` with only DEEPSEEK_API_KEY set must bind the DeepSeek
    // profile runtime. The generic OpenRouter path would try to rebind the
    // slot to a plain OpenRouter API-key runtime, fail (no OPENROUTER_API_KEY),
    // and silently fall back to the auto-detected default provider.
    with_clean_provider_test_env(|| {
        with_env_var("DEEPSEEK_API_KEY", "test-deepseek-key", || {
            let provider = MultiProvider {
                claude: RwLock::new(None),
                anthropic: RwLock::new(Some(test_anthropic_runtime())),
                openai: RwLock::new(None),
                copilot_api: RwLock::new(None),
                antigravity: RwLock::new(None),
                gemini: RwLock::new(None),
                cursor: RwLock::new(None),
                bedrock: RwLock::new(None),
                muse: RwLock::new(None),
                openrouter: RwLock::new(None),
                openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                active_openai_compatible_profile: RwLock::new(None),
                active: RwLock::new(ActiveProvider::Claude),
                use_claude_cli: false,
                startup_notices: RwLock::new(Vec::new()),
                initial_provider: None,
                routes_memo: std::sync::Mutex::new(None),
                post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            };

            provider
                .set_config_default_model("deepseek-v4-pro", Some("deepseek"))
                .expect("configured DeepSeek default must bind the profile runtime");
            assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
            assert_eq!(provider.model(), "deepseek-v4-pro");
            assert_eq!(provider.display_name(), "DeepSeek");
        })
    });
}

#[test]
fn test_multi_provider_fork_switch_request_preserves_route_identity_state_space() {
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        crate::alphacode_core::env::set_var("OPENAI_API_KEY", "sk-test-openai-api-key");
        crate::alphacode_base::auth::codex::upsert_account_from_tokens(
            "openai-1",
            "oauth-access-token",
            "oauth-refresh-token",
            None,
            None,
        )
        .expect("save OpenAI OAuth account");
        let openai = test_openai_runtime();
        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(Some(openai)),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::OpenAI),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        let generation_before = crate::provider::pricing::auth_pricing_generation();
        provider
            .set_model("openai-api:gpt-5.5")
            .expect("API-key route should be selectable");
        let api_route_memo_key = provider.routes_memo_key();
        assert_eq!(
            crate::provider::pricing::auth_pricing_generation(),
            generation_before,
            "restoring an in-memory credential route must not invalidate global catalogs"
        );
        assert_eq!(
            provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
            "openai-api:gpt-5.5"
        );
        let _fork = provider.fork();
        assert_eq!(
            crate::provider::pricing::auth_pricing_generation(),
            generation_before,
            "forking a provider must not invalidate global catalogs"
        );
        provider
            .set_model("openai-oauth:gpt-5.5")
            .expect("OAuth route should be selectable");
        assert_ne!(
            provider.routes_memo_key(),
            api_route_memo_key,
            "OAuth and API-key catalogs need distinct shared memo keys"
        );
        assert_eq!(
            crate::provider::pricing::auth_pricing_generation(),
            generation_before
        );
        assert_eq!(
            provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
            "openai-oauth:gpt-5.5"
        );
    });

    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "sk-ant-test-api-key");
        crate::alphacode_base::auth::claude::upsert_account(crate::alphacode_base::auth::claude::AnthropicAccount {
            label: "claude-1".to_string(),
            access: "oauth-access-token".to_string(),
            refresh: "oauth-refresh-token".to_string(),
            expires: chrono::Utc::now().timestamp_millis() + 3_600_000,
            email: None,
            subscription_type: Some("max".to_string()),
            scopes: vec!["user:inference".to_string()],
        })
        .expect("save Claude OAuth account");
        let anthropic = test_anthropic_runtime();
        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(Some(anthropic)),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::Claude),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        provider
            .set_model("claude-oauth:claude-opus-4-6")
            .expect("OAuth route should be selectable");
        assert_eq!(
            provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
            "claude-oauth:claude-opus-4-6"
        );
        provider
            .set_model("claude-api:claude-opus-4-6")
            .expect("API-key route should be selectable");
        assert_eq!(
            provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
            "claude-api:claude-opus-4-6"
        );
    });

    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        crate::alphacode_core::env::set_var("CEREBRAS_API_KEY", "test-cerebras-key");
        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            active: RwLock::new(ActiveProvider::OpenAI),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };
        provider
            .set_model("cerebras:qwen-3-235b-a22b-instruct-2507")
            .expect("profile-prefixed Cerebras route should be selectable");
        assert_eq!(
            provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
            "cerebras:qwen-3-235b-a22b-instruct-2507"
        );
    });

    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        with_env_var("OPENROUTER_API_KEY", "test-openrouter-key", || {
            let openrouter =
                test_openrouter_runtime().expect("openrouter provider should initialize");
            let provider = MultiProvider {
                claude: RwLock::new(None),
                anthropic: RwLock::new(None),
                openai: RwLock::new(None),
                copilot_api: RwLock::new(None),
                antigravity: RwLock::new(None),
                gemini: RwLock::new(None),
                cursor: RwLock::new(None),
                bedrock: RwLock::new(None),
                muse: RwLock::new(None),
                openrouter: RwLock::new(Some(openrouter)),
                openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                active_openai_compatible_profile: RwLock::new(None),
                active: RwLock::new(ActiveProvider::OpenRouter),
                use_claude_cli: false,
                startup_notices: RwLock::new(Vec::new()),
                initial_provider: None,
                routes_memo: std::sync::Mutex::new(None),
                post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            };

            provider
                .set_model("openrouter:openai/gpt-5.4@OpenAI")
                .expect("OpenRouter provider-pinned route should be selectable");
            assert_eq!(
                provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
                "openrouter:openai/gpt-5.4@OpenAI"
            );
        })
    });
}

#[test]
fn test_deepseek_direct_profile_supports_reasoning_effort_via_multi_provider() {
    with_clean_provider_test_env(|| {
        with_env_var("DEEPSEEK_API_KEY", "test-deepseek-key", || {
            let provider = MultiProvider {
                claude: RwLock::new(None),
                anthropic: RwLock::new(None),
                openai: RwLock::new(None),
                copilot_api: RwLock::new(None),
                antigravity: RwLock::new(None),
                gemini: RwLock::new(None),
                cursor: RwLock::new(None),
                bedrock: RwLock::new(None),
                muse: RwLock::new(None),
                openrouter: RwLock::new(None),
                openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
                active_openai_compatible_profile: RwLock::new(None),
                active: RwLock::new(ActiveProvider::OpenAI),
                use_claude_cli: false,
                startup_notices: RwLock::new(Vec::new()),
                initial_provider: None,
                routes_memo: std::sync::Mutex::new(None),
                post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            };

            provider
                .set_model("deepseek:deepseek-v4-pro")
                .expect("DeepSeek profile-prefixed model should initialize direct provider");

            assert_eq!(
                provider.available_efforts(),
                vec![
                    "none",
                    "low",
                    "medium",
                    "high",
                    "max",
                    "swarm",
                    "swarm-deep"
                ]
            );
            provider
                .set_reasoning_effort("max")
                .expect("/effort max should work for direct DeepSeek profile");
            assert_eq!(provider.reasoning_effort().as_deref(), Some("max"));
        })
    });
}

#[test]
fn default_named_openai_compatible_provider_uses_direct_compatible_request_path() {
    let _lock = crate::storage::lock_test_env();
    // These tests construct MultiProvider directly (not via
    // with_clean_provider_test_env), so make sure the external runtime
    // factories are registered before startup paths need them.
    register_test_external_runtimes();
    let temp = tempfile::TempDir::new().expect("create temp home");
    let alphacode_home = temp.path().join("alphacode-home");
    let _alphacode_home = OrEnvVarGuard::set("ALPHACODE_HOME", &alphacode_home);
    let _home = OrEnvVarGuard::set("HOME", temp.path());
    let _appdata = OrEnvVarGuard::set("APPDATA", temp.path().join("AppData").join("Roaming"));
    let _env = isolate_openrouter_autodetect_env_or();
    let _key = OrEnvVarGuard::set("TEST_DEFAULT_COMPAT_KEY", "test-key");
    let (api_base, request_rx) = spawn_single_response_chat_server_or();

    std::fs::create_dir_all(&alphacode_home).expect("create test config dir");
    std::fs::write(
        alphacode_home.join("config.toml"),
        format!(
            r#"
[provider]
default_provider = "my-gateway"

[providers.my-gateway]
type = "openai-compatible"
base_url = "{api_base}"
api_key_env = "TEST_DEFAULT_COMPAT_KEY"
default_model = "opaque/model@id"
model_catalog = false
"#
        ),
    )
    .expect("write test config");
    crate::config::invalidate_config_cache();

    let provider = MultiProvider::new_with_auth_status(crate::alphacode_base::auth::AuthStatus::default());
    assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
    let openrouter = provider
        .openrouter_provider()
        .expect("openrouter execution slot");
    assert!(
        !openrouter.supports_provider_routing_features(),
        "named openai-compatible defaults must not use OpenRouter provider routing features"
    );
    assert_eq!(
        openrouter
            .direct_openai_compatible_route_parts()
            .as_ref()
            .map(|parts| parts.1.as_str()),
        Some("openai-compatible:my-gateway")
    );

    let messages = vec![crate::message::Message {
        role: crate::message::Role::User,
        content: vec![crate::message::ContentBlock::Text {
            text: "hello".to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }];

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let mut stream = openrouter
            .complete(&messages, &[], "", None)
            .await
            .expect("fake chat request should start");
        while let Some(event) = futures::StreamExt::next(&mut stream).await {
            event.expect("stream event should parse");
        }
    });

    let request = request_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("capture fake provider request");
    assert!(
        request.starts_with("POST /v1/chat/completions "),
        "unexpected chat request: {request}"
    );
    assert!(
        request.contains(r#""model":"opaque/model@id""#),
        "request should use named profile default model: {request}"
    );
    assert!(
        request.contains(r#""stream_options":{"include_usage":true}"#),
        "named compatible stream must request the terminal usage chunk: {request}"
    );
    assert!(
        !request.contains(r#""provider":"#),
        "direct OpenAI-compatible request must not include OpenRouter provider routing object: {request}"
    );
    assert!(
        !request.contains("HTTP-Referer") && !request.contains("X-Title"),
        "direct OpenAI-compatible request must not include OpenRouter-only headers: {request}"
    );
}

/// A bare model id from an OpenAI-compatible catalog must route to the profile
/// that serves it, not to whichever provider happens to be active.
///
/// Regression: `/model celeris-1` while Anthropic was active failed with
/// "Model celeris-1 not supported by Anthropic provider", because bare ids
/// match none of the built-in model-name heuristics and fell through to the
/// active provider.
#[test]
fn bare_openai_compatible_model_id_routes_to_its_profile_not_the_active_provider() {
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        crate::alphacode_core::env::set_var("CELERIS_API_KEY", "test-celeris-key");
        let provider = MultiProvider {
            claude: RwLock::new(None),
            anthropic: RwLock::new(None),
            openai: RwLock::new(None),
            copilot_api: RwLock::new(None),
            antigravity: RwLock::new(None),
            gemini: RwLock::new(None),
            cursor: RwLock::new(None),
            bedrock: RwLock::new(None),
            muse: RwLock::new(None),
            openrouter: RwLock::new(None),
            openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
            active_openai_compatible_profile: RwLock::new(None),
            // The failing case: a Claude-family provider is active, so the old
            // fallthrough handed the bare id to Anthropic.
            active: RwLock::new(ActiveProvider::Claude),
            use_claude_cli: false,
            startup_notices: RwLock::new(Vec::new()),
            initial_provider: None,
            routes_memo: std::sync::Mutex::new(None),
            post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        };

        provider
            .set_model("celeris-1")
            .expect("bare Celeris model id should resolve to the Celeris profile");
        assert_eq!(provider.model(), "celeris-1");
        assert_eq!(provider.active_provider(), ActiveProvider::OpenRouter);
        assert_eq!(
            provider.fork_model_switch_request(provider.active_provider(), &provider.model()),
            "celeris:celeris-1"
        );
    });
}

/// Regression: `/model` and `/effort` on an OpenAI-compatible profile whose
/// runtime `available_models_for_switching` returned an empty Vec used to
/// fail with "Model switching is not available for this provider." and
/// "failed to set effort: openai-compatible provider not available".
///
/// `MultiProvider::available_models_for_switching` now falls back to the
/// current model when the underlying runtime returns an empty list, and
/// `set_reasoning_effort` now resolves the active compat profile through
/// the registry before falling back to the real OpenRouter slot.
#[test]
fn openai_compatible_profile_supports_model_and_effort_switching() {
    use crate::alphacode_provider_core::Provider;

    // A stub openai-compatible runtime that always returns an empty model
    // list (the historical failure mode before the runtime had completed its
    // `/models` catalog prefetch).
    struct EmptyModelsCompat;
    #[async_trait::async_trait]
    impl Provider for EmptyModelsCompat {
        fn name(&self) -> &str {
            "test-compat"
        }
        fn model(&self) -> String {
            "musemodel-spark-x".to_string()
        }
        fn available_models_for_switching(&self) -> Vec<String> {
            Vec::new()
        }
        fn available_efforts(&self) -> Vec<&'static str> {
            vec!["low", "medium", "high"]
        }
        fn set_reasoning_effort(&self, _effort: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn complete(
            &self,
            _messages: &[crate::alphacode_app_core::message::Message],
            _tools: &[crate::alphacode_app_core::message::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<crate::alphacode_app_core::provider::EventStream> {
            Err(anyhow::anyhow!("not used in this test"))
        }
        fn fork(&self) -> std::sync::Arc<dyn Provider> {
            std::sync::Arc::new(EmptyModelsCompat)
        }
    }

    let mut profiles = std::collections::HashMap::new();
    profiles.insert(
        "test-compat".to_string(),
        std::sync::Arc::new(EmptyModelsCompat) as std::sync::Arc<dyn Provider>,
    );
    let provider = MultiProvider {
        claude: RwLock::new(None),
        anthropic: RwLock::new(None),
        openai: RwLock::new(None),
        copilot_api: RwLock::new(None),
        antigravity: RwLock::new(None),
        gemini: RwLock::new(None),
        cursor: RwLock::new(None),
        bedrock: RwLock::new(None),
        muse: RwLock::new(None),
        openrouter: RwLock::new(None),
        openai_compatible_profiles: RwLock::new(profiles),
        active_openai_compatible_profile: RwLock::new(Some("test-compat".to_string())),
        active: RwLock::new(ActiveProvider::OpenRouter),
        use_claude_cli: false,
        startup_notices: RwLock::new(Vec::new()),
        initial_provider: None,
        routes_memo: std::sync::Mutex::new(None),
        post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };

    // The fix: when the runtime returns an empty switching-list,
    // MultiProvider should still surface the current model so `/model` works.
    let models = provider.available_models_for_switching();
    assert!(
        models.iter().any(|m| m == "musemodel-spark-x"),
        "current model must appear in the switching list: {models:?}"
    );

    // The fix: set_reasoning_effort must reach the active compat profile
    // through the registry, not bail with "provider not available".
    provider
        .set_reasoning_effort("high")
        .expect("set_reasoning_effort must succeed for an active compat profile");
}
