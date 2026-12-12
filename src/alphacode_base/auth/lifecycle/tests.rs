use super::*;
struct EnvGuard {
    _lock: crate::storage::TestEnvGuard,
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn new(keys: &[&'static str]) -> Self {
        let lock = crate::storage::lock_test_env();
        let saved = keys
            .iter()
            .map(|key| (*key, std::env::var(key).ok()))
            .collect();
        for key in keys {
            crate::alphacode_core::env::remove_var(key);
        }
        Self { _lock: lock, saved }
    }
}

impl Drop for EnvGuard {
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

fn route(model: &str, provider: &str, api_method: &str, available: bool) -> ModelRoute {
    ModelRoute {
        model: model.to_string(),
        provider: provider.to_string(),
        api_method: api_method.to_string(),
        available,
        detail: String::new(),
        cheapness: None,
    }
}

/// The set of canonical provider ids whose post-login fallback must apply a
/// curated flagship-first order. These are the providers that expose
/// Claude/OpenAI models under their bare canonical ids and report no
/// `activated_model`, so a "cheap model first" catalog would otherwise
/// auto-select the wrong default. Kept here as the single source of truth
/// the exhaustive walk asserts against.
const RANKED_PROVIDER_IDS: &[&str] = &[
    "claude",
    "claude-api",
    "openai",
    "openai-api",
    "copilot",
    "cursor",
    "bedrock",
    "azure-openai",
    "gemini",
    "antigravity",
    "graphrouter",
    "explabs",
    "hive",
];

fn activation_for_provider_id(provider_id: &str) -> AuthActivationResult {
    AuthActivationResult {
        provider_id: Some(provider_id.to_string()),
        provider_label: provider_display_label(Some(provider_id)),
        activated_model: None,
        expected_runtime: None,
        expected_catalog_namespace: None,
    }
}

#[path = "tests/credentials.rs"]
mod credentials;

#[path = "tests/provider_lifecycle.rs"]
mod provider_lifecycle;
