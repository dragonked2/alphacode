//! Credentials regression scenarios.
use super::*;

#[test]
fn api_key_login_replaces_stale_process_env_with_saved_file_key() {
    // Issue #453: a server process that inherited a stale ANTHROPIC_API_KEY
    // must start using the key that /login just wrote to anthropic.env.
    let sandbox =
        crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
    crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "stale-inherited-key");
    sandbox
        .write_env_file("anthropic.env", "ANTHROPIC_API_KEY", "fresh-login-key")
        .expect("write env file");

    let mut auth = AuthChanged::new("claude-api");
    auth.credential_source = Some(crate::protocol::AuthCredentialSource::ApiKeyFile);
    auth.auth_method = Some(crate::protocol::AuthMethod::TuiPasteApiKey);
    let _ = activate_auth_change(&AuthActivationRequest::new(None, Some(auth)));

    assert_eq!(
        std::env::var("ANTHROPIC_API_KEY").as_deref(),
        Ok("fresh-login-key")
    );
    assert_eq!(
        crate::provider_catalog::load_api_key_from_env_or_config(
            "ANTHROPIC_API_KEY",
            "anthropic.env"
        )
        .as_deref(),
        Some("fresh-login-key"),
        "credential resolution must use the freshly saved key"
    );
}

#[test]
fn legacy_hint_only_auth_change_still_syncs_saved_file_key() {
    let sandbox =
        crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
    crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "stale-inherited-key");
    sandbox
        .write_env_file("anthropic.env", "ANTHROPIC_API_KEY", "fresh-login-key")
        .expect("write env file");

    let _ = activate_auth_change(&AuthActivationRequest::new(
        Some("anthropic-api".to_string()),
        None,
    ));

    assert_eq!(
        std::env::var("ANTHROPIC_API_KEY").as_deref(),
        Ok("fresh-login-key")
    );
}

#[test]
fn oauth_auth_change_does_not_touch_api_key_process_env() {
    let sandbox =
        crate::alphacode_base::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
    crate::alphacode_core::env::set_var("ANTHROPIC_API_KEY", "env-key-left-alone");
    sandbox
        .write_env_file("anthropic.env", "ANTHROPIC_API_KEY", "file-key")
        .expect("write env file");

    let mut auth = AuthChanged::new("claude-api");
    auth.auth_method = Some(crate::protocol::AuthMethod::OAuthBrowser);
    auth.credential_source = Some(crate::protocol::AuthCredentialSource::OAuthTokenStore);
    let _ = activate_auth_change(&AuthActivationRequest::new(None, Some(auth)));

    assert_eq!(
        std::env::var("ANTHROPIC_API_KEY").as_deref(),
        Ok("env-key-left-alone")
    );
}

#[test]
fn direct_auth_catalog_matching_preserves_oauth_vs_api_key_route_identity() {
    for (provider_id, provider_label, matching_provider, matching_method, stale_method) in [
        (
            "claude",
            "Anthropic/Claude",
            "Anthropic",
            "claude-oauth",
            "claude-api",
        ),
        (
            "claude-api",
            "Anthropic API",
            "Anthropic",
            "claude-api",
            "claude-oauth",
        ),
        (
            "openai",
            "OpenAI",
            "OpenAI",
            "openai-oauth",
            "openai-api-key",
        ),
        (
            "openai-api",
            "OpenAI API",
            "OpenAI",
            "openai-api-key",
            "openai-oauth",
        ),
    ] {
        let activation = AuthActivationResult {
            provider_id: Some(provider_id.to_string()),
            provider_label: Some(provider_label.to_string()),
            activated_model: Some("shared-model".to_string()),
            expected_runtime: None,
            expected_catalog_namespace: None,
        };
        let routes = vec![
            route("shared-model", matching_provider, stale_method, true),
            route("shared-model", matching_provider, matching_method, true),
        ];

        let report = validate_catalog_invariants(&activation, Some("shared-model"), &routes);
        assert!(
            report.ok(),
            "{provider_id} should match {matching_method}: {report:?}"
        );
        assert_eq!(report.selectable_provider_routes, 1);
        assert_eq!(
            report.route_sample,
            vec![format!("`shared-model` via {matching_method}")]
        );
        assert_eq!(
            provider_model_to_select_after_auth(&activation, Some("shared-model"), &routes),
            Some("shared-model".to_string()),
            "duplicate model IDs must force a provider-explicit model switch for {provider_id}"
        );
    }
}
