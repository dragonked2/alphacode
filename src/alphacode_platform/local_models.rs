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
        text_output: true,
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
    let client = match reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
    {
        Ok(client) => client,
        Err(_) => return Vec::new(),
    };
    probe_runtime_with_client(&client, runtime, base_url)
}

fn probe_runtime_with_client(
    client: &reqwest::blocking::Client,
    runtime: LocalRuntime,
    base_url: &str,
) -> Vec<CatalogModel> {
    let url = format!(
        "{}{}",
        base_url.trim_end_matches('/'),
        runtime.models_path()
    );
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

/// Discover every enabled local runtime concurrently with a tight
/// per-probe budget (loopback refusal is immediate; the timeout only
/// bounds a hung runtime).
///
/// The probes run in parallel on scoped threads sharing one blocking
/// client: `doctor` calls this on the startup path the perf gates
/// measure, and the previous sequential form paid three client builds
/// (each spawns a runtime and loads TLS roots) plus up to three stacked
/// 600 ms timeouts when a runtime hung. Concurrent probes bound the
/// whole discovery by a single timeout, and the sort/dedup below keeps
/// the result order identical to the sequential form.
pub fn discover_local_models(env: impl Fn(&str) -> Option<String>) -> Vec<CatalogModel> {
    let targets: Vec<(LocalRuntime, String)> = LocalRuntime::all()
        .into_iter()
        .filter_map(|runtime| {
            let base = resolve_base_url(runtime, &env)?;
            // Default endpoints are loopback by construction; an explicit
            // non-loopback override is the user's stated intent and is honored.
            let _ = is_loopback_url(&base);
            Some((runtime, base))
        })
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(600))
        .build()
    {
        Ok(client) => client,
        Err(_) => return Vec::new(),
    };
    let mut models = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = targets
            .iter()
            .map(|(runtime, base)| {
                let client = &client;
                scope.spawn(move || probe_runtime_with_client(client, *runtime, base))
            })
            .collect();
        for handle in handles {
            // A panicked probe is "not running", same as a refused
            // connection: discovery never surfaces probe failures.
            if let Ok(found) = handle.join() {
                models.extend(found);
            }
        }
    });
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
    fn discover_with_every_runtime_disabled_is_empty() {
        // The all-off path must not build a client or probe anything:
        // doctor runs discovery on the measured startup path.
        let models = discover_local_models(|_| Some("off".into()));
        assert!(models.is_empty());
    }

    #[test]
    fn garbage_lists_are_errors_not_panics() {
        assert!(parse_ollama_tags(b"{}").is_ok());
        assert!(parse_ollama_tags(b"nope").is_err());
        // An empty but well-formed model list is not garbage.
        assert!(parse_openai_model_list(LocalRuntime::LlamaCpp, b"[]").is_ok());
        assert!(parse_openai_model_list(LocalRuntime::LlamaCpp, b"nope").is_err());
    }
}
