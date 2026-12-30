//! Onboarding and auth regression scenarios.
use super::*;

#[test]
fn test_remote_fallback_claude_model_gets_api_key_route_without_oauth() {
    // A newly released Claude model can reach the picker via the names-only
    // catalog fallback (oversized route frames are downgraded to model names).
    // With only ANTHROPIC_API_KEY configured, the fallback must synthesize a
    // claude-api route; previously it only ever emitted claude-oauth routes.
    with_temp_alphacode_home(|| {
        crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "sk-ant-test-key");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_available_entries = vec!["claude-fable-5".to_string()];
        app.remote_model_options.clear();

        let routes = app.build_remote_model_routes_fallback();

        assert!(
            routes.iter().any(|route| {
                route.model == "claude-fable-5"
                    && route.provider == "Anthropic"
                    && route.api_method == "claude-api"
                    && route.available
            }),
            "claude model with only an API key should get a claude-api fallback route, got {routes:?}"
        );

        crate::alphacode_core::env::remove_var("ANTHROPIC_API_KEY");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
    });
}

#[test]
fn test_remote_cached_oauth_only_claude_route_gains_api_key_route_in_picker() {
    struct AnthropicApiKeyGuard(Option<String>);

    impl Drop for AnthropicApiKeyGuard {
        fn drop(&mut self) {
            if let Some(value) = self.0.take() {
                crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", value);
            } else {
                crate::alphacode_core::env::remove_var("ANTHROPIC_API_KEY");
            }
            crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        }
    }

    // A stale persisted catalog can carry an OAuth-only route for a newly
    // released Claude model. When an Anthropic API key is configured, opening
    // the picker must add the claude-api route instead of trusting the stale
    // single-route cache forever.
    with_temp_alphacode_home(|| {
        let _api_key_guard =
            AnthropicApiKeyGuard(std::env::var("ANTHROPIC_API_KEY").ok());
        crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "sk-ant-test-key");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_available_entries = vec!["claude-fable-5".to_string()];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: "claude-fable-5".to_string(),
            provider: "Anthropic".to_string(),
            api_method: "claude-oauth".to_string(),
            available: true,
            detail: String::new(),
            cheapness: None,
        }];

        app.open_model_picker();

        let picker = app
            .inline_interactive_state
            .as_ref()
            .expect("model picker should be open");
        let fable_entries = picker
            .entries
            .iter()
            .filter(|entry| {
                entry.name == "claude-fable-5"
                    || entry.name.starts_with("claude-fable-5 (")
            })
            .collect::<Vec<_>>();
        assert!(!fable_entries.is_empty(), "fable should be in the picker");
        assert!(
            fable_entries.iter().any(|entry| entry.options.iter().any(
                |option| option.api_method == "claude-api" && option.available
            )),
            "stale oauth-only cached route should be augmented with claude-api, got {:?}",
            fable_entries
        );

    });
}

#[test]
fn test_remote_alphacode_subscription_catalog_is_not_augmented_with_local_auth_routes() {
    with_temp_alphacode_home(|| {
        let previous_anthropic_key = std::env::var_os("ANTHROPIC_API_KEY");
        crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "sk-ant-test-key");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_provider_name =
            Some(crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME.to_string());
        app.remote_available_entries = vec![
            "claude-opus-4-8".to_string(),
            "gpt-5.5".to_string(),
            "gpt-5.6-sol".to_string(),
        ];
        app.remote_model_options = vec![crate::provider::ModelRoute {
            model: "claude-opus-4-8".to_string(),
            provider: "Anthropic".to_string(),
            api_method: "claude-api".to_string(),
            available: true,
            detail: "stale cached route".to_string(),
            cheapness: None,
        }];

        app.open_model_picker();

        match previous_anthropic_key {
            Some(value) => crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", value),
            None => crate::alphacode_core::env::remove_var("ANTHROPIC_API_KEY"),
        }
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        let expected = crate::subscription_catalog::curated_models()
            .iter()
            .filter(|model| {
                crate::subscription_catalog::AlphacodeTier::Plus.allows(model.min_tier)
            })
            .map(|model| model.id)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(app.remote_model_options.iter().all(|route| {
            route.provider == crate::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                && route.api_method == crate::subscription_catalog::ALPHACODE_ROUTE_API_METHOD
                && route.available
        }));
        let actual = app
            .remote_model_options
            .iter()
            .map(|route| route.model.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert!(
            expected.is_subset(&actual),
            "missing expected routes: {:?}",
            expected.difference(&actual).collect::<Vec<_>>()
        );
    });
}
