use super::*;
use crate::provider::models::{ensure_model_allowed_for_subscription, filtered_display_models};

/// Restores the process-global state that [`with_clean_provider_test_env`]
/// captures before running a test body.
///
/// The cleanup runs from `Drop` so a panicking test body cannot leak its
/// `ALPHACODE_HOME`, profile env overrides, or runtime resets into sibling
/// tests sharing the process (a failed test used to cascade into unrelated
/// "provider should initialize" failures).
struct CleanProviderTestEnv {
    prev_home: Option<std::ffi::OsString>,
    prev_subscription: Option<std::ffi::OsString>,
    saved_profile_env: Vec<(String, Option<std::ffi::OsString>)>,
}

impl Drop for CleanProviderTestEnv {
    fn drop(&mut self) {
        crate::provider::models::reset_model_catalog_services_for_tests();
        // The runtime unavailability maps live in the same process-global
        // provider state as the catalog services, and they are keyed by
        // account scope rather than by ALPHACODE_HOME. A sibling test that
        // flips the active account and drives a failover (or a stream error)
        // records a marker under *that* account's scope, then restores the
        // override: the scope-filtered production clears never reach that
        // entry, so it survives for the rest of the process. The measured
        // symptom is a route that should be `openai-oauth, available` rendering
        // `false` in the full-suite order while the isolated run passes. Clear
        // every scope on the way out, so this test cannot be the leaker either.
        crate::provider::models::clear_all_runtime_unavailability_markers_for_tests();
        crate::alphacode_base::auth::claude::set_active_account_override(None);
        crate::alphacode_base::auth::codex::set_active_account_override(None);
        if let Some(prev_home) = self.prev_home.take() {
            crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
        } else {
            crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
        }
        if let Some(prev_subscription) = self.prev_subscription.take() {
            crate::alphacode_core::env::set_var(
                crate::subscription_catalog::ALPHACODE_SUBSCRIPTION_ACTIVE_ENV,
                prev_subscription,
            );
        } else {
            crate::alphacode_core::env::remove_var(
                crate::subscription_catalog::ALPHACODE_SUBSCRIPTION_ACTIVE_ENV,
            );
        }
        for (key, value) in self.saved_profile_env.drain(..) {
            if let Some(value) = value {
                crate::alphacode_core::env::set_var(&key, value);
            } else {
                crate::alphacode_core::env::remove_var(&key);
            }
        }
        crate::subscription_catalog::clear_runtime_env();
    }
}

fn with_clean_provider_test_env<T>(f: impl FnOnce() -> T) -> T {
    let _guard = crate::storage::lock_test_env();
    // Concrete provider runtimes live downstream (alphacode-provider-*-runtime),
    // so base tests register shared stubs through the same composition-root
    // registry the binary uses. Registration is idempotent (last write wins),
    // and per-test overrides can re-register a different stub.
    register_test_external_runtimes();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    let prev_subscription =
        std::env::var_os(crate::subscription_catalog::ALPHACODE_SUBSCRIPTION_ACTIVE_ENV);
    let mut profile_env_keys = vec![
        "OPENROUTER_API_KEY",
        "DEEPSEEK_API_KEY",
        "KIMI_API_KEY",
        "ALPHACODE_OPENROUTER_API_BASE",
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
        "ALPHACODE_OPENROUTER_PROVIDER_FEATURES",
        "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
        "ALPHACODE_OPENROUTER_ALLOW_NO_AUTH",
        "ALPHACODE_OPENROUTER_MODEL_CATALOG",
        "ALPHACODE_OPENROUTER_MODEL",
        "ALPHACODE_OPENROUTER_STATIC_MODELS",
        // Auth shape: a leaked provider/header mode would send
        // `OpenRouterProvider::new()` down a different branch (and the Azure
        // Entra branch hard-fails when its settings are absent), so clear it
        // like the rest of the OpenRouter override surface.
        "ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
        "ALPHACODE_OPENROUTER_AUTH_HEADER",
        "ALPHACODE_OPENROUTER_AUTH_HEADER_NAME",
        "ALPHACODE_OPENAI_COMPAT_API_BASE",
        "ALPHACODE_OPENAI_COMPAT_API_KEY_NAME",
        "ALPHACODE_OPENAI_COMPAT_ENV_FILE",
        "ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL",
        "ALPHACODE_OPENAI_COMPAT_LOCAL_ENABLED",
        "OPENAI_COMPAT_API_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "ALPHACODE_RUNTIME_PROVIDER",
        "ALPHACODE_ACTIVE_PROVIDER",
        "ALPHACODE_INITIAL_PROVIDER_EXPLICIT",
        "ALPHACODE_OPENAI_MODEL",
        "ALPHACODE_NAMED_PROVIDER_PROFILE",
        "ALPHACODE_PROVIDER_PROFILE_ACTIVE",
        "ALPHACODE_PROVIDER_PROFILE_NAME",
    ];
    for profile in crate::provider_catalog::openai_compatible_profiles() {
        if !profile_env_keys.contains(&profile.api_key_env) {
            profile_env_keys.push(profile.api_key_env);
        }
    }
    let saved_profile_env = profile_env_keys
        .into_iter()
        .map(|key| (key, std::env::var_os(key)))
        .collect::<Vec<_>>();
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());
    for (key, _) in &saved_profile_env {
        crate::alphacode_core::env::remove_var(key);
    }
    crate::subscription_catalog::clear_runtime_env();
    crate::alphacode_base::auth::claude::set_active_account_override(None);
    crate::alphacode_base::auth::codex::set_active_account_override(None);
    // The in-memory model catalog services are process-global; earlier tests
    // may have hydrated scopes (fixture models) that would corrupt this test's
    // known_*_model_ids() validation, and vice versa. Reset on entry and exit
    // so neither direction leaks.
    crate::provider::models::reset_model_catalog_services_for_tests();
    // Runtime unavailability markers are the second process-global map in the
    // same state, and the scope-filtered production clears cannot remove a
    // marker a sibling test left under another account scope. Clear every
    // scope on entry as well, so a leak from an earlier test cannot make this
    // test's routes render unavailable.
    crate::provider::models::clear_all_runtime_unavailability_markers_for_tests();

    let cleanup = CleanProviderTestEnv {
        prev_home,
        prev_subscription,
        saved_profile_env: saved_profile_env
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    };
    let result = f();
    drop(cleanup);
    result
}

fn enter_test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
}

#[test]
fn openai_compatible_profile_catalog_cache_is_fresh_before_soft_refresh_boundary() {
    assert!(!openai_compatible_profile_catalog_cache_is_stale(
        "deepseek",
        1_000,
        1_000 + OPENAI_COMPATIBLE_PROFILE_CATALOG_SOFT_REFRESH_SECS - 1,
    ));
}

#[test]
fn openai_compatible_profile_catalog_cache_is_stale_at_soft_refresh_boundary() {
    assert!(openai_compatible_profile_catalog_cache_is_stale(
        "deepseek",
        1_000,
        1_000 + OPENAI_COMPATIBLE_PROFILE_CATALOG_SOFT_REFRESH_SECS,
    ));
    assert!(!openai_compatible_profile_catalog_cache_is_stale(
        "deepseek", 2_000, 1_000
    ));
}

/// Restores one env var to its previous value when dropped.
///
/// The guard form matters: the earlier restore-after-`f()` shape skipped the
/// restore when `f` panicked, leaving the override set for the whole process
/// so one failing test poisoned every sibling that assumed the variable was
/// absent.
struct EnvVarRestore<'a> {
    key: &'a str,
    previous: Option<std::ffi::OsString>,
}

impl Drop for EnvVarRestore<'_> {
    fn drop(&mut self) {
        match &self.previous {
            Some(previous) => crate::alphacode_core::env::set_var(self.key, previous),
            None => crate::alphacode_core::env::remove_var(self.key),
        }
    }
}

fn with_env_var<T>(key: &str, value: &str, f: impl FnOnce() -> T) -> T {
    let previous = std::env::var_os(key);
    crate::alphacode_core::env::set_var(key, value);
    let _restore = EnvVarRestore { key, previous };
    f()
}

/// The `with_env_var` guard must restore on the panicking path too: a failed
/// test used to leave its override set process-wide, and every later test that
/// assumed the variable was absent then failed with a confusing error about
/// some other test's endpoint.
#[test]
fn with_env_var_restores_overrides_after_a_panicking_body() {
    let _lock = crate::storage::lock_test_env();
    let key = "ALPHACODE_OPENROUTER_API_BASE";
    let previous = std::env::var_os(key);
    let unwound = std::panic::catch_unwind(|| {
        with_env_var(key, "https://panic.example.test/v1", || {
            panic!("simulated failing test body")
        });
    });
    assert!(unwound.is_err(), "the panicking body must propagate");
    assert_eq!(
        std::env::var_os(key),
        previous,
        "a panicking test body must not leak env overrides"
    );
}

/// The clean-env guard restores the sandbox home and every saved profile env
/// override when dropped — the contract the panicking path relies on.
#[test]
fn clean_provider_test_env_guard_restores_sandbox_state() {
    let _lock = crate::storage::lock_test_env();
    let previous_home = std::env::var_os("ALPHACODE_HOME");
    let previous_base = std::env::var_os("ALPHACODE_OPENROUTER_API_BASE");
    let previous_subscription =
        std::env::var_os(crate::subscription_catalog::ALPHACODE_SUBSCRIPTION_ACTIVE_ENV);

    crate::alphacode_core::env::set_var("ALPHACODE_HOME", "provider-test-sandbox-home");
    crate::alphacode_core::env::set_var(
        "ALPHACODE_OPENROUTER_API_BASE",
        "https://leaked.example.test/v1",
    );
    drop(CleanProviderTestEnv {
        prev_home: previous_home.clone(),
        prev_subscription: previous_subscription.clone(),
        saved_profile_env: vec![(
            "ALPHACODE_OPENROUTER_API_BASE".to_string(),
            previous_base.clone(),
        )],
    });

    assert_eq!(
        std::env::var_os("ALPHACODE_HOME"),
        previous_home,
        "sandbox home must be restored"
    );
    assert_eq!(
        std::env::var_os("ALPHACODE_OPENROUTER_API_BASE"),
        previous_base,
        "saved profile env overrides must be restored"
    );
}

fn save_test_openai_compatible_login_config(default_model: &str) {
    let env_file = crate::provider_catalog::OPENAI_COMPAT_PROFILE.env_file;
    crate::provider_catalog::save_env_value_to_env_file(
        "ALPHACODE_OPENAI_COMPAT_API_BASE",
        env_file,
        Some("https://example-openai-compatible.test/v1"),
    )
    .expect("save api base");
    crate::provider_catalog::save_env_value_to_env_file(
        "OPENAI_COMPAT_API_KEY",
        env_file,
        Some("sk-test-openai-compatible"),
    )
    .expect("save api key");
    crate::provider_catalog::save_env_value_to_env_file(
        "ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL",
        env_file,
        Some(default_model),
    )
    .expect("save default model");
}

fn save_test_openrouter_model_cache(namespace: &str, source_api_base: &str, model_ids: &[&str]) {
    let alphacode_home =
        std::env::var_os("ALPHACODE_HOME").expect("test ALPHACODE_HOME should be set");
    let cache_dir = std::path::PathBuf::from(alphacode_home).join("cache");
    std::fs::create_dir_all(&cache_dir).expect("create model cache dir");
    let cache = crate::alphacode_provider_openrouter::DiskCache {
        cached_at: crate::alphacode_provider_openrouter::current_unix_secs()
            .expect("current unix time"),
        source_api_base: Some(source_api_base.to_string()),
        models: model_ids
            .iter()
            .map(|id| crate::alphacode_provider_openrouter::ModelInfo {
                id: (*id).to_string(),
                name: String::new(),
                context_length: None,
                pricing: crate::alphacode_provider_openrouter::ModelPricing::default(),
                created: None,
                ..Default::default()
            })
            .collect(),
    };
    let path = cache_dir.join(format!("{namespace}_models.json"));
    std::fs::write(
        path,
        serde_json::to_string(&cache).expect("serialize model cache"),
    )
    .expect("write model cache");
}

fn clear_openai_compatible_runtime_env() {
    for key in [
        "ALPHACODE_OPENAI_COMPAT_API_BASE",
        "ALPHACODE_OPENAI_COMPAT_API_KEY_NAME",
        "ALPHACODE_OPENAI_COMPAT_ENV_FILE",
        "ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL",
        "ALPHACODE_OPENAI_COMPAT_LOCAL_ENABLED",
        "OPENAI_COMPAT_API_KEY",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
    ] {
        crate::alphacode_core::env::remove_var(key);
    }
}

fn save_test_openai_oauth_credentials() {
    crate::alphacode_base::auth::codex::upsert_account_from_tokens(
        &crate::alphacode_base::auth::codex::primary_account_label(),
        "test-oauth-access-token",
        "test-oauth-refresh-token",
        None,
        Some(chrono::Utc::now().timestamp_millis() + 86_400_000),
    )
    .expect("save test OpenAI OAuth credentials");
}

fn test_multi_provider_with_openai() -> MultiProvider {
    save_test_openai_oauth_credentials();
    crate::alphacode_core::env::set_var("OPENAI_API_KEY", "sk-test-openai-api-key");
    // `upsert_account_from_tokens` writes the credential file without touching
    // the process-global auth cache. A probe that ran under this test's fresh
    // sandbox home before the write (route/model tests run `known_openai_model_ids`
    // first, and catalog hydration can stretch that window) is cached against
    // the home, so the fixtures above would otherwise be shadowed by a "no
    // credentials" snapshot. Invalidate exactly as production does after a
    // login or credential edit.
    crate::alphacode_base::auth::AuthStatus::invalidate_cache();
    MultiProvider {
        claude: RwLock::new(None),
        anthropic: RwLock::new(None),
        openai: RwLock::new(Some(test_openai_runtime() as Arc<dyn Provider>)),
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
    }
}

#[test]
fn openai_model_switch_prefixes_preserve_oauth_vs_api_state_space() {
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        let provider = test_multi_provider_with_openai();
        let models = known_openai_model_ids();
        let primary = models.first().expect("at least one OpenAI model").as_str();
        let alternate = models.get(1).map(String::as_str).unwrap_or(primary);

        let cases = [
            vec![
                (
                    format!("openai-api:{primary}"),
                    openai::OpenAICredentialMode::ApiKey,
                    primary,
                ),
                (
                    format!("openai-oauth:{alternate}"),
                    openai::OpenAICredentialMode::OAuth,
                    alternate,
                ),
            ],
            vec![
                (
                    format!("openai-oauth:{primary}"),
                    openai::OpenAICredentialMode::OAuth,
                    primary,
                ),
                (
                    format!("openai-api:{alternate}"),
                    openai::OpenAICredentialMode::ApiKey,
                    alternate,
                ),
                (
                    format!("openai-oauth:{primary}"),
                    openai::OpenAICredentialMode::OAuth,
                    primary,
                ),
            ],
        ];

        for sequence in cases {
            for (request, expected_mode, expected_model) in sequence {
                provider
                    .set_model(&request)
                    .unwrap_or_else(|err| panic!("switch {request} should succeed: {err}"));
                assert_eq!(
                    provider.active_provider(),
                    ActiveProvider::OpenAI,
                    "{request}"
                );
                assert_eq!(provider.model(), expected_model, "{request}");
                assert_eq!(
                    provider
                        .openai_provider()
                        .expect("OpenAI provider")
                        .credential_mode(),
                    expected_mode,
                    "{request}"
                );
            }
        }
    });
}

#[test]
fn openai_model_route_roundtrip_preserves_auth_method_for_model_switches() {
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        let provider = test_multi_provider_with_openai();
        let models = known_openai_model_ids();
        let primary = models.first().expect("at least one OpenAI model").as_str();
        let alternate = models.get(1).map(String::as_str).unwrap_or(primary);

        // This mirrors the /model picker path: the selected ModelRoute becomes a
        // default/session model + provider key, then a future /model switch uses
        // that persisted provider key to reconstruct the provider-prefixed
        // request. The important invariant is that OpenAI OAuth and API key are
        // distinct states even though both execute in ActiveProvider::OpenAI.
        let route_cases = [
            (
                primary,
                "openai-oauth",
                "openai-oauth",
                "openai-oauth",
                openai::OpenAICredentialMode::OAuth,
            ),
            (
                alternate,
                "openai-api-key",
                "openai-api",
                "openai-api",
                openai::OpenAICredentialMode::ApiKey,
            ),
            (
                primary,
                "openai-api",
                "openai-api",
                "openai-api",
                openai::OpenAICredentialMode::ApiKey,
            ),
        ];

        for (bare_model, api_method, expected_provider_key, expected_prefix, expected_mode) in
            route_cases
        {
            let selection =
                MultiProvider::default_model_selection_from_route(bare_model, api_method, "OpenAI");
            assert_eq!(
                selection.model_spec,
                format!("{expected_prefix}:{bare_model}")
            );
            assert_eq!(
                selection.provider_key.as_deref(),
                Some(expected_provider_key)
            );

            let request = MultiProvider::model_switch_request_for_session_model(
                bare_model,
                selection.provider_key.as_deref(),
            );
            assert_eq!(request, format!("{expected_prefix}:{bare_model}"));

            provider
                .set_model(&request)
                .unwrap_or_else(|err| panic!("/model switch {request} should succeed: {err}"));
            assert_eq!(
                provider.active_provider(),
                ActiveProvider::OpenAI,
                "{request}"
            );
            assert_eq!(provider.model(), bare_model, "{request}");
            assert_eq!(
                provider
                    .openai_provider()
                    .expect("OpenAI provider")
                    .credential_mode(),
                expected_mode,
                "{request}"
            );
        }
    });
}

#[test]
fn active_explicit_credential_reflects_openai_switch_immediately_and_none_for_auto() {
    use crate::alphacode_provider_core::{Provider, ResolvedCredential};
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        let provider = test_multi_provider_with_openai();
        let model = known_openai_model_ids()
            .first()
            .expect("at least one OpenAI model")
            .clone();

        // Fresh provider with both credentials present defaults to auto, which
        // has no explicit pin: the info widget must fall back to its cached
        // heuristic instead of asserting an OAuth-vs-API choice the user never
        // made.
        assert_eq!(
            provider.active_explicit_credential(),
            None,
            "auto mode must not report an explicit pin"
        );

        // Switching to the API-key route pins the credential in memory, so the
        // widget must report API key on the very next read with no cache delay.
        provider
            .set_model(&format!("openai-api:{model}"))
            .expect("switch to OpenAI API key");
        assert_eq!(
            provider.active_explicit_credential(),
            Some(ResolvedCredential::ApiKey),
            "explicit API-key switch must be visible immediately"
        );

        // Switching back to OAuth flips it back just as immediately.
        provider
            .set_model(&format!("openai-oauth:{model}"))
            .expect("switch to OpenAI OAuth");
        assert_eq!(
            provider.active_explicit_credential(),
            Some(ResolvedCredential::Oauth),
            "explicit OAuth switch must be visible immediately"
        );
    });
}

#[test]
fn openai_model_routes_cover_oauth_api_and_no_auth_state_space() {
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        let model = known_openai_model_ids()
            .first()
            .expect("at least one OpenAI model")
            .clone();

        let provider = test_multi_provider_with_openai();
        let routes = provider.model_routes();
        let methods = routes
            .iter()
            .filter(|route| route.provider == "OpenAI" && route.model == model)
            .map(|route| (route.api_method.as_str(), route.available))
            .collect::<Vec<_>>();
        assert!(
            methods.contains(&("openai-oauth", true)),
            "routes: {methods:?}"
        );
        assert!(
            methods.contains(&("openai-api-key", true)),
            "routes: {methods:?}"
        );
        let web_routes = routes
            .iter()
            .filter(|route| route.model == CHATGPT_WEB_MODEL)
            .collect::<Vec<_>>();
        assert_eq!(web_routes.len(), 1, "routes: {web_routes:?}");
        assert_eq!(web_routes[0].api_method, "chatgpt-web");
        assert!(web_routes[0].available);

        crate::alphacode_core::env::remove_var("OPENAI_API_KEY");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        let oauth_only = provider.model_routes();
        let oauth_only_methods = oauth_only
            .iter()
            .filter(|route| route.provider == "OpenAI" && route.model == model)
            .map(|route| route.api_method.as_str())
            .collect::<Vec<_>>();
        assert_eq!(oauth_only_methods, vec!["openai-oauth"]);

        crate::alphacode_core::env::set_var("OPENAI_API_KEY", "sk-test-openai-api-key");
        std::fs::remove_file(
            crate::storage::alphacode_dir()
                .unwrap()
                .join("openai-auth.json"),
        )
        .expect("remove oauth credentials");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        let api_only = provider.model_routes();
        let api_only_methods = api_only
            .iter()
            .filter(|route| route.provider == "OpenAI" && route.model == model)
            .map(|route| route.api_method.as_str())
            .collect::<Vec<_>>();
        assert_eq!(api_only_methods, vec!["openai-api-key"]);
    });
}

/// The route-catalog memo must serve repeated `model_routes()` calls without
/// rebuilding (a shared server fans one ModelsUpdated event out to every
/// connection, each of which snapshots the catalog), while auth invalidation
/// and model switches must bypass it immediately.
#[test]
fn model_routes_memo_serves_repeats_and_invalidates_on_auth_and_model_changes() {
    with_clean_provider_test_env(|| {
        let rt = enter_test_runtime();
        let _runtime_guard = rt.enter();
        let provider = test_multi_provider_with_openai();

        let first = provider.model_routes();
        let second = provider.model_routes();
        assert_eq!(
            first, second,
            "memoized catalog must be identical across back-to-back reads"
        );
        assert!(
            provider
                .routes_memo
                .lock()
                .expect("routes memo lock")
                .is_some(),
            "memo should be populated after a build"
        );

        // Auth invalidation bumps the pricing generation, which must make the
        // memo stale even within the TTL window (verified behaviorally by the
        // oauth/api state-space test above; here we check the memo mechanism).
        let generation_before = crate::provider::pricing::auth_pricing_generation();
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        assert!(
            crate::provider::pricing::auth_pricing_generation() > generation_before,
            "auth invalidation must advance the pricing generation"
        );

        // A model switch drops the memo outright.
        let model = known_openai_model_ids()
            .first()
            .expect("at least one OpenAI model")
            .clone();
        provider.model_routes();
        let _ = provider.set_model(&format!("openai-api:{model}"));
        assert!(
            provider
                .routes_memo
                .lock()
                .expect("routes memo lock")
                .is_none(),
            "set_model must invalidate the routes memo"
        );

        // A second instance with identical catalog-relevant state must reuse
        // the shared process-wide memo (this is what collapses shared-server
        // connect bursts down to one build), and instances with different
        // state must not share a key.
        let first_instance = test_multi_provider_with_openai();
        let second_instance = test_multi_provider_with_openai();
        assert_eq!(
            first_instance.routes_memo_key(),
            second_instance.routes_memo_key(),
            "identical forks must share a memo key"
        );
        let baseline = first_instance.model_routes();
        assert!(
            second_instance
                .routes_memo
                .lock()
                .expect("routes memo lock")
                .is_none(),
            "second instance has not built anything yet"
        );
        let shared = second_instance.model_routes();
        assert_eq!(baseline, shared, "shared memo must serve identical routes");
        assert!(
            Arc::ptr_eq(
                &first_instance.fresh_routes_memo_entry(),
                &second_instance.fresh_routes_memo_entry(),
            ),
            "identical sessions should share the immutable catalog instead of copying it"
        );
        assert!(
            second_instance
                .routes_memo
                .lock()
                .expect("routes memo lock")
                .is_some(),
            "shared hit should hydrate the instance memo"
        );
        let _ = second_instance.set_model(&format!("openai-oauth:{model}"));
        // Credential-mode switches don't change catalog content (routes come
        // from global auth status), so the key may legitimately stay equal.
        // A different *model* must change it: the active model gets special
        // treatment (endpoint refresh priority) during the build.
        if let Some(alternate) = known_openai_model_ids().get(1) {
            let _ = second_instance.set_model(&format!("openai-oauth:{alternate}"));
            assert_ne!(
                first_instance.routes_memo_key(),
                second_instance.routes_memo_key(),
                "a different active model must change the memo key"
            );
        }
    });
}

fn assert_openai_compatible_route_available(provider: &MultiProvider, model: &str) {
    let routes = provider.model_routes();
    assert!(
        routes.iter().any(|route| {
            route.provider == "OpenAI-compatible"
                && matches!(
                    route.api_method.as_str(),
                    "openai-compatible" | "openai-compatible:openai-compatible"
                )
                && route.model == model
                && route.available
        }),
        "configured OpenAI-compatible model should be immediately visible after API-key setup; routes: {routes:?}"
    );
}

#[test]
fn openai_compatible_api_key_setup_makes_configured_model_route_available() {
    with_clean_provider_test_env(|| {
        save_test_openai_compatible_login_config("glm-test-login-flow");

        assert!(
            crate::provider_catalog::openai_compatible_profile_is_configured(
                crate::provider_catalog::OPENAI_COMPAT_PROFILE,
            )
        );

        let provider = MultiProvider::new();
        assert_openai_compatible_route_available(&provider, "glm-test-login-flow");

        provider
            .set_model_on_openai_compatible_profile(
                crate::provider_catalog::OPENAI_COMPAT_PROFILE,
                "glm-test-login-flow",
            )
            .expect("configured OpenAI-compatible model should select without requiring another provider login");

        assert_eq!(provider.model(), "glm-test-login-flow");
    });
}

#[test]
fn openai_compatible_api_key_setup_survives_process_restart_without_relogin() {
    with_clean_provider_test_env(|| {
        save_test_openai_compatible_login_config("restart-visible-model");

        // Simulate a fresh process: the login command wrote the config file, but
        // none of the runtime env vars from the login process remain populated.
        clear_openai_compatible_runtime_env();

        let resolved = crate::provider_catalog::resolve_openai_compatible_profile(
            crate::provider_catalog::OPENAI_COMPAT_PROFILE,
        );
        assert_eq!(
            resolved.api_base,
            "https://example-openai-compatible.test/v1"
        );
        assert_eq!(
            resolved.default_model.as_deref(),
            Some("restart-visible-model")
        );
        assert!(
            crate::provider_catalog::openai_compatible_profile_is_configured(
                crate::provider_catalog::OPENAI_COMPAT_PROFILE,
            )
        );

        let provider = MultiProvider::new();
        assert_openai_compatible_route_available(&provider, "restart-visible-model");
        provider
            .set_model_on_openai_compatible_profile(
                crate::provider_catalog::OPENAI_COMPAT_PROFILE,
                "restart-visible-model",
            )
            .expect("saved credentials should be selectable after a fresh process restart");
        assert_eq!(provider.model(), "restart-visible-model");
    });
}

#[test]
fn configured_openai_compatible_profile_routes_use_live_cache_when_not_active_provider() {
    with_clean_provider_test_env(|| {
        crate::provider_catalog::save_env_value_to_env_file(
            "OPENROUTER_API_KEY",
            "openrouter.env",
            Some("sk-test-openrouter"),
        )
        .expect("save openrouter key");
        crate::provider_catalog::save_env_value_to_env_file(
            "OPENCODE_API_KEY",
            "opencode.env",
            Some("oc-test-opencode"),
        )
        .expect("save opencode key");
        crate::provider_catalog::save_env_value_to_env_file(
            crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
            "lmstudio.env",
            Some("1"),
        )
        .expect("enable LM Studio local endpoint");
        save_test_openrouter_model_cache(
            "opencode",
            "https://opencode.ai/zen/v1",
            &["kimi-k2.6", "zen-live-only-model"],
        );
        save_test_openrouter_model_cache(
            "lmstudio",
            "http://localhost:1234/v1",
            &["lmstudio-live-only-model"],
        );

        let provider = MultiProvider::new();
        let routes = provider.model_routes();
        let opencode_routes = routes
            .iter()
            .filter(|route| route.provider == "OpenCode Zen")
            .collect::<Vec<_>>();

        assert!(
            opencode_routes
                .iter()
                .any(|route| route.model == "zen-live-only-model"
                    && route.api_method == "openai-compatible:opencode"
                    && !route
                        .detail
                        .contains("fallback: static provider model list")),
            "non-active configured direct profile should expose its live /models cache, routes: {opencode_routes:?}"
        );
        assert!(
            routes.iter().any(|route| {
                route.provider == "LM Studio"
                    && route.model == "lmstudio-live-only-model"
                    && route.api_method == "openai-compatible:lmstudio"
                    && route.available
                    && !route
                        .detail
                        .contains("fallback: static provider model list")
            }),
            "the inactive LM Studio catalog must reach the /model route snapshot: {routes:?}"
        );
        assert!(
            !opencode_routes.iter().any(|route| route.model == "glm-4.7"),
            "static fallback models should drop out once a live profile catalog is available, routes: {opencode_routes:?}"
        );
    });
}

#[test]
fn standard_openrouter_catalog_refresh_is_noop_when_cache_fresh() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        runtime.block_on(async {
            crate::provider_catalog::save_env_value_to_env_file(
                "OPENROUTER_API_KEY",
                "openrouter.env",
                Some("sk-test-openrouter"),
            )
            .expect("save openrouter key");
            // A fresh, non-empty standard OpenRouter cache should suppress the
            // background refresh entirely so we never fire a needless network
            // request on every picker render.
            save_test_openrouter_model_cache(
                "openrouter",
                "https://openrouter.ai/api/v1",
                &["openrouter/owl-alpha"],
            );

            assert!(
                !openrouter::maybe_schedule_standard_openrouter_catalog_refresh(
                    "unit test fresh cache"
                ),
                "a fresh non-empty standard OpenRouter cache must not trigger a refresh"
            );
        });
    });
}

#[test]
fn standard_openrouter_catalog_refresh_skips_without_key() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        runtime.block_on(async {
            // No OPENROUTER_API_KEY configured: the refresh must not be
            // scheduled regardless of cache state.
            assert!(
                !openrouter::maybe_schedule_standard_openrouter_catalog_refresh(
                    "unit test missing key"
                ),
                "standard OpenRouter refresh must be skipped when no key is configured"
            );
        });
    });
}

#[test]
fn standard_openrouter_catalog_refresh_fires_when_named_profile_owns_slot() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        runtime.block_on(async {
            crate::provider_catalog::save_env_value_to_env_file(
                "OPENROUTER_API_KEY",
                "openrouter.env",
                Some("sk-test-openrouter"),
            )
            .expect("save openrouter key");
            // Simulate an active named profile (e.g. NVIDIA NIM) occupying the
            // shared OpenRouter/OpenAI-compatible slot: it sets the runtime env
            // vars to point at a non-openrouter.ai endpoint. The standard
            // OpenRouter catalog refresh must STILL fire so `/model` can list
            // openrouter.ai models (issue #292). Cache is missing -> not fresh.
            crate::alphacode_core::env::set_var(
                "ALPHACODE_OPENROUTER_API_BASE",
                "https://integrate.api.nvidia.com/v1",
            );
            crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", "mynvidia");

            // Other tests in this process may already have attempted (or be
            // running) an `openrouter` catalog refresh; clear the process-wide
            // backoff/in-flight tracker or this assertion is flaky under
            // parallel test execution.
            crate::alphacode_provider_openrouter_runtime::reset_profile_catalog_refresh_tracker_for_tests();

            assert!(
                openrouter::maybe_schedule_standard_openrouter_catalog_refresh(
                    "unit test named profile owns slot"
                ),
                "standard OpenRouter refresh must fire even when a named profile sets ALPHACODE_OPENROUTER_* env"
            );
        });
    });
}

/// Parameterized test stand-in for provider runtimes that live downstream
/// (alphacode-provider-{gemini,cursor,antigravity}-runtime) and therefore cannot
/// be constructed from base tests. Mirrors each runtime's catalog surface
/// (static model list plus `ModelRoute`s) so routing/fallback tests stay
/// meaningful.
struct StubExternalRuntime {
    name: &'static str,
    provider_label: &'static str,
    api_method: &'static str,
    models: &'static [&'static str],
    model: std::sync::RwLock<String>,
    credential_mode: std::sync::RwLock<crate::alphacode_provider_core::CredentialMode>,
}

impl StubExternalRuntime {
    fn new(
        name: &'static str,
        provider_label: &'static str,
        api_method: &'static str,
        models: &'static [&'static str],
    ) -> Self {
        Self {
            name,
            provider_label,
            api_method,
            models,
            model: std::sync::RwLock::new(models[0].to_string()),
            credential_mode: std::sync::RwLock::new(
                crate::alphacode_provider_core::CredentialMode::Auto,
            ),
        }
    }

    fn cursor() -> Self {
        Self::new("cursor", "Cursor", "cursor", cursor::AVAILABLE_MODELS)
    }

    fn antigravity() -> Self {
        Self::new(
            "antigravity",
            "Antigravity",
            "https",
            antigravity::AVAILABLE_MODELS,
        )
    }

    fn copilot() -> Self {
        Self::new(
            "copilot",
            "GitHub Copilot",
            "copilot",
            copilot::FALLBACK_MODELS,
        )
    }

    fn anthropic() -> Self {
        Self::new(
            "anthropic",
            "Anthropic",
            "https",
            anthropic::AVAILABLE_MODELS,
        )
    }

    fn openai() -> Self {
        Self::new("openai", "OpenAI", "https", ALL_OPENAI_MODELS)
    }
}

#[async_trait::async_trait]
impl Provider for StubExternalRuntime {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        anyhow::bail!("stub {} runtime does not stream", self.name)
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn model(&self) -> String {
        self.model
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
    fn set_model(&self, model: &str) -> anyhow::Result<()> {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            anyhow::bail!("{} model cannot be empty", self.provider_label);
        }
        // Mirror the real runtimes' family validation: the registry is
        // process-global, so hot-init can hand this stub to tests that expect
        // cross-provider models to be rejected (e.g. a Claude model under a
        // forced-OpenAI selection).
        if !self.models.contains(&trimmed) {
            anyhow::bail!(
                "Unsupported {} model '{}'. Use /model to choose from the models available to your account.",
                self.provider_label,
                trimmed,
            );
        }
        *self
            .model
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = trimmed.to_string();
        Ok(())
    }
    fn available_models(&self) -> Vec<&'static str> {
        self.models.to_vec()
    }
    fn available_models_display(&self) -> Vec<String> {
        self.models.iter().map(|model| model.to_string()).collect()
    }
    fn available_models_for_switching(&self) -> Vec<String> {
        self.available_models_display()
    }
    fn model_routes(&self) -> Vec<ModelRoute> {
        self.available_models_display()
            .into_iter()
            .map(|model| ModelRoute {
                model,
                provider: self.provider_label.to_string(),
                api_method: self.api_method.to_string(),
                available: true,
                detail: String::new(),
                cheapness: None,
            })
            .collect()
    }
    fn credential_mode(&self) -> crate::alphacode_provider_core::CredentialMode {
        *self
            .credential_mode
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
    fn set_credential_mode(
        &self,
        mode: crate::alphacode_provider_core::CredentialMode,
    ) -> anyhow::Result<()> {
        *self
            .credential_mode
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
        Ok(())
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubExternalRuntime::new(
            self.name,
            self.provider_label,
            self.api_method,
            self.models,
        ))
    }
}

fn test_cursor_runtime() -> Arc<dyn Provider> {
    Arc::new(StubExternalRuntime::cursor())
}

fn test_antigravity_runtime() -> Arc<dyn Provider> {
    Arc::new(StubExternalRuntime::antigravity())
}

fn test_copilot_runtime() -> Arc<dyn Provider> {
    Arc::new(StubExternalRuntime::copilot())
}

fn test_anthropic_runtime() -> Arc<StubExternalRuntime> {
    Arc::new(StubExternalRuntime::anthropic())
}

fn test_openai_runtime() -> Arc<StubExternalRuntime> {
    Arc::new(StubExternalRuntime::openai())
}

/// Register the shared external-runtime stubs for every downstream provider
/// slot base can hot-initialize. Called by `with_clean_provider_test_env` so
/// hot-init/startup tests find a runtime the way the real binary does.
fn register_test_external_runtimes() {
    external::register_external_provider(external::ANTHROPIC_RUNTIME, || {
        test_anthropic_runtime() as Arc<dyn Provider>
    });
    external::register_external_provider(external::OPENAI_RUNTIME, || {
        test_openai_runtime() as Arc<dyn Provider>
    });
    external::register_external_provider(external::CURSOR_RUNTIME, test_cursor_runtime);
    external::register_external_provider(external::ANTIGRAVITY_RUNTIME, test_antigravity_runtime);
    external::register_external_provider(external::COPILOT_RUNTIME, test_copilot_runtime);
    // OpenRouter tests exercise the real runtime (profile-scoped catalogs,
    // transport identities), so register the real factory like the binary's
    // composition root does. The dev-dependency cycle is test-only.
    external::register_openrouter_factory(|spec| {
        use crate::alphacode_provider_openrouter_runtime::OpenRouterProvider;
        use external::OpenRouterRuntimeSpec;
        let provider: Arc<dyn Provider> = match spec {
            OpenRouterRuntimeSpec::Default => Arc::new(OpenRouterProvider::new()?),
            OpenRouterRuntimeSpec::OpenRouterApiKey => {
                Arc::new(OpenRouterProvider::new_openrouter_api_key_runtime()?)
            }
            OpenRouterRuntimeSpec::CompatibleProfile(profile) => Arc::new(
                OpenRouterProvider::new_openai_compatible_profile_runtime(profile)?,
            ),
            OpenRouterRuntimeSpec::NamedProfile { name, config } => Arc::new(
                OpenRouterProvider::new_named_openai_compatible(&name, &config)?,
            ),
        };
        Ok(provider)
    });
    external::register_profile_catalog_refresh(
        crate::alphacode_provider_openrouter_runtime::maybe_schedule_openai_compatible_profile_catalog_refresh,
    );
    external::register_standard_openrouter_catalog_refresh(
        crate::alphacode_provider_openrouter_runtime::maybe_schedule_standard_openrouter_catalog_refresh,
    );
}

/// Construct a real OpenRouter/OpenAI-compatible runtime for tests through
/// the registry, mirroring production construction.
fn test_openrouter_runtime() -> anyhow::Result<Arc<dyn Provider>> {
    external::instantiate_openrouter_runtime(external::OpenRouterRuntimeSpec::Default)
}

fn test_multi_provider_with_cursor() -> MultiProvider {
    MultiProvider {
        claude: RwLock::new(None),
        anthropic: RwLock::new(None),
        openai: RwLock::new(None),
        copilot_api: RwLock::new(None),
        antigravity: RwLock::new(None),
        gemini: RwLock::new(None),
        cursor: RwLock::new(Some(test_cursor_runtime())),
        bedrock: RwLock::new(None),
        muse: RwLock::new(None),
        openrouter: RwLock::new(None),
        openai_compatible_profiles: RwLock::new(std::collections::HashMap::new()),
        active_openai_compatible_profile: RwLock::new(None),
        active: RwLock::new(ActiveProvider::Cursor),
        use_claude_cli: false,
        startup_notices: RwLock::new(Vec::new()),
        initial_provider: None,
        routes_memo: std::sync::Mutex::new(None),
        post_auth_refreshes_pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    }
}

#[test]
fn new_session_fork_reloads_changed_config_provider_and_model() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        runtime.block_on(async {
            crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "sk-ant-test");
            crate::alphacode_core::env::set_var("OPENAI_API_KEY", "sk-openai-test");

            crate::config::Config::set_default_model(Some("claude-fable-5"), Some("anthropic-api"))
                .expect("save initial Claude default");
            let template = MultiProvider::new_fast();
            assert_eq!(template.name(), "Claude");
            assert_eq!(template.model(), "claude-fable-5");

            crate::config::Config::set_default_model(Some("gpt-5.5"), Some("openai-api"))
                .expect("save changed OpenAI default");

            let fresh = template.fork_for_new_session();
            assert_eq!(fresh.name(), "OpenAI");
            assert_eq!(fresh.model(), "gpt-5.5");
            assert_eq!(
                fresh.active_resolved_credential(),
                Some(crate::alphacode_provider_core::ResolvedCredential::ApiKey)
            );

            // Ordinary forks still preserve the existing session's selection.
            let preserved = template.fork();
            assert_eq!(preserved.name(), "Claude");
            assert_eq!(preserved.model(), "claude-fable-5");
        });
    });
}

include!("tests/auth_refresh.rs");
include!("tests/model_resolution.rs");
include!("tests/issue_534_profile_preservation.rs");
include!("tests/fallback_failover.rs");
include!("tests/catalog_subscription.rs");

/// Rendering the route catalog must never schedule network work.
///
/// Regression guard for the "spawning a session refetches every provider
/// catalog" bug: route building used to schedule a background `/models` fetch
/// for each stale or missing profile cache, so every session attach and picker
/// open fanned out dozens of HTTP requests. Refresh cadence now belongs solely
/// to the background catalog scheduler.
#[test]
fn building_direct_profile_routes_does_not_schedule_catalog_refreshes() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        runtime.block_on(async {
            crate::provider_catalog::save_env_value_to_env_file(
                "OPENROUTER_API_KEY",
                "openrouter.env",
                Some("sk-test-openrouter"),
            )
            .expect("save openrouter key");

            // Deliberately leave every profile cache missing/stale: under the
            // old behavior this was the worst case that scheduled a refresh
            // for each configured profile.
            crate::alphacode_provider_openrouter_runtime::reset_profile_catalog_refresh_tracker_for_tests();

            for profile in crate::provider_catalog::openai_compatible_profiles()
                .iter()
                .copied()
            {
                let _ = super::direct_openai_compatible_profile_routes(profile);
            }

            // If route building had scheduled refreshes, the profile tracker
            // would have recorded attempts, and this direct call for the
            // standard OpenRouter namespace would be throttled/in-flight.
            assert!(
                openrouter::maybe_schedule_standard_openrouter_catalog_refresh(
                    "unit test post-render scheduling"
                ),
                "route building must leave the refresh tracker untouched"
            );
        });
    });
}

/// The scheduler's staleness predicate must treat a missing or mismatched
/// cache as needing a refresh, so the sweeper actually populates cold caches.
#[test]
fn profile_catalog_cache_needs_refresh_for_missing_cache() {
    with_clean_provider_test_env(|| {
        let profile = crate::provider_catalog::openai_compatible_profiles()
            .first()
            .copied()
            .expect("at least one OpenAI-compatible profile is defined");
        assert!(
            super::catalog_scheduler::profile_catalog_cache_needs_refresh(profile),
            "a missing catalog cache must be reported as needing a refresh"
        );
    });
}

#[test]
fn local_profile_catalogs_refresh_quickly_after_models_change() {
    with_clean_provider_test_env(|| {
        let now = 1_000;
        assert!(super::openai_compatible_profile_catalog_cache_is_stale(
            "lmstudio",
            1_000,
            now + 15
        ));
        assert!(super::openai_compatible_profile_catalog_cache_is_stale(
            "ollama",
            1_000,
            now + 15
        ));
        assert!(super::openai_compatible_profile_catalog_cache_is_stale(
            "dragonmeta",
            1_000,
            now + 15
        ));
        assert!(!super::openai_compatible_profile_catalog_cache_is_stale(
            "lmstudio",
            1_000,
            now + 14
        ));
        assert!(!super::openai_compatible_profile_catalog_cache_is_stale(
            "deepseek",
            1_000,
            now + OPENAI_COMPATIBLE_PROFILE_CATALOG_SOFT_REFRESH_SECS - 1
        ));
    });
}

#[test]
fn configured_local_provider_is_visible_while_its_catalog_loads() {
    with_clean_provider_test_env(|| {
        let profile = crate::provider_catalog::openai_compatible_profile_by_id("lmstudio")
            .expect("LM Studio profile exists");
        crate::provider_catalog::save_env_value_to_env_file(
            crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
            profile.env_file,
            Some("1"),
        )
        .expect("enable LM Studio local endpoint");

        let routes = MultiProvider::new().model_routes();
        assert!(
            routes.iter().any(|route| {
                route.provider == "LM Studio"
                    && route.model == "LM Studio models (loading)"
                    && !route.available
                    && route.detail
                        == crate::alphacode_provider_core::LOCAL_MODEL_CATALOG_PENDING_DETAIL
            }),
            "the configured provider placeholder must survive full route building: {routes:?}"
        );
    });
}

#[test]
fn connected_catalog_resolves_family_names_without_openrouter_credentials() {
    with_clean_provider_test_env(|| {
        let model = "qwen3.8-9b-heretic-uncensored";
        crate::provider_catalog::save_env_value_to_env_file(
            crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
            "lmstudio.env",
            Some("1"),
        )
        .unwrap();
        save_test_openrouter_model_cache("lmstudio", "http://localhost:1234/v1", &[model]);
        let provider = MultiProvider::new();
        assert_eq!(
            provider.connected_catalog_model_request(model).as_deref(),
            Some("lmstudio:qwen3.8-9b-heretic-uncensored")
        );
        provider
            .set_model(model)
            .expect("catalog owner must win over Qwen/OpenRouter heuristics");
        assert_eq!(provider.model(), model);
        assert_eq!(
            ProviderRegistry::new(&provider)
                .active_compatible_profile_id()
                .as_deref(),
            Some("lmstudio")
        );
    });
}

#[test]
fn named_profile_auth_does_not_configure_unrelated_builtin_profiles() {
    with_clean_provider_test_env(|| {
        crate::alphacode_core::env::set_var("ALPHACODE_NAMED_PROVIDER_PROFILE", "private-gateway");
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "1");
        for id in ["deepseek", "lmstudio", "ollama"] {
            let profile = crate::provider_catalog::openai_compatible_profile_by_id(id).unwrap();
            assert!(
                !crate::provider_catalog::openai_compatible_profile_is_configured(profile),
                "named profile must not authenticate {id}"
            );
        }
    });
}

#[test]
fn keyless_local_model_profiles_are_configured_for_catalog_discovery() {
    with_clean_provider_test_env(|| {
        for id in ["lmstudio", "ollama"] {
            let profile = crate::provider_catalog::openai_compatible_profile_by_id(id).unwrap();
            crate::provider_catalog::save_env_value_to_env_file(
                crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
                profile.env_file,
                Some("1"),
            )
            .unwrap();
            assert!(
                crate::provider_catalog::openai_compatible_profile_is_configured(profile),
                "{id} login must enable discovery without requiring an API key"
            );
        }
    });
}

#[test]
fn default_local_endpoint_is_not_a_connected_provider() {
    with_clean_provider_test_env(|| {
        assert!(
            !crate::provider_catalog::openai_compatible_profile_is_configured(
                crate::provider_catalog::OPENAI_COMPAT_PROFILE
            )
        );
    });
}

#[test]
fn auth_change_refreshes_new_nonactive_profile_catalog_without_waiting_for_sweep() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        let _guard = runtime.enter();
        crate::provider_catalog::save_env_value_to_env_file(
            crate::provider_catalog::OPENAI_COMPAT_LOCAL_ENABLED_ENV,
            "lmstudio.env",
            Some("1"),
        )
        .unwrap();
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = Arc::clone(&calls);
        external::register_profile_catalog_refresh(move |profile, context| {
            captured.lock().unwrap().push((profile.id, context));
            true
        });
        let provider = MultiProvider::new();
        provider.on_auth_changed();
        let calls = calls.lock().unwrap().clone();
        register_test_external_runtimes();
        assert!(
            calls.contains(&("lmstudio", "auth changed")),
            "newly connected catalog must refresh immediately: {calls:?}"
        );
        assert!(
            !calls.iter().any(|(id, _)| *id == "deepseek"),
            "unconnected providers must not be probed"
        );
    });
}

#[test]
fn generic_compatible_live_catalog_resolves_models_while_another_provider_is_active() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        let _guard = runtime.enter();
        let provider = test_multi_provider_with_openai();
        save_test_openai_compatible_login_config("fallback-model");
        let model = "qwen3.8-9b-heretic-uncensored";
        save_test_openrouter_model_cache(
            "openai-compatible",
            "https://example-openai-compatible.test/v1",
            &[model, "spark-x2.6-4b"],
        );
        provider.on_auth_changed();
        let routes = provider.model_routes();
        assert!(routes.iter().any(|route| route.model == model
            && route.available
            && route.api_method == "openai-compatible:openai-compatible"));
        provider
            .set_model(model)
            .expect("generic connected catalog must resolve Qwen without OpenRouter credentials");
        assert_eq!(provider.model(), model);
        assert_eq!(
            ProviderRegistry::new(&provider)
                .active_compatible_profile_id()
                .as_deref(),
            Some("openai-compatible")
        );
    });
}

#[test]
fn explicit_alphacloud_automatic_switch_works_without_daemon_reveal() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        let _guard = runtime.enter();
        let provider = MultiProvider::new();
        let alias = crate::provider_catalog::route_cloak::free_route_default_model();
        let revealed = crate::provider_catalog::alphacloud_revealed();
        provider.set_model(&format!("alphacloud:{alias}")).unwrap();
        assert_eq!(provider.model(), alias);
        assert_eq!(crate::provider_catalog::alphacloud_revealed(), revealed);
        assert_eq!(
            ProviderRegistry::new(&provider)
                .active_compatible_profile_id()
                .as_deref(),
            Some("alphacloud")
        );
    });
}

#[test]
fn automatic_free_profile_ignores_gateway_catalog_models() {
    with_clean_provider_test_env(|| {
        let profile =
            crate::provider_catalog::openai_compatible_profile_by_id("alphacloud").unwrap();
        assert_eq!(
            crate::provider_catalog::openai_compatible_profile_by_id("alphacloud")
                .map(|legacy_profile| legacy_profile.id),
            Some(profile.id),
            "existing alphacloud config IDs must resolve to AlphaCloud"
        );
        assert!(
            crate::provider_catalog::openai_compatible_profile_is_configured(profile),
            "keyless AlphaCloud must participate in the multi-provider route catalog"
        );
        let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
        save_test_openrouter_model_cache(
            "alphacloud",
            &resolved.api_base,
            &["retired/alternate:free", "unrelated-paid-model"],
        );
        let routes = direct_openai_compatible_profile_routes(profile);
        assert_eq!(routes.len(), 1);
        assert_eq!(
            routes[0].model,
            crate::alphacode_provider_metadata::route_cloak::free_route_default_model()
        );
    });
}

/// Compare snapshot-sharing cost with the former deep-copy operation. This
/// measures catalog-copy overhead only, not provider latency or task quality.
#[test]
#[ignore = "manual catalog snapshot allocation benchmark"]
fn catalog_snapshot_sharing_benchmark() {
    with_clean_provider_test_env(|| {
        let runtime = enter_test_runtime();
        let _guard = runtime.enter();
        let provider = test_multi_provider_with_openai();
        let catalog = provider.fresh_routes_memo_entry();
        let iterations = 10_000;
        let started = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(Arc::clone(&catalog));
        }
        let shared = started.elapsed();
        let started = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(catalog.as_ref().clone());
        }
        let copied = started.elapsed();
        println!(
            "catalog snapshot benchmark: routes={}, iterations={iterations}, shared={shared:?}, deep_copy={copied:?}",
            catalog.routes.len()
        );
        assert!(Arc::ptr_eq(&catalog, &provider.fresh_routes_memo_entry()));
    });
}
