use super::runtime_configuration::initial_model_for_runtime;
use super::{DEFAULT_API_BASE, DEFAULT_MODEL};

const LOCAL: &str = "http://localhost:11434/v1";
const SOME_MODELS: &[String] = &[String::new()];

fn with_models(models: &[&str]) -> Vec<String> {
    models.iter().map(|m| (*m).to_string()).collect()
}

/// The regression: a locally loaded model has no configured default and no
/// catalog cache yet, so it used to fall through to the OpenRouter default
/// (`anthropic/claude-sonnet-4`) and the header rendered the session as
/// "Claude Sonnet" — a model the user never selected and the local server
/// does not serve.
#[test]
fn local_endpoint_with_nothing_configured_does_not_borrow_a_remote_default() {
    let result = initial_model_for_runtime(None, None, SOME_MODELS, LOCAL, Some("ollama"));
    let error = result.expect_err("a local endpoint with no model must not silently pick one");
    let message = error.to_string();
    assert!(
        !message.contains("claude") && !message.contains("sonnet"),
        "error message must not mention the borrowed default: {message}"
    );
    assert!(
        message.contains("ollama") || message.contains(LOCAL),
        "error must name what needed configuring: {message}"
    );
}

#[test]
fn local_endpoint_uses_the_first_advertised_model() {
    let models = with_models(&["qwen3:8b", "llama3.2:3b"]);
    assert_eq!(
        initial_model_for_runtime(None, None, &models, LOCAL, Some("ollama"))
            .expect("advertised models should be usable"),
        "qwen3:8b"
    );
}

#[test]
fn profile_default_beats_advertised_models() {
    let models = with_models(&["qwen3:8b"]);
    assert_eq!(
        initial_model_for_runtime(
            None,
            Some("alpha".to_string()),
            &models,
            LOCAL,
            Some("dragonmeta")
        )
        .expect("configured default should win"),
        "alpha"
    );
}

#[test]
fn env_override_beats_everything() {
    let models = with_models(&["qwen3:8b"]);
    assert_eq!(
        initial_model_for_runtime(
            Some("  my-local-model  ".to_string()),
            Some("alpha".to_string()),
            &models,
            LOCAL,
            Some("ollama")
        )
        .expect("env override should win"),
        "my-local-model"
    );
}

#[test]
fn blank_values_are_treated_as_absent() {
    let models = with_models(&["qwen3:8b"]);
    assert_eq!(
        initial_model_for_runtime(
            Some("   ".to_string()),
            Some(String::new()),
            &models,
            LOCAL,
            Some("ollama")
        )
        .expect("blank values must fall through to the catalog"),
        "qwen3:8b"
    );
}

#[test]
fn hosted_openrouter_still_gets_its_default() {
    assert_eq!(
        initial_model_for_runtime(None, None, SOME_MODELS, DEFAULT_API_BASE, None)
            .expect("hosted OpenRouter has a well-known default"),
        DEFAULT_MODEL
    );
}

/// A private relay on the public internet is not hosted OpenRouter, so it
/// must not inherit OpenRouter's default either.
#[test]
fn non_openrouter_endpoint_does_not_get_the_openrouter_default() {
    assert!(
        initial_model_for_runtime(None, None, SOME_MODELS, "https://relay.example/v1", None)
            .is_err(),
        "an arbitrary relay must not be told to use an Anthropic model"
    );
}
