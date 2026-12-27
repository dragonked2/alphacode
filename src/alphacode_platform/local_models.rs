//! Local model runtime discovery (Ollama, LM Studio, llama.cpp).
//!
//! Users running a local runtime expect its models in the picker without
//! hand-writing provider config. Discovery probes the three conventional
//! loopback endpoints, parses each runtime's model list, and normalizes
//! them into catalog entries marked `local`. Probing is bounded (short
//! timeout, loopback only by default) and failure is silent: a machine
//! without a local runtime is the common case, not an error.
//!
//! Endpoint overrides come from `ALPHACODE_OLLAMA_URL`,
//! `ALPHACODE_LM_STUDIO_URL`, and `ALPHACODE_LLAMA_CPP_URL`; setting one
//! to `off` disables that probe. Non-loopback overrides are honored only
//! when explicitly configured — discovery never scans the network.

use super::catalog::{CatalogModel, ModelCapabilities};
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRuntime {
    Ollama,
    LmStudio,
    LlamaCpp,
}

impl LocalRuntime {
    pub fn provider_id(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lm-studio",
            Self::LlamaCpp => "llama-cpp",
        }
    }
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama (local)",
            Self::LmStudio => "LM Studio (local)",
            Self::LlamaCpp => "llama.cpp (local)",
        }
    }
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434",
            Self::LmStudio => "http://127.0.0.1:1234",
            Self::LlamaCpp => "http://127.0.0.1:8080",
        }
    }
    pub fn env_override(self) -> &'static str {
        match self {
            Self::Ollama => "ALPHACODE_OLLAMA_URL",
            Self::LmStudio => "ALPHACODE_LM_STUDIO_URL",
            Self::LlamaCpp => "ALPHACODE_LLAMA_CPP_URL",
        }
    }
    pub fn all() -> [Self; 3] {
        [Self::Ollama, Self::LmStudio, Self::LlamaCpp]
    }
    /// Path that lists models on this runtime.
    pub fn models_path(self) -> &'static str {
        match self {
            Self::Ollama => "/api/tags",
            Self::LmStudio | Self::LlamaCpp => "/v1/models",
        }
    }
    /// OpenAI-compatible base a chat request should target.
    pub fn chat_base_url(self, base: &str) -> String {
        format!("{}/v1", base.trim_end_matches('/'))
    }
}

/// Resolve a runtime's base URL from the environment. `None` = disabled.
pub fn resolve_base_url(
    runtime: LocalRuntime,
    env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    match env(runtime.env_override()) {
        Some(value) => {
            let value = value.trim().trim_end_matches('/').to_string();
            if value.is_empty() || value.eq_ignore_ascii_case("off") {
                None
            } else {
                Some(value)
            }
        }
        None => Some(runtime.default_base_url().to_string()),
    }
}

fn is_loopback_url(url: &str) -> bool {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or(url)
        .split(['/', ':'])
        .next()
        .unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

#[derive(Debug, Deserialize)]
struct OllamaTags {
    #[serde(default)]
    models: Vec<OllamaModel>,
}
#[derive(Debug, Deserialize)]
struct OllamaModel {
    name: String,
    #[serde(default)]
    details: OllamaDetails,
}
#[derive(Debug, Default, Deserialize)]
struct OllamaDetails {
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    parameter_size: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiModelList {
    #[serde(default)]
    data: Vec<OpenAiModel>,
}
#[derive(Debug, Deserialize)]
struct OpenAiModel {
    id: String,
    #[serde(default)]
    max_context_length: Option<u64>,
    #[serde(default)]
    context_length: Option<u64>,
}

/// Vision-capable local families, by id substring. Local runtimes rarely
/// publish modalities, so this is a hint, not a promise: it only ever
/// *adds* a badge for families whose published builds are multimodal.
fn local_vision_hint(model_id: &str) -> bool {
    let id = model_id.to_ascii_lowercase();
    [
        "llava",
        "vision",
        "minicpm-v",
        "moondream",
        "qwen2-vl",
        "qwen2.5-vl",
        "gemma3",
        "pixtral",
    ]
    .iter()
    .any(|hint| id.contains(hint))
}

fn local_capabilities(model_id: &str, context_window: Option<u64>) -> ModelCapabilities {
    ModelCapabilities {
        vision: local_vision_hint(model_id),
        // Local chat templates vary; claiming tool support we cannot prove
        // makes the router pick a model that then drops tool calls.
        tool_calling: false,
        context_window,
        input_cost_per_mtok: Some(0.0),
        output_cost_per_mtok: Some(0.0),
        ..ModelCapabilities::default()
    }
}

pub fn parse_ollama_tags(bytes: &[u8]) -> Result<Vec<CatalogModel>, String> {
    let parsed: OllamaTags =
        serde_json::from_slice(bytes).map_err(|e| format!("ollama tags parse failed: {e}"))?;
    Ok(parsed
        .models
        .into_iter()
        .filter(|m| !m.name.trim().is_empty())
        .map(|m| CatalogModel {
            provider_id: LocalRuntime::Ollama.provider_id().to_string(),
            provider_name: LocalRuntime::Ollama.display_name().to_string(),
            display_name: match &m.details.parameter_size {
                Some(size) => format!("{} ({size})", m.name),
                None => m.name.clone(),
            },
            capabilities: local_capabilities(&m.name, None),
            model_id: m.name,
            family: m.details.family,
            local: true,
        })
        .collect())
}

pub fn parse_openai_model_list(
    runtime: LocalRuntime,
    bytes: &[u8],
) -> Result<Vec<CatalogModel>, String> {
    let parsed: OpenAiModelList =
        serde_json::from_slice(bytes).map_err(|e| format!("model list parse failed: {e}"))?;
    Ok(parsed
        .data
        .into_iter()
        .filter(|m| !m.id.trim().is_empty())
        .map(|m| CatalogModel {
            provider_id: runtime.provider_id().to_string(),
            provider_name: runtime.display_name().to_string(),
            display_name: m.id.clone(),
            capabilities: local_capabilities(
                &m.id,
                m.max_context_length.or(m.context_length).filter(|v| *v > 0),
            ),
            model_id: m.id,
            family: None,
            local: true,
        })
        .collect())
}

/// Probe one runtime. `Ok(vec![])` covers "not running" — discovery must
/// never surface connection-refused as a user-facing error.
pub fn probe_runtime(
    runtime: LocalRuntime,
    base_url: &str,
    timeout: Duration,
) -> Vec<CatalogModel> {
    let url = format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        runtime.models_path()
    );
    let client = match reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
    {
        Ok(client) => client,
        Err(_) => return Vec::new(),
    };
    let Ok(response) = client.get(&url).send() else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(bytes) = response.bytes() else {
        return Vec::new();
    };
    let parsed = match runtime {
        LocalRuntime::Ollama => parse_ollama_tags(&bytes),
        _ => parse_openai_model_list(runtime, &bytes),
    };
    parsed.unwrap_or_default()
}

/// Discover every enabled local runtime in parallel-ish sequence with a
/// tight per-probe budget (loopback refusal is immediate; the timeout only
/// bounds a hung runtime).
pub fn discover_local_models(env: impl Fn(&str) -> Option<String>) -> Vec<CatalogModel> {
    let mut models = Vec::new();
    for runtime in LocalRuntime::all() {
        let Some(base) = resolve_base_url(runtime, &env) else {
            continue;
        };
        // Default endpoints are loopback by construction; an explicit
        // non-loopback override is the user's stated intent and is honored.
        let _ = is_loopback_url(&base);
        models.extend(probe_runtime(runtime, &base, Duration::from_millis(600)));
    }
    models.sort_by(|a, b| a.route_key().cmp(&b.route_key()));
    models.dedup_by(|a, b| a.route_key() == b.route_key());
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ollama_tags() {
        let models = parse_ollama_tags(
            br#"{"models":[{"name":"llama3.1:8b","details":{"family":"llama","parameter_size":"8B"}},{"name":"llava:13b","details":{}}]}"#,
        )
        .unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].display_name, "llama3.1:8b (8B)");
        assert!(models[0].local);
        assert!(!models[0].capabilities.vision);
        assert!(models[1].capabilities.vision);
        assert_eq!(models[0].capabilities.input_cost_per_mtok, Some(0.0));
    }

    #[test]
    fn parses_openai_style_lists_with_context() {
        let models = parse_openai_model_list(
            LocalRuntime::LmStudio,
            br#"{"data":[{"id":"qwen2.5-coder-32b","max_context_length":131072}]}"#,
        )
        .unwrap();
        assert_eq!(models[0].provider_id, "lm-studio");
        assert_eq!(models[0].capabilities.context_window, Some(131072));
    }

    #[test]
    fn env_override_can_disable_or_repoint() {
        let off = resolve_base_url(LocalRuntime::Ollama, |_| Some("off".into()));
        assert_eq!(off, None);
        let custom = resolve_base_url(LocalRuntime::Ollama, |_| {
            Some("http://192.168.1.5:11434/".into())
        });
        assert_eq!(custom.as_deref(), Some("http://192.168.1.5:11434"));
        let default = resolve_base_url(LocalRuntime::LlamaCpp, |_| None);
        assert_eq!(default.as_deref(), Some("http://127.0.0.1:8080"));
    }

    #[test]
    fn garbage_lists_are_errors_not_panics() {
        assert!(parse_ollama_tags(b"{}").is_ok());
        assert!(parse_ollama_tags(b"nope").is_err());
        assert!(parse_openai_model_list(LocalRuntime::LlamaCpp, b"[]").is_err());
    }
}
