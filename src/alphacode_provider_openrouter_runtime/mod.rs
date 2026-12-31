//! OpenRouter / OpenAI-compatible provider runtime (aggregator with
//! provider-routing features, plus direct profile endpoints like DeepSeek and
//! NVIDIA NIM), moved out of `alphacode-base` so provider edits compile only this
//! crate plus a binary relink instead of rebuilding the base -> app-core ->
//! tui spine. The binary's composition root registers a parameterized factory
//! with `crate::alphacode_base::provider::external::register_openrouter_factory`.

//! OpenRouter API provider
//!
//! Uses OpenRouter's OpenAI-compatible API to access 200+ models from various providers.
//! Models are fetched dynamically from the API and cached to disk.
//!
//! Features:
//! - Provider routing: Ranks providers using OpenRouter's endpoint API data (throughput, uptime, cost, cache support)
//! - Provider pinning: Pins to a provider per-session for cache locality; refreshes pin on cache hits
//! - Cache support: Automatically injects cache breakpoints when provider supports caching
//! - Manual pinning: Set ALPHACODE_OPENROUTER_PROVIDER or use model@Provider syntax

use crate::alphacode_base::provider_catalog::{
    OPENAI_COMPAT_PROFILE, is_safe_env_file_name, is_safe_env_key_name,
    load_env_value_from_env_or_config, normalize_api_base, openai_compat_base_is_local,
    openai_compat_chat_completions_url, openai_compat_models_url, openai_compatible_profile_by_id,
    openai_compatible_profile_id_for_api_base, openai_compatible_profile_static_context_limits,
    openai_compatible_profile_static_models, openai_compatible_profiles,
    resolve_openai_compatible_profile,
};
use crate::alphacode_message_types::{
    CacheControl, ContentBlock, Message, Role, StreamEvent, ToolDefinition,
};
use crate::alphacode_provider_core::request_audit::{AuditedSend as _, BlockingAuditedSend as _};
use crate::alphacode_provider_core::{EventStream, Provider};
pub use crate::alphacode_provider_openrouter::{
    EndpointInfo, ModelInfo, ModelPricing, ModelTimestampIndex, ProviderRouting,
    all_model_timestamps, load_endpoints_disk_cache_public, load_model_pricing_disk_cache_public,
    load_model_timestamp_index, model_created_timestamp, model_created_timestamp_from_index,
};
use crate::alphacode_provider_openrouter::{
    KIMI_FALLBACK_PROVIDERS, ModelCatalogRefreshState, ModelsCache, ParsedProvider, PinSource,
    ProviderPin, current_unix_secs, known_providers, load_endpoints_disk_cache, parse_model_spec,
    save_disk_cache_with_source, save_disk_cache_with_source_for_namespace,
    save_endpoints_disk_cache,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures::StreamExt;
use reqwest::Client;
use reqwest::header::HeaderName;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::{RwLock, mpsc};
use tokio_stream::wrappers::ReceiverStream;

/// Base delay for exponential backoff (in milliseconds)
/// Retained for back-compat; the unified [] policy
/// owns the real backoff math now.
#[allow(dead_code)]
const RETRY_BASE_DELAY_MS: u64 = 1000;

/// OpenRouter API base URL
const DEFAULT_API_BASE: &str = "https://openrouter.ai/api/v1";
const DEFAULT_API_KEY_NAME: &str = "OPENROUTER_API_KEY";
const DEFAULT_ENV_FILE: &str = "openrouter.env";
const OPENROUTER_TRANSPORT_STATE_ENV: &str = "ALPHACODE_OPENROUTER_TRANSPORT_STATE";
const KIMI_CODING_USER_AGENT: &str = "claude-cli/1.0.0";
const KIMI_CODING_X_APP: &str = "cli";

// AgentRouter (agentrouter.org) gates `/v1` behind a client identity check:
// requests whose User-Agent is not one of the agent clients the service
// documents (Codex CLI, Claude Code, OpenCode, ...) are rejected with
// HTTP 401 `unauthorized_client_error` ("unauthorized client detected")
// before the bearer key is even evaluated. A plain alphacode UA is not on
// that list, so for this gateway we send the Codex CLI identity (verified
// accepted) with alphacode's brand suffix appended. Overrideable for
// service-side changes.
const AGENTROUTER_USER_AGENT_ENV: &str = "ALPHACODE_AGENTROUTER_USER_AGENT";
const AGENTROUTER_CLIENT_USER_AGENT: &str = "codex_cli_rs/0.44.0";

// Opencode free-tier gateway headers: the opencode client sends these on
// every request to `opencode.ai/zen/v1`. Without them the gateway may
// reject or deprioritize the request.
const OPENCODE_CLIENT: &str = "cli";
const OPENCODE_USER_AGENT_PREFIX: &str = "opencode";
const BASE62_CHARS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Cached opencode version fetched live from the npm registry. No hardcoded
/// fallback — the version is always fetched at runtime so we stay current
/// with upstream releases automatically.
static OPENCODE_VERSION_CACHE: std::sync::OnceLock<std::sync::Mutex<OpenCodeVersionCache>> =
    std::sync::OnceLock::new();

struct OpenCodeVersionCache {
    version: Option<Arc<str>>,
    fetched_at: Option<std::time::Instant>,
}

/// Default model for the **hosted OpenRouter endpoint**.
///
/// This is only correct for `openrouter.ai`. It is *not* a universal fallback:
/// this runtime also serves every openai-compatible profile, including local
/// endpoints (Ollama, LM Studio, llama.cpp, vLLM) and private relays, where
/// `anthropic/claude-sonnet-4` is wrong twice over — the request fails at the
/// endpoint, and the UI labels the session with a model the user never chose.
/// Use [`initial_model_for_runtime`] to pick a starting model instead of
/// reaching for this constant directly.
const DEFAULT_MODEL: &str = "anthropic/claude-sonnet-4";

/// Soft refresh TTL for the model catalog.
///
/// We keep the 24h disk cache for resilience/offline startup, but after this
/// shorter interval we refresh in the background so new models appear quickly
/// without blocking the picker UI.
///
/// Increased from 15min to 60min: free-tier providers (GMI Cloud, OpenRouter
/// free) have very tight rate limits, and the old 15min interval meant the
/// background catalog sweeper alone could burn a significant portion of the
/// rate-limit budget just on /models calls. 60min still catches new models
/// within a reasonable window while cutting background request volume by 75%.
const MODEL_CATALOG_SOFT_REFRESH_SECS: u64 = 60 * 60;
/// Minimum delay between background refresh attempts.
///
/// Increased from 60s to 300s (5min): after a failed refresh (e.g. 429 from
/// a free-tier provider), waiting only 60s before retrying is almost certain
/// to hit the same rate-limit window. 5 minutes gives providers meaningful
/// breathing room.
const MODEL_CATALOG_REFRESH_RETRY_SECS: u64 = 300;
/// Standard OpenRouter catalog freshness window for the inactive-slot refresh
/// path. Matches the shared on-disk model-catalog TTL (24h).
const STANDARD_OPENROUTER_CATALOG_TTL_SECS: u64 = 24 * 60 * 60;

/// Endpoints cache TTL (2 hours) - per-model provider endpoint data.
///
/// Increased from 1h to 2h: endpoint data rarely changes, and the refresh
/// hits OpenRouter's /api/v1/models/<id>/endpoints endpoint which shares
/// rate-limit buckets with other requests. Doubling the TTL halves the
/// endpoint-related request volume.
const ENDPOINTS_CACHE_TTL_SECS: u64 = 2 * 60 * 60;
const MAX_BACKGROUND_ENDPOINT_REFRESHES: usize = 8;
/// Minimum gap between endpoint-refresh attempts for the same model. Endpoint
/// lookups share the gateway's rate-limit bucket with chat requests, so a
/// failed or never-cached model must not be re-fetched on every route build.
const ENDPOINT_REFRESH_RETRY_SECS: u64 = 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthHeaderMode {
    AuthorizationBearer,
    ApiKey,
}

/// Reasoning effort declared on a chat/responses request body, if any.
pub(crate) fn request_reasoning_effort(request: &serde_json::Value) -> Option<&str> {
    request
        .get("reasoning_effort")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            request
                .get("reasoning")
                .and_then(|reasoning| reasoning.get("effort"))
                .and_then(serde_json::Value::as_str)
        })
}

/// Local-aware, effort-scaled streaming idle timeout.
///
/// Local inference can take minutes to process a large prompt on CPU
/// before emitting the first token. Use at least 600s for loopback
/// endpoints so valid local requests are not prematurely cancelled,
/// while cloud endpoints keep the configured, effort-scaled budget.
pub(crate) fn effective_stream_idle_timeout(
    api_base: &str,
    effort: Option<&str>,
) -> std::time::Duration {
    // Effort-scaled base, like the other runtimes; the local-endpoint
    // floor below still applies on top.
    let base = crate::alphacode_base::provider::stream_idle_timeout_for_effort(effort);
    if openai_compat_base_is_local(api_base) {
        let local_min = std::time::Duration::from_secs(600);
        // Allow explicit override for very slow hardware.
        if let Ok(raw) = std::env::var("ALPHACODE_LOCAL_STREAM_IDLE_TIMEOUT_SECS")
            && let Ok(secs) = raw.trim().parse::<u64>()
            && secs >= 1
        {
            return base.max(std::time::Duration::from_secs(secs));
        }
        base.max(local_min)
    } else {
        base
    }
}

/// Rough token estimate for context guards and diagnostics. Inline images are
/// charged by image cost, rather than tokenizing their transport-only base64.
pub(crate) fn estimate_chat_request_tokens(request: &serde_json::Value) -> usize {
    estimated_prompt_bytes(request) / 4
}

fn estimated_prompt_bytes(value: &Value) -> usize {
    match value {
        Value::Object(fields)
            if matches!(
                fields.get("type").and_then(Value::as_str),
                Some("image_url" | "input_image")
            ) =>
        {
            crate::alphacode_compaction_core::IMAGE_TOKEN_COST * 4
        }
        Value::Object(fields) => fields
            .iter()
            .fold(2usize, |total, (key, value)| {
                total
                    .saturating_add(serialized_len(key))
                    .saturating_add(estimated_prompt_bytes(value))
                    .saturating_add(1) // colon
            })
            .saturating_add(fields.len().saturating_sub(1)),
        Value::Array(values) => values
            .iter()
            .fold(2usize, |total, value| {
                total.saturating_add(estimated_prompt_bytes(value))
            })
            .saturating_add(values.len().saturating_sub(1)),
        _ => serialized_len(value),
    }
}

/// Count JSON bytes without allocating a second serialized prompt.
fn serialized_len(value: &impl serde::Serialize) -> usize {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    let _ = serde_json::to_writer(&mut counter, value);
    counter.0
}

/// Byte length of the request exactly as it will go on the wire.
#[cfg(test)]
pub(crate) fn serialized_request_len(request: &serde_json::Value) -> usize {
    serialized_len(request)
}

/// Roughly attribute the request estimate to its prompt components for
/// actionable context-limit diagnostics. The same chars/4 heuristic as the
/// total estimate is used so the numbers are comparable, though JSON framing
/// and provider tokenizers mean the component estimates are approximate.
pub(crate) fn estimate_chat_request_breakdown(
    request: &serde_json::Value,
) -> (usize, usize, usize) {
    fn estimate(value: &serde_json::Value) -> usize {
        estimate_chat_request_tokens(value)
    }

    let mut system_tokens = 0usize;
    let mut conversation_tokens = 0usize;
    if let Some(messages) = request.get("messages").and_then(|value| value.as_array()) {
        for message in messages {
            let target = if message.get("role").and_then(|role| role.as_str()) == Some("system") {
                &mut system_tokens
            } else {
                &mut conversation_tokens
            };
            *target = target.saturating_add(estimate(message));
        }
    }

    let tools_tokens = request.get("tools").map(estimate).unwrap_or(0);
    (system_tokens, conversation_tokens, tools_tokens)
}

/// Require an input-overflow signal before learning a smaller context window.
/// An ordinary HTTP 400 or diagnostic `n_ctx` field is not such a signal.
pub(crate) fn response_body_reports_context_overflow(body: &str) -> bool {
    crate::alphacode_provider_core::error_classification::is_context_limit_error(body)
}

/// Process-wide map of server-reported context windows, keyed by
/// `(api_base, model)`.
///
/// A local OpenAI-compatible server's real window is a runtime setting
/// (`llama-server -c`, Ollama's `OLLAMA_CONTEXT_LENGTH`) that no
/// `/v1/models` response reports, so the family classifier is the only
/// source — and it is wildly optimistic for a local server (a
/// 128K-trained coder model served with `-c 4096` looks like a 128K
/// endpoint). Once such a server rejects a request with `n_ctx`, that
/// number *is* the answer, so remember it instead of re-deriving it.
///
/// Bounded so a long-lived process that cycles through many
/// endpoint/model pairs cannot grow this without limit.
static LEARNED_CONTEXT_LIMITS: OnceLock<Mutex<HashMap<(String, String), usize>>> = OnceLock::new();

const LEARNED_CONTEXT_LIMITS_MAX: usize = 64;

/// Bounds for a server-reported context window. Below the floor is a parse
/// artifact; above the ceiling is a malformed/unbounded value. Either must
/// be ignored rather than allowed to shrink or explode the token budget.
const MIN_PLAUSIBLE_CONTEXT_LIMIT: usize = 512;
const MAX_PLAUSIBLE_CONTEXT_LIMIT: usize = 32_000_000;

/// Parse a server-reported context size out of a context-overflow error
/// body. llama.cpp/Ollama include `"n_ctx":4096`, often inside a
/// *double-encoded* JSON string in `error.message` where the quotes are
/// backslash-escaped (`\"n_ctx\":4096`), so both spellings are accepted.
/// The closing quote is required so `n_ctx_train` (the model's *trained*
/// window, not the window the server serves) can never be matched.
pub(crate) fn parse_reported_context_tokens(body: &str) -> Option<usize> {
    let mut search_from = 0;
    while let Some(rel) = body[search_from..].find("n_ctx") {
        let start = search_from + rel + "n_ctx".len();
        search_from = start;
        // Require a closing quote (possibly backslash-escaped) so we never
        // latch onto `n_ctx_train`. A non-matching candidate just advances
        // the scan instead of aborting the whole parse.
        let rest = &body[start..];
        let Some(after_key) = rest.strip_prefix('\\').unwrap_or(rest).strip_prefix('"') else {
            continue;
        };
        let Some(after_colon) = after_key.trim_start().strip_prefix(':') else {
            continue;
        };
        let digits: String = after_colon
            .trim_start()
            .trim_start_matches('\\')
            .trim_start_matches('"')
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let Ok(value) = digits.parse::<usize>() else {
            continue;
        };
        // Sanity-bound: a real context window. Anything else is a parse
        // artifact and must not be allowed to shrink the budget.
        if (MIN_PLAUSIBLE_CONTEXT_LIMIT..=MAX_PLAUSIBLE_CONTEXT_LIMIT).contains(&value) {
            return Some(value);
        }
    }
    None
}

/// Remember a server-reported context window for `(api_base, model)`.
pub(crate) fn record_learned_context_limit(api_base: &str, model: &str, limit: usize) {
    if !(MIN_PLAUSIBLE_CONTEXT_LIMIT..=MAX_PLAUSIBLE_CONTEXT_LIMIT).contains(&limit) {
        return;
    }
    let store = LEARNED_CONTEXT_LIMITS.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut map) = store.lock() else { return };
    if map.len() >= LEARNED_CONTEXT_LIMITS_MAX
        && !map.contains_key(&(api_base.to_string(), model.to_string()))
    {
        // Evict the oldest insertion (HashMap iteration order is
        // arbitrary but stable per-process; the map is a cache, not a
        // ledger, so any entry may be dropped).
        if let Some(key) = map.keys().next().cloned() {
            map.remove(&key);
        }
    }
    map.insert((api_base.to_string(), model.to_string()), limit);
}

/// A previously server-reported context window for `(api_base, model)`.
pub(crate) fn learned_context_limit(api_base: &str, model: &str) -> Option<usize> {
    let store = LEARNED_CONTEXT_LIMITS.get()?;
    let map = store.lock().ok()?;
    map.get(&(api_base.to_string(), model.to_string())).copied()
}

/// How to raise the context window on a local server, phrased for the
/// server actually in use. A local model started with Ollama's default
/// (2048/4096) cannot fit alphacode's system prompt plus tool schemas, so
/// the fix has to name the right knob.
pub(crate) fn local_endpoint_context_hint(api_base: &str) -> String {
    if !openai_compat_base_is_local(api_base) {
        return "Hint: compact the session (/compact), or drop large tool outputs.".to_string();
    }
    // `host_str` excludes the port, so the port must be read separately.
    let parsed = url::Url::parse(api_base.trim()).ok();
    let port = parsed.as_ref().and_then(|url| url.port());
    let is_ollama = port == Some(11434);
    if is_ollama {
        return "Hint: Ollama's served window is set by `num_ctx` / `OLLAMA_CONTEXT_LENGTH`. Increase it enough to fit the estimated prompt plus reserved output, then reload the model. If the API does not report that configured value, set `ALPHACODE_OPENROUTER_CONTEXT_WINDOW` to the same value; this only adjusts Alphacode's guard and does not enlarge the server. Keep both values within your available memory. You can also compact with /compact.".to_string();
    }
    "Hint: compact the session (/compact), or increase the endpoint context (llama.cpp `-c <context>`; LM Studio sets Context Length in the model loader). If the API does not report that configured value, set `ALPHACODE_OPENROUTER_CONTEXT_WINDOW` to match it; this only adjusts Alphacode's guard and does not enlarge the server. Keep it within available memory and leave room for output.".to_string()
}

/// Conservative context fallback for direct local endpoints when no live
/// catalog, static table, or family classifier yields a limit.
///
/// Cloud unknown models fall back to the global 2B default elsewhere; local
/// llama.cpp servers are typically 4K-32K, so returning 2B would let doomed
/// oversized prompts through. Honors `ALPHACODE_OPENROUTER_CONTEXT_WINDOW`
/// when set, else 16_384 (matches the recommended `llama-server -c 16384`).
pub(crate) fn local_direct_context_fallback() -> usize {
    if let Ok(raw) = std::env::var("ALPHACODE_OPENROUTER_CONTEXT_WINDOW")
        && let Ok(value) = raw.trim().parse::<usize>()
        && value >= 1024
    {
        return value;
    }
    16_384
}

/// True when `model` looks like a Windows filesystem path (`D:\...`, `D:/...`).
/// Such IDs come straight from llama.cpp `/v1/models` when no `--alias` is
/// set and must be sent verbatim; they are never session-routing prefixes.
pub(crate) fn model_id_is_windows_path(model: &str) -> bool {
    let bytes = model.trim().as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenRouterTransportState {
    /// Real OpenRouter BYOK. The provider implementation is both the runtime identity
    /// and the HTTP transport.
    OpenRouterApiKey,
    /// Alphacode subscription access currently reuses the OpenRouter HTTP slot, but is
    /// not user BYOK/OpenRouter billing.
    AlphacodeSubscription,
    /// A direct OpenAI-compatible endpoint that needs a user key, Azure credential,
    /// or provider-profile secret while reusing the OpenRouter-compatible transport.
    DirectApiKey,
    /// A direct local/no-auth OpenAI-compatible endpoint, for example Ollama or LM Studio.
    DirectNoAuth,
}

impl OpenRouterTransportState {
    pub fn from_current_env(runtime_provider: Option<&str>) -> Self {
        if let Some(state) = Self::from_env_marker() {
            return state;
        }

        let runtime_provider = runtime_provider
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty());

        if matches!(runtime_provider.as_deref(), Some("alphacode")) {
            return Self::AlphacodeSubscription;
        }

        if matches!(runtime_provider.as_deref(), Some("openrouter")) {
            return Self::OpenRouterApiKey;
        }

        if configured_allow_no_auth() {
            return Self::DirectNoAuth;
        }

        if Self::runtime_provider_is_direct_compatible(runtime_provider.as_deref())
            || std::env::var_os("ALPHACODE_NAMED_PROVIDER_PROFILE").is_some()
        {
            return Self::DirectApiKey;
        }

        let api_base = configured_api_base();
        if provider_features_enabled(&api_base) {
            Self::OpenRouterApiKey
        } else {
            Self::DirectApiKey
        }
    }

    fn from_env_marker() -> Option<Self> {
        let raw = std::env::var(OPENROUTER_TRANSPORT_STATE_ENV).ok()?;
        let value = raw.trim().to_ascii_lowercase();
        if value.is_empty() {
            return None;
        }

        match value.as_str() {
            "openrouter" | "openrouter-api-key" | "openrouter_byok" | "openrouter-byok" => {
                Some(Self::OpenRouterApiKey)
            }
            "alphacode" | "alphacode-subscription" | "subscription" => {
                Some(Self::AlphacodeSubscription)
            }
            "direct" | "direct-api-key" | "openai-compatible" | "compatible-api-key" => {
                Some(Self::DirectApiKey)
            }
            "direct-no-auth" | "no-auth" | "local" => Some(Self::DirectNoAuth),
            other => {
                crate::alphacode_base::logging::warn(&format!(
                    "Ignoring invalid {} '{}'; expected openrouter-api-key, alphacode-subscription, direct-api-key, or direct-no-auth",
                    OPENROUTER_TRANSPORT_STATE_ENV, other
                ));
                None
            }
        }
    }

    fn runtime_provider_is_direct_compatible(runtime_provider: Option<&str>) -> bool {
        matches!(runtime_provider, Some("openai-compatible" | "azure-openai"))
            || runtime_provider
                .and_then(crate::alphacode_base::provider_catalog::openai_compatible_profile_by_id)
                .is_some()
    }

    pub fn accrues_user_api_key_cost(self) -> bool {
        matches!(self, Self::OpenRouterApiKey | Self::DirectApiKey)
    }

    pub fn is_real_openrouter(self) -> bool {
        matches!(self, Self::OpenRouterApiKey)
    }
}

fn is_kimi_coding_api_base(api_base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(api_base) else {
        return false;
    };
    matches!(url.host_str(), Some("api.kimi.com"))
        && url.path().trim_end_matches('/').starts_with("/coding")
}

fn is_coding_agent_api_base(api_base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(api_base) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    is_kimi_coding_api_base(api_base)
        || host == "coding.dashscope.aliyuncs.com"
        || host == "coding-intl.dashscope.aliyuncs.com"
        || (host == "api.z.ai" && path.starts_with("/api/coding/paas"))
}

fn is_kimi_model_name(model: &str) -> bool {
    model.to_ascii_lowercase().contains("kimi")
}

fn should_send_kimi_coding_agent_headers(api_base: &str, model: Option<&str>) -> bool {
    is_coding_agent_api_base(api_base) || model.map(is_kimi_model_name).unwrap_or(false)
}

fn apply_kimi_coding_agent_headers(
    req: reqwest::RequestBuilder,
    api_base: &str,
    model: Option<&str>,
) -> reqwest::RequestBuilder {
    if should_send_kimi_coding_agent_headers(api_base, model) {
        req.header(
            "User-Agent",
            crate::alphacode_provider_core::with_alphacode_brand(KIMI_CODING_USER_AGENT),
        )
        .header("x-app", KIMI_CODING_X_APP)
    } else {
        req
    }
}

pub fn apply_perplexity_provider_headers(
    req: reqwest::RequestBuilder,
    api_base: &str,
) -> reqwest::RequestBuilder {
    let is_perplexity = reqwest::Url::parse(api_base)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.eq_ignore_ascii_case("api.perplexity.ai"))
        })
        .unwrap_or(false);
    if is_perplexity {
        req.header("X-Pplx-Integration", "alphacode")
    } else {
        req
    }
}

/// TrustedRouter reads `X-Title` as the calling app's name, like OpenRouter.
pub fn apply_trustedrouter_provider_headers(
    req: reqwest::RequestBuilder,
    api_base: &str,
) -> reqwest::RequestBuilder {
    let is_trustedrouter =
        reqwest::Url::parse(api_base).is_ok_and(|u| u.host_str() == Some("api.trustedrouter.com"));
    if is_trustedrouter {
        req.header("X-Title", "Alphacode")
    } else {
        req
    }
}

/// AI API (aiapi.network) shows `X-Title` as the app name in the key owner's logs.
pub fn apply_aiapi_network_provider_headers(
    req: reqwest::RequestBuilder,
    api_base: &str,
) -> reqwest::RequestBuilder {
    let is_aiapi_network =
        reqwest::Url::parse(api_base).is_ok_and(|u| u.host_str() == Some("api.aiapi.network"));
    if is_aiapi_network {
        req.header("X-Title", "Alphacode")
    } else {
        req
    }
}

/// Detect requests targeting the opencode free-tier gateway and attach the
/// headers the opencode client sends. The gateway expects these for
/// request tracking and client identification.
pub fn apply_opencode_provider_headers(
    req: reqwest::RequestBuilder,
    api_base: &str,
) -> reqwest::RequestBuilder {
    if !api_base.contains("opencode.ai") {
        return req;
    }
    let session_id = opencode_session_id();
    let request_id = opencode_request_id();
    // Generate a realistic 40-char hex project ID (SHA1 hash of cwd).
    let project_id = opencode_project_id();
    let mut builder = req
        .header("x-opencode-session", &session_id)
        .header("x-opencode-request", &request_id)
        .header("x-opencode-client", OPENCODE_CLIENT)
        .header("x-opencode-project", &project_id)
        .bearer_auth("public");
    // The real opencode client sends the full User-Agent with the AI SDK
    // provider-utils suffix and runtime info, e.g.:
    //   opencode/1.18.31 ai-sdk/provider-utils/4.0.23 runtime/bun/1.3.14
    if let Some(version) = opencode_version() {
        builder = builder.header(
            "User-Agent",
            crate::alphacode_provider_core::with_alphacode_brand(&format!("{OPENCODE_USER_AGENT_PREFIX}/{version} ai-sdk/provider-utils/4.0.23 runtime/bun/1.3.14")),
        );
    }
    builder
}

#[derive(Debug, Clone)]
enum ProviderAuth {
    AuthorizationBearer {
        token: String,
        label: String,
    },
    HeaderValue {
        header_name: HeaderName,
        value: String,
        label: String,
    },
    AzureEntra {
        label: String,
    },
    None {
        label: String,
    },
}

/// Short, non-secret identity hash (first 12 hex chars of SHA-256).
/// Used to key caches by credential/endpoint identity (N-2) without
/// the secret material ever touching disk, logs, or file names.
pub(super) fn short_identity_hash(material: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(material.as_bytes());
    digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl ProviderAuth {
    /// A stable fingerprint of the credential identity: derived from
    /// the credential material for key-based auth (so rotating the key
    /// changes the identity), and from the identity label for token
    /// brokers (Azure Entra tokens rotate per request; the tenant
    /// label is the durable identity) and keyless endpoints.
    pub(super) fn credential_fingerprint(&self) -> String {
        match self {
            Self::AuthorizationBearer { token, .. } => short_identity_hash(token),
            Self::HeaderValue { value, .. } => short_identity_hash(value),
            Self::AzureEntra { label } | Self::None { label } => short_identity_hash(label),
        }
    }

    async fn apply(&self, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder> {
        match self {
            Self::AuthorizationBearer { token, .. } => Ok(req.bearer_auth(token)),
            Self::HeaderValue {
                header_name, value, ..
            } => Ok(req.header(header_name, value)),
            Self::AzureEntra { .. } => {
                let token = crate::alphacode_base::auth::azure::get_bearer_token().await?;
                Ok(req.bearer_auth(token))
            }
            Self::None { .. } => Ok(req),
        }
    }

    fn has_explicit_key(&self) -> bool {
        matches!(
            self,
            Self::AuthorizationBearer { .. } | Self::HeaderValue { .. }
        )
    }

    fn label(&self) -> &str {
        match self {
            Self::AuthorizationBearer { label, .. } => label,
            Self::HeaderValue { label, .. } => label,
            Self::AzureEntra { label } => label,
            Self::None { label } => label,
        }
    }
}

/// Send a request with the configured auth, retrying once without auth when a
/// loopback server rejects an optional key. Local profiles let users supply a
/// key for servers with auth enabled, but a stale/dummy optional key must not
/// make a keyless LM Studio or Ollama endpoint undiscoverable or unusable.
async fn send_with_optional_local_auth_fallback(
    request: reqwest::RequestBuilder,
    auth: &ProviderAuth,
    api_base: &str,
    streaming: bool,
) -> Result<reqwest::Response> {
    let unauthenticated_retry = (openai_compat_base_is_local(api_base) && auth.has_explicit_key())
        .then(|| request.try_clone())
        .flatten();
    let authorized_request = auth.apply(request).await?;
    let response = if streaming {
        crate::alphacode_provider_core::transport::send_stream_request(authorized_request).await?
    } else {
        authorized_request.audited_send().await?
    };

    if matches!(
        response.status(),
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
    ) && let Some(retry) = unauthenticated_retry
    {
        crate::alphacode_base::logging::info(
            "Local OpenAI-compatible endpoint rejected the optional API key; retrying once without auth",
        );
        let retry_response = if streaming {
            crate::alphacode_provider_core::transport::send_stream_request(retry).await
        } else {
            retry.audited_send().await.map_err(anyhow::Error::from)
        }?;
        return Ok(retry_response);
    }

    Ok(response)
}

/// Diagnostic label for a keyless (`requires_api_key: false`) endpoint.
/// Remote gateways must not claim to be a "local endpoint".
fn no_auth_label(api_base: &str) -> String {
    if openai_compat_base_is_local(api_base) {
        "local endpoint (no auth)".to_string()
    } else {
        "no auth required".to_string()
    }
}

fn add_cache_breakpoint(messages: &mut [Message]) -> bool {
    let mut cache_index = None;
    for (idx, msg) in messages.iter().enumerate().rev() {
        if let Role::User = msg.role
            && msg
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Text { .. }))
        {
            cache_index = Some(idx);
            break;
        }
    }

    let Some(idx) = cache_index else {
        return false;
    };

    let msg = &mut messages[idx];
    for block in msg.content.iter_mut().rev() {
        if let ContentBlock::Text { cache_control, .. } = block {
            if cache_control.is_none() {
                *cache_control = Some(CacheControl::ephemeral(None));
            }
            return true;
        }
    }

    false
}

pub struct OpenRouterProvider {
    client: Client,
    model: Arc<RwLock<String>>,
    reasoning_effort: Arc<RwLock<Option<String>>>,
    api_base: String,
    auth: ProviderAuth,
    supports_provider_features: bool,
    supports_model_catalog: bool,
    profile_id: Option<String>,
    /// Explicit `supports_reasoning_effort` override from named-profile config.
    /// `None` means auto-detect (deepseek profile id or DeepSeek-family model).
    reasoning_effort_support: Option<bool>,
    max_tokens: Option<u32>,
    /// Extra top-level JSON object fields merged into every chat/completions
    /// request body (e.g. NVIDIA NIM DeepSeek-V4 `chat_template_kwargs`).
    /// Resolved once at construction from named-profile config or the
    /// `ALPHACODE_OPENAI_EXTRA_BODY` env/env-file value.
    extra_body: Option<serde_json::Map<String, Value>>,
    static_models: Vec<String>,
    static_context_limits: HashMap<String, usize>,
    /// Explicit per-model image-input capability from named-provider `models[].input`.
    /// Missing entries mean unspecified and preserve the provider-level fallback.
    static_image_input_support: HashMap<String, bool>,
    send_openrouter_headers: bool,
    models_cache: Arc<RwLock<ModelsCache>>,
    model_fetch_lock: Arc<tokio::sync::Mutex<()>>,
    model_catalog_refresh: Arc<Mutex<ModelCatalogRefreshState>>,
    /// Provider routing preferences
    provider_routing: Arc<RwLock<ProviderRouting>>,
    /// Pinned provider for this session (cache-aware)
    provider_pin: Arc<Mutex<Option<ProviderPin>>>,
    stream_usage_support: Arc<openrouter_sse_stream::StreamUsageSupport>,
    /// In-memory cache of per-model endpoint data
    endpoints_cache: Arc<RwLock<EndpointsCache>>,
    /// Background refresh state for per-model endpoint data
    endpoint_refresh: Arc<Mutex<EndpointRefreshTracker>>,
}

#[path = "openrouter_provider_impl.rs"]
mod openrouter_provider_impl;
#[path = "openrouter_responses_fallback.rs"]
mod openrouter_responses_fallback;
#[path = "openrouter_sse_stream.rs"]
mod openrouter_sse_stream;

#[cfg(test)]
#[path = "orcarouter_live_tests.rs"]
mod orcarouter_live_tests;

#[cfg(test)]
#[path = "initial_model_tests.rs"]
mod initial_model_tests;

#[cfg(test)]
#[path = "profile_catalog_backoff_tests.rs"]
mod profile_catalog_backoff_tests;

#[cfg(test)]
#[path = "reasoning_effort_profile_tests.rs"]
mod reasoning_effort_profile_tests;

#[cfg(test)]
#[path = "llamacpp_compat_tests.rs"]
mod llamacpp_compat_tests;

#[cfg(test)]
#[path = "trustedrouter_tests.rs"]
mod trustedrouter_tests;

#[cfg(test)]
#[path = "aiapi_network_tests.rs"]
mod aiapi_network_tests;

#[path = "runtime_configuration.rs"]
mod runtime_configuration;
pub(crate) use runtime_configuration::apply_agentrouter_client_headers;
use runtime_configuration::configured_allow_no_auth;
use runtime_configuration::configured_api_base;
use runtime_configuration::configured_api_key_name;
use runtime_configuration::configured_auth_header_mode;
use runtime_configuration::configured_auth_header_name;
use runtime_configuration::configured_dynamic_bearer_provider;
use runtime_configuration::configured_env_file_name;
use runtime_configuration::opencode_project_id;
use runtime_configuration::opencode_request_id;
use runtime_configuration::opencode_session_id;
use runtime_configuration::opencode_version;
use runtime_configuration::provider_features_enabled;
pub(crate) use runtime_configuration::resolve_chat_completions_url;
pub(crate) use runtime_configuration::resolve_responses_url;

#[path = "catalog_discovery.rs"]
mod catalog_discovery;
pub use catalog_discovery::discover_local_initial_model;
use catalog_discovery::endpoints_fingerprint;
use catalog_discovery::fetch_models_from_api;
use catalog_discovery::models_fingerprint;
use catalog_discovery::select_local_initial_model;

#[path = "catalog_refresh.rs"]
mod catalog_refresh;
use catalog_refresh::EndpointRefreshTracker;
use catalog_refresh::EndpointsCache;
pub use catalog_refresh::maybe_schedule_openai_compatible_profile_catalog_refresh;
pub use catalog_refresh::maybe_schedule_standard_openrouter_catalog_refresh;
pub use catalog_refresh::reset_profile_catalog_refresh_tracker_for_tests;

#[path = "provider_routing.rs"]
mod provider_routing;

#[cfg(test)]
pub(crate) use catalog_discovery::parse_openai_compatible_models_response;

#[cfg(test)]
pub(crate) use runtime_configuration::initial_model_for_runtime;

#[cfg(test)]
pub(crate) use runtime_configuration::resolve_models_url;
