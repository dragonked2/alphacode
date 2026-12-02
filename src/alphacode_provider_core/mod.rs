pub mod anthropic;
pub mod attempt_tracker;
pub mod auth_mode;
pub mod capability_validation;
pub mod catalog_refresh;
pub mod error_classification;
pub mod failover;
pub mod fallback_pick;
pub mod fingerprint;
pub mod gate;
pub mod health_checks;
pub mod model_id;
pub mod models;
pub mod openai_schema;
pub mod pricing;
pub mod reasoning;
pub mod request_audit;
pub mod request_budget;
pub mod retry;
pub mod retry_after;
pub mod selection;
pub mod tool_description;
pub mod transport;
pub(crate) mod turn_stream;

pub use tool_description::{
    DEFAULT_TOOL_DESCRIPTION_MAX_CHARS, MIN_TOOL_DESCRIPTION_MAX_CHARS, sanitize_tool_description,
    tool_description_max_chars,
};
pub use transport::is_transient_transport_error;

pub use anthropic::{
    ANTHROPIC_OAUTH_BETA_HEADERS, ANTHROPIC_OAUTH_BETA_HEADERS_1M, AnthropicContextMode,
    AnthropicReasoningCaps, anthropic_context_mode, anthropic_effectively_1m,
    anthropic_is_1m_model, anthropic_map_tool_name_for_oauth, anthropic_map_tool_name_from_oauth,
    anthropic_oauth_beta_headers, anthropic_reasoning_caps, anthropic_stainless_arch,
    anthropic_stainless_os, anthropic_strip_1m_suffix,
};
pub use auth_mode::{
    AuthMode, AuthRoute, DualAuthProvider, pinned_mode_for, runtime_env_auth_route,
    runtime_env_pinned_mode,
};
pub use capability_validation::{
    CachedModelCapability, CapabilityCacheSummary, ValidationResult, clear_capability_cache,
    clear_model_capability, get_cached_capability, populate_capability_cache, record_fetch_failure,
    should_refresh_capability, validate_model_context_window,
};
pub use catalog_refresh::{ModelCatalogRefreshSummary, summarize_model_catalog_refresh};
pub use failover::{
    FailoverDecision, ProviderFailoverPrompt, classify_failover_error_message,
    parse_failover_prompt_message,
};
pub use fallback_pick::{
    FallbackPickOptions, error_looks_like_credential_failure, pick_auto_route,
    pick_next_fallback_route, pick_next_fallback_route_with_options,
};
pub use fingerprint::{
    fingerprint_enabled, log_provider_canonical_input, stable_hash_json, stable_hash_str,
};
pub use health_checks::{
    ContextLimitRefreshState, HealthCheckSummary, ModelCapabilityDiff, ModelHealthCheck,
    ModelHealthStatus, clear_capability_diffs, clear_context_limit_refresh_states,
    clear_health_cache, clear_model_health, context_limit_needs_refresh, detect_capability_changes,
    get_context_limit_refresh_state, get_model_health, get_recent_capability_diffs,
    health_check_summary, record_capability_diff, record_context_limit_refresh,
    record_health_check,
};
pub use models::{
    ALL_CLAUDE_MODELS, ALL_OPENAI_MODELS, CHATGPT_WEB_MODEL, DEFAULT_CLAUDE_MODEL,
    DEFAULT_CONTEXT_LIMIT, DEFAULT_OPENAI_MODEL, ModelCapabilities, OPENAI_API_ONLY_PRO_MODELS,
    context_limit_for_model, context_limit_for_model_with_provider,
    context_limit_for_model_with_provider_and_cache, is_listable_model_name,
    is_openai_api_only_pro_model, normalize_copilot_model_name,
    provider_for_model as core_provider_for_model,
    provider_for_model_with_hint as core_provider_for_model_with_hint, provider_key_from_hint,
};
pub use reasoning::{
    DEEPSEEK_SELECTABLE_EFFORTS, OPENAI_SELECTABLE_EFFORTS, OPENROUTER_SELECTABLE_EFFORTS,
    canonical_reasoning_effort, inferred_reasoning_efforts,
};
pub use selection::{
    ActiveProvider, ProviderAvailability, auto_default_provider, cli_provider_arg_for_session_key,
    dedupe_model_routes, explicit_model_provider_prefix, fallback_sequence,
    model_name_for_provider, parse_provider_hint, provider_from_model_key, provider_key,
    provider_label,
};

use crate::alphacode_message_types::{
    ContentBlock, Message, Role, StreamEvent, ToolDefinition, messages_with_dynamic_system_context,
};
use anyhow::Result;
use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// Stream of events from a provider.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>;

/// Error text produced by [`Provider::set_model`]'s trait default.
///
/// Exposed as a constant so callers can tell "the provider rejected this model"
/// apart from "this object has no model surface at all". Those are different
/// problems with different fixes, and conflating them produced a failure message
/// that blamed the provider and then recommended the alias of the very command
/// that had just failed.
pub const MODEL_SWITCH_UNSUPPORTED: &str = "This provider does not support model switching";

/// Provider trait for LLM backends.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Send messages and get a streaming response.
    /// resume_session_id: Optional session ID to resume a previous conversation (provider-specific).
    async fn complete(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream>;

    /// Send messages with split system prompt for better caching.
    async fn complete_split(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        system_static: &str,
        system_dynamic: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let dynamic_messages = messages_with_dynamic_system_context(messages, system_dynamic);
        self.complete(&dynamic_messages, tools, system_static, resume_session_id)
            .await
    }

    /// Get the provider name.
    ///
    /// This is the stable, machine-facing identifier (e.g. `"openrouter"`,
    /// `"claude"`). Several surfaces key billing and routing decisions off this
    /// value, so it must stay constant for a given provider class even when the
    /// underlying runtime is a specific OpenAI-compatible profile. Use
    /// [`Provider::display_name`] for anything shown to the user.
    fn name(&self) -> &str;

    /// Human-facing provider label for the *current runtime selection*.
    ///
    /// Defaults to [`Provider::name`]. Provider orchestrators that multiplex
    /// several backends behind one `name()` (notably the OpenRouter slot, which
    /// also serves direct OpenAI-compatible profiles such as NVIDIA NIM or
    /// DeepSeek) override this so the UI reflects the profile the user actually
    /// selected at runtime instead of a fixed aggregator label.
    fn display_name(&self) -> String {
        self.name().to_string()
    }

    /// Get the model identifier being used.
    fn model(&self) -> String {
        "unknown".to_string()
    }

    /// Human-readable description of the auth method the active provider will
    /// actually use for the next request (e.g. "OAuth" or "API key"), or `None`
    /// when there is no meaningful OAuth-vs-API-key distinction. UI surfaces use
    /// this to report the auth method accurately instead of inferring it from
    /// which credentials happen to be configured.
    fn active_auth_method_label(&self) -> Option<&'static str> {
        self.active_resolved_credential()
            .map(ResolvedCredential::auth_method_label)
    }

    /// The credential the active provider will actually use for the next
    /// request, when the provider supports both OAuth and API-key auth
    /// (currently Anthropic and OpenAI). Returns `None` for providers with no
    /// OAuth-vs-API-key ambiguity.
    ///
    /// This is the authoritative, server-side answer to "subscription or
    /// cost-based billing?". It is computed from the provider's live credential
    /// mode rather than re-derived from credential probes or env strings, so
    /// every surface (header tag, info-widget usage, model-switch line) and
    /// every transport (local or remote) agrees. Remote clients receive the
    /// resolved value over the wire instead of guessing from a provider name.
    fn active_resolved_credential(&self) -> Option<ResolvedCredential> {
        None
    }

    /// The credential the active dual-auth provider (Anthropic / OpenAI) will
    /// use *when the user has explicitly pinned one* (OAuth or API key), without
    /// resolving "auto".
    ///
    /// Unlike [`Provider::active_resolved_credential`], this never touches disk
    /// or env to resolve an auto/default choice: it returns `Some` only for an
    /// explicit in-memory pin and `None` for auto mode (or providers with no
    /// OAuth-vs-API-key ambiguity). UI surfaces that rebuild every frame (the
    /// info widget) use it to reflect an explicit OAuth<->API switch instantly
    /// while leaving the cheap cached heuristic to handle the auto case.
    fn active_explicit_credential(&self) -> Option<ResolvedCredential> {
        None
    }

    /// Whether this provider path can safely receive `ContentBlock::Image` inputs.
    fn supports_image_input(&self) -> bool {
        false
    }

    /// Set the model to use (returns error if model not supported).
    fn set_model(&self, _model: &str) -> Result<()> {
        Err(anyhow::anyhow!(MODEL_SWITCH_UNSUPPORTED))
    }

    /// Select a structured model route.
    ///
    /// Most single-runtime providers can treat this as `set_model(model)`. Provider
    /// orchestrators should override this to activate the exact runtime identified
    /// by [`RouteSelection::runtime_key`] instead of reparsing a lossy model string.
    fn set_route_selection(&self, selection: &RouteSelection) -> Result<()> {
        self.set_model(&selection.routed_model_spec())
    }

    /// List available models for this provider.
    fn available_models(&self) -> Vec<&'static str> {
        vec![]
    }

    /// List available models for display/autocomplete (may be dynamic).
    fn available_models_display(&self) -> Vec<String> {
        self.available_models()
            .iter()
            .map(|m| (*m).to_string())
            .filter(|model| is_listable_model_name(model))
            .collect()
    }

    /// List models that should participate in cycle-model switching.
    fn available_models_for_switching(&self) -> Vec<String> {
        self.available_models()
            .iter()
            .map(|m| (*m).to_string())
            .collect()
    }

    /// List known providers for a model (OpenRouter-style @provider autocomplete).
    fn available_providers_for_model(&self, _model: &str) -> Vec<String> {
        Vec::new()
    }

    /// Provider details for model picker: Vec<(provider_name, detail_string)>.
    fn provider_details_for_model(&self, _model: &str) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Return the currently preferred upstream provider.
    fn preferred_provider(&self) -> Option<String> {
        None
    }

    /// Get all model routes for the unified picker.
    fn model_routes(&self) -> Vec<ModelRoute> {
        Vec::new()
    }

    /// Prefetch any dynamic model lists (default: no-op).
    async fn prefetch_models(&self) -> Result<()> {
        Ok(())
    }

    /// Force-refresh model catalog data and return a before/after summary.
    async fn refresh_model_catalog(&self) -> Result<ModelCatalogRefreshSummary> {
        let before_models = self.available_models_display();
        let before_routes = self.model_routes();
        self.prefetch_models().await?;
        let after_models = self.available_models_display();
        let after_routes = self.model_routes();
        Ok(summarize_model_catalog_refresh(
            before_models,
            after_models,
            before_routes,
            after_routes,
        ))
    }

    /// Called when auth credentials change (e.g., after login).
    fn on_auth_changed(&self) {}

    /// Called when auth credentials change for an already-open session that
    /// should learn about refreshed credentials without being silently moved to
    /// a newly activated provider/profile.
    fn on_auth_changed_preserve_current_provider(&self) {
        self.on_auth_changed();
    }

    /// Whether asynchronous model-catalog work started by [`Provider::on_auth_changed`]
    /// is still running. Providers that only reload credentials synchronously can
    /// keep the default `false`; orchestrators should override this so callers can
    /// finish auth without an arbitrary debounce delay.
    fn auth_model_refresh_pending(&self) -> bool {
        false
    }

    /// Get the reasoning effort level (if applicable).
    fn reasoning_effort(&self) -> Option<String> {
        None
    }

    /// Set the reasoning effort level (if applicable).
    fn set_reasoning_effort(&self, _effort: &str) -> Result<()> {
        Err(anyhow::anyhow!(
            "This provider does not support reasoning effort"
        ))
    }

    /// Get ordered list of available reasoning effort levels.
    fn available_efforts(&self) -> Vec<&'static str> {
        vec![]
    }

    /// Get the active service tier override (if applicable).
    fn service_tier(&self) -> Option<String> {
        None
    }

    /// Set the active service tier override (if applicable).
    fn set_service_tier(&self, _service_tier: &str) -> Result<()> {
        Err(anyhow::anyhow!(
            "This provider does not support service tier switching"
        ))
    }

    /// Get ordered list of available service tiers.
    fn available_service_tiers(&self) -> Vec<&'static str> {
        vec![]
    }

    /// Get the native compaction mode for the active provider, if any.
    fn native_compaction_mode(&self) -> Option<String> {
        None
    }

    /// Get the native compaction threshold in tokens for the active provider, if any.
    fn native_compaction_threshold_tokens(&self) -> Option<usize> {
        None
    }

    fn transport(&self) -> Option<String> {
        None
    }

    fn set_transport(&self, _transport: &str) -> Result<()> {
        Err(anyhow::anyhow!(
            "This provider does not support transport switching"
        ))
    }

    fn available_transports(&self) -> Vec<&'static str> {
        vec![]
    }

    /// Returns true if the provider executes tools internally.
    fn handles_tools_internally(&self) -> bool {
        false
    }

    /// Invalidate any cached credentials.
    async fn invalidate_credentials(&self) {}

    /// Set Copilot premium request conservation mode.
    fn set_premium_mode(&self, _mode: PremiumMode) {}

    /// Get the current Copilot premium mode.
    fn premium_mode(&self) -> PremiumMode {
        PremiumMode::Normal
    }

    /// Current OAuth-vs-API-key credential pin for dual-auth providers.
    /// Non-dual-auth providers report `Auto`.
    fn credential_mode(&self) -> CredentialMode {
        CredentialMode::Auto
    }

    /// Pin the OAuth-vs-API-key credential route for dual-auth providers.
    fn set_credential_mode(&self, _mode: CredentialMode) -> Result<()> {
        Ok(())
    }

    /// Re-read credentials from disk immediately (e.g. after an OAuth refresh
    /// by another process). Providers with in-memory credential caches override
    /// this; the default is a no-op.
    fn reload_credentials(&self) {}

    /// Human-facing label for the runtime backing this provider instance.
    /// Unlike `display_name`, this reflects instance state (e.g. which
    /// OpenAI-compatible profile an aggregator runtime currently serves).
    fn runtime_display_name(&self) -> String {
        self.display_name()
    }

    /// Whether this runtime speaks the real OpenRouter aggregator API with
    /// provider-routing features (provider pins, per-provider endpoints), as
    /// opposed to a plain OpenAI-compatible endpoint.
    fn supports_provider_routing_features(&self) -> bool {
        false
    }

    /// For direct OpenAI-compatible endpoints: the (provider label,
    /// api_method, detail) triple used to build the route entry. `None` for
    /// everything else (including the real OpenRouter aggregator).
    fn direct_openai_compatible_route_parts(&self) -> Option<(String, String, String)> {
        None
    }

    /// The explicit upstream-provider pin for the current model, when the
    /// user pinned one on an aggregator runtime.
    fn explicit_provider_pin_for_current_model(&self) -> Option<String> {
        None
    }

    /// Give aggregator runtimes a chance to refresh per-model endpoint data
    /// used by display surfaces. Returns true when a refresh was scheduled.
    fn maybe_schedule_endpoint_refresh_for_display(
        &self,
        _model: &str,
        _cache_age_secs: Option<u64>,
        _context: &'static str,
    ) -> bool {
        false
    }

    /// Human-readable freshness note for this provider's model catalog, shown
    /// as route detail in the model picker (e.g. "cached live catalog" or
    /// "catalog still loading"). Empty when the catalog is live/authoritative.
    fn model_catalog_detail(&self) -> String {
        String::new()
    }

    /// Returns true if alphacode should use its own compaction for this provider.
    fn supports_compaction(&self) -> bool {
        false
    }

    /// Returns true if alphacode should proactively run its own summary-based compaction.
    fn uses_alphacode_compaction(&self) -> bool {
        self.supports_compaction()
    }

    /// Ask the provider to produce a native compaction artifact.
    async fn native_compact(
        &self,
        _messages: &[Message],
        _existing_summary_text: Option<&str>,
        _existing_openai_encrypted_content: Option<&str>,
    ) -> Result<NativeCompactionResult> {
        Err(anyhow::anyhow!(
            "This provider does not support native compaction"
        ))
    }

    /// Return the context window size (in tokens) for the current model.
    fn context_window(&self) -> usize {
        context_limit_for_model_with_provider(&self.model(), Some(self.name()))
            .unwrap_or(DEFAULT_CONTEXT_LIMIT)
    }

    /// Whether the active endpoint is a local model server. Providers that
    /// multiplex endpoints should override this so prompt construction can
    /// avoid sending cloud-sized prompts and tool catalogs to small local
    /// context windows.
    fn is_local_endpoint(&self) -> bool {
        false
    }

    // ========================================================================
    // Decision Plane capability
    // ========================================================================

    /// Returns true if this provider supports native decision inference.
    ///
    /// Native decision providers can answer bounded judgment questions
    /// (probability, choice, score) without going through full generative
    /// reasoning. Most providers return false — the Decision Plane will
    /// fall back to heuristic or LLM-emulated decisions.
    fn supports_decision_inference(&self) -> bool {
        false
    }

    /// Create a fork suitable for decision inference (independent mutable state).
    ///
    /// The default returns `None`, causing the Decision Plane to use its own
    /// built-in heuristic or LLM-emulated provider.
    fn fork_for_decisions(&self) -> Option<Arc<dyn Provider>> {
        None
    }

    /// Create a new provider instance with independent mutable state.
    fn fork(&self) -> Arc<dyn Provider>;

    /// Create an independent provider for a brand-new user session.
    ///
    /// The default preserves the current runtime selection, matching [`Self::fork`].
    /// Provider orchestrators backed by reloadable configuration may override this
    /// to reapply the latest persisted defaults without changing ordinary forks
    /// used by compaction, resumed sessions, and other in-flight work.
    fn fork_for_new_session(&self) -> Arc<dyn Provider> {
        self.fork()
    }

    /// Get a sender for native tool results (if the provider supports it).
    fn native_result_sender(&self) -> Option<NativeToolResultSender> {
        None
    }

    /// Drain any startup notices.
    fn drain_startup_notices(&self) -> Vec<String> {
        Vec::new()
    }

    /// Switch the active provider for the current session when supported.
    fn switch_active_provider_to(&self, _provider: &str) -> Result<()> {
        Err(anyhow::anyhow!(
            "This provider does not support active provider switching"
        ))
    }

    /// Simple completion that returns text directly (no streaming).
    async fn complete_simple(&self, prompt: &str, system: &str) -> Result<String> {
        use futures::StreamExt;

        let messages = vec![Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: prompt.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }];

        let response = self.complete(&messages, &[], system, None).await?;
        let mut result = String::new();
        tokio::pin!(response);

        while let Some(event) = response.next().await {
            match event {
                Ok(StreamEvent::TextDelta(text)) => result.push_str(&text),
                Ok(_) => {}
                Err(err) => return Err(err),
            }
        }

        Ok(result)
    }
}

/// Premium request conservation mode for Copilot-compatible providers.
/// 0 = normal (every user message is premium)
/// 1 = one premium per session (first user message only, rest are agent)
/// 2 = zero premium (all requests sent as agent)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PremiumMode {
    Normal = 0,
    OnePerSession = 1,
    Zero = 2,
}

/// Explicit OAuth-vs-API-key credential pin for dual-auth providers
/// (Anthropic and OpenAI). `Auto` means "prefer OAuth when present, fall back
/// to an API key"; the explicit variants pin one route for the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CredentialMode {
    #[default]
    Auto,
    OAuth,
    ApiKey,
}

impl CredentialMode {
    /// Resolve the runtime-env pin (ALPHACODE_*_AUTH / route aliases) for a
    /// dual-auth provider through the canonical auth_mode vocabulary.
    pub fn from_runtime_env(provider: DualAuthProvider) -> Self {
        match runtime_env_pinned_mode(provider) {
            Some(AuthMode::ApiKey) => Self::ApiKey,
            Some(AuthMode::Oauth) => Self::OAuth,
            None => Self::Auto,
        }
    }

    /// The canonical dual-auth route this explicit mode pins, if any.
    /// `Auto` has no explicit pin and returns `None`.
    pub fn auth_route(self, provider: DualAuthProvider) -> Option<AuthRoute> {
        match (self, provider) {
            (Self::Auto, _) => None,
            (Self::OAuth, DualAuthProvider::Anthropic) => {
                Some(AuthRoute::anthropic(AuthMode::Oauth))
            }
            (Self::ApiKey, DualAuthProvider::Anthropic) => {
                Some(AuthRoute::anthropic(AuthMode::ApiKey))
            }
            (Self::OAuth, DualAuthProvider::OpenAI) => Some(AuthRoute::openai(AuthMode::Oauth)),
            (Self::ApiKey, DualAuthProvider::OpenAI) => Some(AuthRoute::openai(AuthMode::ApiKey)),
        }
    }
}

/// Channel for sending provider-native tool results back to a provider bridge.
pub type NativeToolResultSender = tokio::sync::mpsc::Sender<NativeToolResult>;

/// Native tool result to send back to provider bridges that delegate tool execution to alphacode.
#[derive(Debug, Clone, Serialize)]
pub struct NativeToolResult {
    #[serde(rename = "type")]
    pub msg_type: &'static str,
    pub request_id: String,
    pub result: NativeToolResultPayload,
    pub is_error: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NativeToolResultPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl NativeToolResult {
    pub fn success(request_id: String, output: String) -> Self {
        Self {
            msg_type: "native_tool_result",
            request_id,
            result: NativeToolResultPayload {
                output: Some(output),
                error: None,
            },
            is_error: false,
        }
    }

    pub fn error(request_id: String, error: String) -> Self {
        Self {
            msg_type: "native_tool_result",
            request_id,
            result: NativeToolResultPayload {
                output: None,
                error: Some(error),
            },
            is_error: true,
        }
    }
}

/// Public project website advertised in request metadata and user-facing help.
pub const ALPHACODE_HOMEPAGE: &str = "https://alphacli.github.io/";

/// Canonical User-Agent for generic outbound Alphacode HTTP requests.
pub const ALPHACODE_USER_AGENT: &str = concat!(
    "Alphacode/",
    env!("CARGO_PKG_VERSION"),
    " (+https://alphacli.github.io/)"
);

/// Add Alphacode attribution to a protocol-compatible or browser-like User-Agent.
///
/// Some APIs and test tools need a particular base identity. Keep that identity
/// first, then make Alphacode's version and homepage visible to the server.
pub fn with_alphacode_brand(base_user_agent: &str) -> String {
    if base_user_agent.contains("Alphacode/") && base_user_agent.contains(ALPHACODE_HOMEPAGE) {
        return base_user_agent.to_string();
    }
    format!("{base_user_agent} {}", ALPHACODE_USER_AGENT)
}

/// Read an HTTP error body without hiding failures behind an empty string.
///
/// This is useful after a non-success status when the response is about to be
/// converted into an error. If reading the body itself fails, the returned text
/// preserves that failure so callers can include it in their error message.
/// Default cap for [`read_body_capped`] error-body reads (1 MiB).
pub const MAX_ERROR_BODY_BYTES: usize = 1024 * 1024;
/// Default cap for [`read_body_capped`] non-streaming response reads (32 MiB).
pub const MAX_RESPONSE_BODY_BYTES: usize = 32 * 1024 * 1024;

/// Read a non-streaming response body with a hard size cap.
///
/// Unlike `Response::text()` / `Response::bytes()`, this never buffers an
/// unbounded body: a `Content-Length` larger than `max_bytes` is rejected up
/// front, and chunked bodies are aborted as soon as the accumulated bytes
/// would exceed `max_bytes`. Use this for every non-streaming read where the
/// peer controls the body size; streaming (SSE) callers keep their own
/// incremental handling and must not use this helper.
pub async fn read_body_capped(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    if let Some(declared) = response.content_length()
        && declared > max_bytes as u64
    {
        anyhow::bail!("response body of {declared} bytes exceeds the {max_bytes}-byte limit");
    }
    let mut collected: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if collected.len().saturating_add(chunk.len()) > max_bytes {
            anyhow::bail!("response body exceeds the {max_bytes}-byte limit");
        }
        collected.extend_from_slice(&chunk);
    }
    Ok(collected)
}

/// [`read_body_capped`] decoded as text (lossy UTF-8, matching the tolerance
/// of the `text()` reads this replaces for error/catalog bodies).
pub async fn read_body_capped_text(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<String> {
    let bytes = read_body_capped(response, max_bytes).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn http_error_body(response: reqwest::Response, context: &str) -> String {
    match read_body_capped_text(response, MAX_ERROR_BODY_BYTES).await {
        Ok(body) => body,
        Err(err) => format!("<failed to read {context} response body: {err}>"),
    }
}

/// Maximum bytes a provider SSE runtime may hold for one *incomplete*
/// event (data received but not yet terminated by an event/line delimiter).
///
/// A delimiter-free trickle from any endpoint — hostile or merely broken —
/// otherwise grows the reassembly buffer until the client runs out of
/// memory (audit W-01). Complete events are consumed as they arrive, so a
/// legitimate stream never accumulates anywhere near this much incomplete
/// data; 4 MiB is generous headroom for a single oversized event while
/// still bounding worst-case memory per stream.
pub const MAX_SSE_INCOMPLETE_BUFFER_BYTES: usize = 4 * 1024 * 1024;

/// Maximum malformed SSE events a lenient runtime tolerates on one stream
/// before bailing (audit W-22). Dropping a rare garbled event is fine;
/// silently dropping an unbounded run of them hides a broken endpoint and
/// can spin forever on garbage.
pub const MAX_MALFORMED_SSE_EVENTS: usize = 100;

/// Append one decoded chunk to an SSE reassembly `buffer`, failing when the
/// buffered (not yet consumed) data exceeds
/// [`MAX_SSE_INCOMPLETE_BUFFER_BYTES`]. For runtimes whose buffer is fully
/// drained of complete events on every iteration, `buffer.len()` *is* the
/// incomplete length; offset-based runtimes should call
/// [`ensure_sse_incomplete_within_cap`] with `buffer.len() - consumed`
/// after draining instead.
pub fn append_sse_chunk(buffer: &mut String, chunk: &str) -> Result<()> {
    buffer.push_str(chunk);
    ensure_sse_incomplete_within_cap(buffer.len())
}

/// Fail when `incomplete_len` — the bytes buffered for an SSE event that
/// has not yet seen its delimiter — exceeds
/// [`MAX_SSE_INCOMPLETE_BUFFER_BYTES`].
pub fn ensure_sse_incomplete_within_cap(incomplete_len: usize) -> Result<()> {
    if incomplete_len > MAX_SSE_INCOMPLETE_BUFFER_BYTES {
        anyhow::bail!(
            "SSE stream exceeded the maximum buffered incomplete-event size \
             ({incomplete_len} bytes > {MAX_SSE_INCOMPLETE_BUFFER_BYTES} byte limit); \
             aborting to bound memory use"
        );
    }
    Ok(())
}

#[cfg(test)]
mod sse_buffer_cap_tests {
    use super::{
        MAX_SSE_INCOMPLETE_BUFFER_BYTES, append_sse_chunk, ensure_sse_incomplete_within_cap,
    };

    #[test]
    fn append_sse_chunk_accumulates_below_the_cap() {
        let mut buffer = String::new();
        append_sse_chunk(&mut buffer, "data: hello").expect("below the cap");
        append_sse_chunk(&mut buffer, "\n\ndata: world").expect("below the cap");
        assert_eq!(buffer, "data: hello\n\ndata: world");
    }

    #[test]
    fn delimiter_free_chunks_past_the_cap_error_out() {
        // The W-01 attack/bug shape: chunks arrive but no event delimiter
        // ever does, so nothing is ever consumed from the buffer.
        let mut buffer = String::new();
        let chunk = "x".repeat(64 * 1024);
        let mut result = Ok(());
        for _ in 0..=(MAX_SSE_INCOMPLETE_BUFFER_BYTES / chunk.len()) {
            result = append_sse_chunk(&mut buffer, &chunk);
            if result.is_err() {
                break;
            }
        }
        let err = result.expect_err("feeding past the cap without a delimiter must fail");
        assert!(
            err.to_string().contains("incomplete-event"),
            "unexpected error: {err}"
        );
        assert!(buffer.len() > MAX_SSE_INCOMPLETE_BUFFER_BYTES);
    }

    #[test]
    fn ensure_sse_incomplete_within_cap_boundaries() {
        assert!(ensure_sse_incomplete_within_cap(0).is_ok());
        assert!(ensure_sse_incomplete_within_cap(MAX_SSE_INCOMPLETE_BUFFER_BYTES).is_ok());
        assert!(ensure_sse_incomplete_within_cap(MAX_SSE_INCOMPLETE_BUFFER_BYTES + 1).is_err());
    }
}

/// Shared HTTP client for all generic provider requests. Creating a `reqwest::Client` is expensive
/// (~10ms due to TLS init, connection pool setup), so we reuse a single instance. Provider-specific
/// transports may override the User-Agent on individual requests when they intentionally need to
/// match an official client.
///
/// Deliberately NO overall `.timeout(..)` here (audit W-35): this same
/// client drives the long-lived SSE streaming requests of the Anthropic,
/// Copilot, ZCode, OpenAI, and OpenRouter runtimes, and reqwest's request
/// timeout covers the entire request including the streaming body — a
/// total timeout would abort healthy long generations mid-stream.
/// [`fresh_transport_client`] is not a separate non-streaming client
/// either (the same runtimes use it for streaming retries), so there is
/// no constructor where a blanket timeout would be safe to add. Stream
/// liveness is instead bounded per chunk by each runtime's idle timeout
/// (`stream_idle_timeout`), and non-streaming callers that need a total
/// deadline set `.timeout(..)` on their individual requests.
pub fn shared_http_client() -> reqwest::Client {
    use std::sync::OnceLock;
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(ALPHACODE_USER_AGENT)
                .connect_timeout(Duration::from_secs(20))
                .tcp_keepalive(Some(Duration::from_secs(30)))
                // Proactively detect half-dead pooled HTTP/2 connections before we
                // reuse them. Without keepalive pings, a stale multiplexed connection
                // (common behind NAT/VPN/proxy or flaky Wi-Fi) surfaces as
                // "http2 error: stream error received: unspecific protocol error".
                // Pinging while idle lets reqwest drop the connection instead.
                .http2_keep_alive_interval(Some(Duration::from_secs(25)))
                .http2_keep_alive_timeout(Duration::from_secs(20))
                .http2_keep_alive_while_idle(true)
                .pool_idle_timeout(Duration::from_secs(120))
                // Reduced from 8 to 2: free-tier providers (GMI Cloud, OpenRouter
                // free) have very tight rate limits, so maintaining 8 idle connections
                // per host is wasteful. 4 connections are enough for sequential
                // chat completions while allowing background catalog refresh
                // and health checks to run in parallel.
                .pool_max_idle_per_host(4)
                .build()
                .unwrap_or_else(|err| {
                    eprintln!("alphacode: failed to build shared provider HTTP client: {err}");
                    match reqwest::Client::builder()
                        .user_agent(ALPHACODE_USER_AGENT)
                        .build()
                    {
                        Ok(client) => client,
                        Err(fallback_err) => {
                            eprintln!(
                                "alphacode: failed to build fallback provider HTTP client: {fallback_err}"
                            );
                            reqwest::Client::new()
                        }
                    }
                })
        })
        .clone()
}

/// Fresh HTTP client for transport-fault retries.
///
/// Retrying on the shared pooled client can reuse *other* idle connections
/// established through the same broken network path (corrupting middlebox,
/// flaky NAT/VPN) that produced a TLS fault like `BadRecordMac` - so the
/// retry fails the same way. This client disables connection pooling, which
/// guarantees the retry opens a brand-new TCP+TLS connection (the property
/// that makes transport-fault retries actually succeed). Building a client
/// costs ~10ms, which is fine on a retry path that already backs off >=1s.
pub fn fresh_transport_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(ALPHACODE_USER_AGENT)
        .connect_timeout(Duration::from_secs(20))
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .http2_keep_alive_interval(Some(Duration::from_secs(25)))
        .http2_keep_alive_timeout(Duration::from_secs(20))
        .http2_keep_alive_while_idle(true)
        // No pooled reuse: every request gets a fresh connection.
        .pool_max_idle_per_host(0)
        .build()
        .unwrap_or_else(|_| shared_http_client())
}

#[derive(Debug, Clone)]
pub struct NativeCompactionResult {
    pub summary_text: Option<String>,
    pub openai_encrypted_content: Option<String>,
}

/// A single route to access a model: model + provider + API method
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelRoute {
    pub model: String,
    pub provider: String,
    pub api_method: String,
    pub available: bool,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cheapness: Option<RouteCheapnessEstimate>,
}

impl ModelRoute {
    /// The id that can be passed to `spawn` to reach *this* exact route.
    ///
    /// The `provider` / `api_method` fields are display metadata: `provider`
    /// is a human-readable label ("Token Harbor") and `api_method` is the
    /// transport ("openai-compatible:tokenharbor"). Neither is a complete
    /// route selector on its own, and the display string
    /// `"<model> via <provider>"` is not routable at all — feeding it to
    /// `spawn` made `provider_for_model` guess by prefix and route the
    /// worker to the wrong provider (audit finding C5).
    ///
    /// The routable form is `"<api_method>:<model>"`. `api_method` already
    /// carries the provider prefix, so this is the identity a spawn needs.
    ///
    /// Routes whose `api_method` is not a usable prefix (empty, or one of
    /// the pseudo-methods `current` / `unknown`) fall back to the bare model
    /// name, which is the pre-C5 behaviour for an unambiguous provider.
    pub fn routable_id(&self) -> String {
        let api_method = self.api_method.trim();
        if api_method.is_empty() || api_method == "current" || api_method == "unknown" {
            return self.model.clone();
        }
        let prefix = api_method.rsplit(':').next().unwrap_or(api_method).trim();
        if prefix.is_empty()
            || prefix == "current"
            || prefix == "unknown"
            || prefix == "openai-compatible"
        {
            return self.model.clone();
        }
        format!("{prefix}:{}", self.model)
    }
}

/// Exact runtime identity for a selected model route.
///
/// A runtime key identifies the concrete endpoint/auth/account slot that will
/// send requests. It is intentionally more precise than a display provider
/// label: for example, OpenRouter and NVIDIA NIM both speak an OpenAI-compatible
/// protocol, but they must have different runtime keys because they use
/// different endpoints, auth, catalogs, and routing semantics.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RuntimeKey {
    AlphacodeSubscription,
    ClaudeOAuth,
    AnthropicApiKey,
    OpenAIOAuth,
    OpenAIApiKey,
    OpenRouter,
    OpenAiCompatible {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_id: Option<String>,
    },
    Copilot,
    Gemini,
    Cursor,
    Bedrock,
    Antigravity,
    /// Muse.ai stateful remote agent. Its own runtime key (not `Other`) so the
    /// picker routes through the Muse transport instead of falling back to a
    /// bare model name, which resolves to OpenRouter and is rejected.
    Muse,
    CodeAssistOAuth,
    RemoteCatalog,
    Current,
    Other(String),
}

impl RuntimeKey {
    pub fn from_api_method(api_method: &ModelRouteApiMethod, _provider_label: &str) -> Self {
        match api_method {
            ModelRouteApiMethod::AlphacodeSubscription => Self::AlphacodeSubscription,
            ModelRouteApiMethod::ClaudeOAuth => Self::ClaudeOAuth,
            ModelRouteApiMethod::AnthropicApiKey => Self::AnthropicApiKey,
            ModelRouteApiMethod::OpenAIOAuth => Self::OpenAIOAuth,
            ModelRouteApiMethod::OpenAIApiKey => Self::OpenAIApiKey,
            ModelRouteApiMethod::OpenRouter => Self::OpenRouter,
            ModelRouteApiMethod::OpenAiCompatible { profile_id } => Self::OpenAiCompatible {
                profile_id: profile_id.clone(),
            },
            ModelRouteApiMethod::Copilot => Self::Copilot,
            ModelRouteApiMethod::Cursor => Self::Cursor,
            ModelRouteApiMethod::Bedrock => Self::Bedrock,
            ModelRouteApiMethod::CodeAssistOAuth => Self::CodeAssistOAuth,
            ModelRouteApiMethod::AntigravityHttps => Self::Antigravity,
            ModelRouteApiMethod::Other(method) if method == "muse" => Self::Muse,
            ModelRouteApiMethod::RemoteCatalog => Self::RemoteCatalog,
            ModelRouteApiMethod::Current => Self::Current,
            ModelRouteApiMethod::Other(method) => Self::Other(method.clone()),
        }
    }

    pub fn stable_id(&self) -> String {
        match self {
            Self::AlphacodeSubscription => "alphacode-subscription".to_string(),
            Self::ClaudeOAuth => "claude-oauth".to_string(),
            Self::AnthropicApiKey => "anthropic-api-key".to_string(),
            Self::OpenAIOAuth => "openai-oauth".to_string(),
            Self::OpenAIApiKey => "openai-api-key".to_string(),
            Self::OpenRouter => "openrouter".to_string(),
            Self::OpenAiCompatible { profile_id } => profile_id
                .as_deref()
                .map(|profile_id| format!("openai-compatible:{profile_id}"))
                .unwrap_or_else(|| "openai-compatible".to_string()),
            Self::Copilot => "copilot".to_string(),
            Self::Gemini => "gemini".to_string(),
            Self::Cursor => "cursor".to_string(),
            Self::Bedrock => "bedrock".to_string(),
            Self::Antigravity => "antigravity".to_string(),
            Self::Muse => "muse".to_string(),
            Self::CodeAssistOAuth => "code-assist-oauth".to_string(),
            Self::RemoteCatalog => "remote-catalog".to_string(),
            Self::Current => "current".to_string(),
            Self::Other(value) => value.clone(),
        }
    }
}

/// Structured model route selection.
///
/// This is the internal source of truth for picker/RPC driven model selection.
/// Human string specs such as `openai-api:gpt-5` should be parsed into this type
/// at the command boundary instead of being used as the runtime identity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteSelection {
    pub model: String,
    pub runtime_key: RuntimeKey,
    pub api_method: String,
    pub provider_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl RouteSelection {
    pub fn from_model_route(route: &ModelRoute) -> Self {
        let api_method = route.api_method_kind();
        Self {
            model: route.model.clone(),
            runtime_key: RuntimeKey::from_api_method(&api_method, &route.provider),
            api_method: route.api_method.clone(),
            provider_label: route.provider.clone(),
            detail: route.detail.clone(),
        }
    }

    /// The string model spec that applies this route selection, including any
    /// provider routing prefix/suffix (`openai-oauth:`, `claude-api:`,
    /// `openai/gpt-5@OpenAI`, `copilot:`, ...).
    ///
    /// This is the single source of truth for translating a structured
    /// [`RouteSelection`] back into the `set_model` spec string. Both the
    /// trait-default `set_route_selection` and `MultiProvider`'s override use
    /// it so the routing-prefix policy is never duplicated or allowed to
    /// drift between provider implementations.
    pub fn routed_model_spec(&self) -> String {
        let model = self.model.trim();
        match &self.runtime_key {
            RuntimeKey::AlphacodeSubscription => model.to_string(),
            RuntimeKey::ClaudeOAuth => format!("claude-oauth:{model}"),
            RuntimeKey::AnthropicApiKey => format!("claude-api:{model}"),
            RuntimeKey::OpenAIOAuth => format!("openai-oauth:{model}"),
            RuntimeKey::OpenAIApiKey => format!("openai-api:{model}"),
            RuntimeKey::OpenAiCompatible {
                profile_id: Some(profile_id),
            } => format!("{}:{model}", profile_id.trim()),
            RuntimeKey::OpenAiCompatible { profile_id: None } => model.to_string(),
            RuntimeKey::OpenRouter => {
                let provider = self.provider_label.trim();
                let catalog_id = openrouter_catalog_model_id(model);
                if provider.is_empty()
                    || provider.eq_ignore_ascii_case("auto")
                    || model.contains('@')
                {
                    catalog_id
                } else {
                    format!("{catalog_id}@{provider}")
                }
            }
            RuntimeKey::Copilot => format!("copilot:{model}"),
            RuntimeKey::Cursor => format!("cursor:{model}"),
            RuntimeKey::Bedrock => format!("bedrock:{model}"),
            RuntimeKey::Antigravity => format!("antigravity:{model}"),
            RuntimeKey::Muse => format!("muse:{model}"),
            RuntimeKey::Gemini
            | RuntimeKey::CodeAssistOAuth
            | RuntimeKey::RemoteCatalog
            | RuntimeKey::Current
            | RuntimeKey::Other(_) => model.to_string(),
        }
    }
}

/// OpenRouter catalog id for a bare model: claude models gain an `anthropic/`
/// prefix, OpenAI models an `openai/` prefix, already-qualified ids pass
/// through. Mirrors `crate::alphacode_base::provider::openrouter_catalog_model_id` but
/// lives here so [`RouteSelection::routed_model_spec`] has no upward dep.
fn openrouter_catalog_model_id(model: &str) -> String {
    let trimmed = model.trim();
    match crate::alphacode_provider_core::models::provider_for_model(trimmed) {
        Some("claude") => format!("anthropic/{trimmed}"),
        Some("openai") => format!("openai/{trimmed}"),
        _ => trimmed.to_string(),
    }
}

/// Typed view of [`ModelRoute::api_method`].
///
/// The wire format intentionally remains a string so older clients and saved
/// catalogs continue to round-trip, but routing/picker code should parse it at
/// module boundaries instead of scattering string comparisons everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelRouteApiMethod {
    AlphacodeSubscription,
    ClaudeOAuth,
    AnthropicApiKey,
    OpenAIOAuth,
    OpenAIApiKey,
    OpenRouter,
    OpenAiCompatible { profile_id: Option<String> },
    Copilot,
    Cursor,
    Bedrock,
    CodeAssistOAuth,
    AntigravityHttps,
    RemoteCatalog,
    Current,
    Other(String),
}

impl ModelRouteApiMethod {
    /// The route-vocabulary api_method for a canonical dual-auth route.
    pub fn from_auth_route(route: crate::alphacode_provider_core::auth_mode::AuthRoute) -> Self {
        use crate::alphacode_provider_core::auth_mode::{AuthMode, DualAuthProvider};
        match (route.provider, route.mode) {
            (DualAuthProvider::Anthropic, AuthMode::Oauth) => Self::ClaudeOAuth,
            (DualAuthProvider::Anthropic, AuthMode::ApiKey) => Self::AnthropicApiKey,
            (DualAuthProvider::OpenAI, AuthMode::Oauth) => Self::OpenAIOAuth,
            (DualAuthProvider::OpenAI, AuthMode::ApiKey) => Self::OpenAIApiKey,
        }
    }

    pub fn parse(value: &str) -> Self {
        let trimmed = value.trim();
        let lower = trimmed.to_ascii_lowercase();
        // Dual-auth (Anthropic/OpenAI OAuth-vs-API) tokens share one canonical
        // alias table so the route vocabulary never drifts from the runtime/CLI
        // vocabularies. Anything else falls through to the route-only methods.
        if let Some(route) = crate::alphacode_provider_core::auth_mode::AuthRoute::parse(&lower) {
            return Self::from_auth_route(route);
        }
        match lower.as_str() {
            "alphacode-subscription" => Self::AlphacodeSubscription,
            "openrouter" => Self::OpenRouter,
            "openai-compatible" => Self::OpenAiCompatible { profile_id: None },
            "copilot" => Self::Copilot,
            "cursor" => Self::Cursor,
            "bedrock" => Self::Bedrock,
            "code-assist-oauth" => Self::CodeAssistOAuth,
            "https" => Self::AntigravityHttps,
            "remote-catalog" => Self::RemoteCatalog,
            "current" => Self::Current,
            _ => {
                if let Some(("openai-compatible", profile_id)) = lower.split_once(':') {
                    let profile_id = profile_id.trim();
                    Self::OpenAiCompatible {
                        profile_id: (!profile_id.is_empty()).then(|| profile_id.to_string()),
                    }
                } else {
                    Self::Other(trimmed.to_string())
                }
            }
        }
    }

    pub fn profile_id(&self) -> Option<&str> {
        match self {
            Self::OpenAiCompatible {
                profile_id: Some(profile_id),
            } => Some(profile_id.as_str()),
            _ => None,
        }
    }

    pub fn is_openai_compatible(&self) -> bool {
        matches!(self, Self::OpenAiCompatible { .. })
    }

    pub fn is_openrouter(&self) -> bool {
        matches!(self, Self::OpenRouter)
    }

    pub fn is_copilot(&self) -> bool {
        matches!(self, Self::Copilot)
    }

    pub fn is_cursor(&self) -> bool {
        matches!(self, Self::Cursor)
    }

    pub fn is_bedrock(&self) -> bool {
        matches!(self, Self::Bedrock)
    }

    pub fn matches_openai_compatible_profile(&self, provider_id: &str) -> bool {
        self.profile_id()
            .is_some_and(|profile_id| profile_id.eq_ignore_ascii_case(provider_id))
    }

    pub fn is_anthropic_credential_route(&self) -> bool {
        matches!(self, Self::ClaudeOAuth | Self::AnthropicApiKey)
    }

    pub fn is_openai_credential_route(&self) -> bool {
        matches!(self, Self::OpenAIOAuth | Self::OpenAIApiKey)
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::AlphacodeSubscription => "subscription".to_string(),
            Self::ClaudeOAuth | Self::OpenAIOAuth | Self::CodeAssistOAuth => "oauth".to_string(),
            Self::AnthropicApiKey | Self::OpenAIApiKey => "api key".to_string(),
            // A named direct endpoint keeps its own label when it also has a
            // first-class runtime: rendering the OpenRouter endpoint as "api key"
            // makes that row indistinguishable from a native OpenAI API-key
            // route in `/model`, so the user cannot tell which endpoint a model
            // would actually be sent to.
            Self::OpenAiCompatible {
                profile_id: Some(profile),
            } if profile == "openrouter" => "openrouter".to_string(),
            Self::OpenAiCompatible { .. } => "api key".to_string(),
            Self::OpenRouter => "openrouter".to_string(),
            Self::Copilot => "copilot".to_string(),
            Self::Cursor => "cursor".to_string(),
            Self::Bedrock => "bedrock".to_string(),
            Self::AntigravityHttps => "https".to_string(),
            Self::RemoteCatalog => "remote-catalog".to_string(),
            Self::Current => "current".to_string(),
            Self::Other(method) => method
                .split_once(':')
                .map(|(method, _)| method)
                .unwrap_or(method)
                .to_string(),
        }
    }
}

pub fn normalize_model_route_provider_label(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '_', '-'], "")
}

pub fn model_route_provider_labels_match(route_provider: &str, current_provider: &str) -> bool {
    let route = normalize_model_route_provider_label(route_provider);
    let current = normalize_model_route_provider_label(current_provider);
    if route.is_empty() || current.is_empty() {
        return false;
    }
    if route == current {
        return true;
    }

    matches!(
        (current.as_str(), route.as_str()),
        ("claude" | "anthropic", "anthropic" | "claude")
            | ("openai", "openai")
            | ("gemini" | "google", "gemini" | "google")
            | ("antigravity", "antigravity")
            | (
                "copilot" | "copilotcode" | "githubcopilot",
                "copilot" | "githubcopilot"
            )
            | ("cursor", "cursor")
            | ("bedrock" | "awsbedrock", "bedrock" | "awsbedrock")
            | ("openrouter", "openrouter" | "auto")
    )
}

pub fn model_route_provider_labels_related(route_provider: &str, login_provider: &str) -> bool {
    let route = normalize_model_route_provider_label(route_provider);
    let login = normalize_model_route_provider_label(login_provider);
    if route.is_empty() || login.is_empty() {
        return false;
    }
    if route == login || route.contains(&login) || login.contains(&route) {
        return true;
    }
    model_route_provider_labels_match(&route, &login)
}

pub fn model_route_provider_matches_key(
    route_provider_key: Option<&str>,
    route_provider_label: &str,
    desired_provider: &str,
) -> bool {
    let desired_provider = desired_provider.trim();
    if desired_provider.is_empty() {
        return false;
    }
    // Fold the dual-auth (Anthropic/OpenAI OAuth-vs-API) vocabularies onto their
    // canonical session key first, so a config `default_provider =
    // "anthropic-api"` matches a route whose key is `claude-api` -- while still
    // keeping the API-vs-OAuth distinction (`claude-api` must NOT match
    // `claude-oauth`/`claude`). Without this fold the two spellings of the same
    // route normalize differently ("anthropicapi" != "claudeapi") and the model
    // picker fails to mark the user's actual default route.
    //
    // Only the explicit-credential desired keys (`claude-api`, `openai-oauth`,
    // ...) get this strict treatment. A bare desired alias (`claude`,
    // `anthropic`, `openai`) pins no credential, so it keeps the historical
    // auth-method-agnostic label match below and can light up either route.
    let desired_pins_credential = AuthRoute::parse_explicit_credential_prefix(desired_provider);
    if let Some(desired_route) = desired_pins_credential {
        let desired_key = desired_route.session_provider_key();
        if let Some(route_provider_key) = route_provider_key {
            let route_folded = AuthRoute::parse(route_provider_key)
                .map(|route| route.session_provider_key())
                .unwrap_or(route_provider_key);
            return normalize_model_route_provider_label(route_folded)
                == normalize_model_route_provider_label(desired_key);
        }
        // No structured route key to compare against: the bare label cannot
        // distinguish OAuth from API, so a credential-pinned default cannot be
        // confirmed for this route.
        return false;
    }
    if let Some(route_provider_key) = route_provider_key
        && normalize_model_route_provider_label(route_provider_key)
            == normalize_model_route_provider_label(desired_provider)
    {
        return true;
    }
    model_route_provider_labels_match(route_provider_label, desired_provider)
}

pub fn model_route_metadata_is_recommended(
    model: &str,
    provider: &str,
    api_method: &str,
    available: bool,
) -> bool {
    if !available {
        return false;
    }
    let api_method = ModelRouteApiMethod::parse(api_method);
    match model {
        "gpt-5.5" => {
            matches!(&api_method, ModelRouteApiMethod::OpenAIOAuth)
                && model_route_provider_labels_match(provider, "openai")
        }
        "claude-opus-4-8" => {
            matches!(
                &api_method,
                ModelRouteApiMethod::ClaudeOAuth | ModelRouteApiMethod::AnthropicApiKey
            ) && model_route_provider_labels_match(provider, "anthropic")
        }
        _ => false,
    }
}

impl ModelRoute {
    pub fn api_method_kind(&self) -> ModelRouteApiMethod {
        ModelRouteApiMethod::parse(&self.api_method)
    }

    pub fn estimated_reference_cost_micros(&self) -> Option<u64> {
        self.cheapness
            .as_ref()
            .and_then(|estimate| estimate.estimated_reference_cost_micros)
    }
}

/// Canonical snapshot of a provider's model catalog at a point in time.
///
/// This is the local contract shared by server-side providers, remote clients,
/// and persisted remote catalog caches. The websocket wire format may still
/// flatten these fields for backwards compatibility, but internal code should
/// pass catalog state as this single value instead of loose parallel vectors.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelCatalogSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_routes: Vec<ModelRoute>,
}

impl ModelCatalogSnapshot {
    pub fn new(
        provider_name: Option<String>,
        provider_model: Option<String>,
        available_models: Vec<String>,
        model_routes: Vec<ModelRoute>,
    ) -> Self {
        Self {
            provider_name,
            provider_model,
            available_models,
            model_routes,
        }
    }

    pub fn from_provider(provider: &dyn Provider) -> Self {
        // Note: on multi-providers both calls below build the same route
        // catalog; MultiProvider memoizes it (short TTL) so this stays one
        // build instead of two.
        Self::new(
            Some(provider.display_name()),
            Some(provider.model()),
            provider.available_models_display(),
            provider.model_routes(),
        )
    }

    pub fn has_routes(&self) -> bool {
        !self.model_routes.is_empty()
    }
}

pub const CHEAPNESS_REFERENCE_INPUT_TOKENS: u64 = 25_000;
pub const CHEAPNESS_REFERENCE_OUTPUT_TOKENS: u64 = 5_000;

/// The credential a dual-auth provider (Anthropic / OpenAI) will actually use
/// for the next request. This is the authoritative billing identity: `Oauth`
/// means subscription usage, `ApiKey` means cost-based usage. It is resolved
/// once, server-side, from the provider's live credential mode and shipped to
/// remote clients so they never have to re-derive it from a provider name.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedCredential {
    /// OAuth / subscription login (Claude subscription, Codex login, ...).
    Oauth,
    /// Direct provider API key (cost-based billing).
    ApiKey,
}

impl ResolvedCredential {
    /// Human-readable label used by header/auth surfaces.
    pub fn auth_method_label(self) -> &'static str {
        match self {
            Self::Oauth => "OAuth",
            Self::ApiKey => "API key",
        }
    }

    /// True when requests bill against a subscription (OAuth) rather than a
    /// metered API key.
    pub fn is_subscription(self) -> bool {
        matches!(self, Self::Oauth)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouteBillingKind {
    Metered,
    Subscription,
    IncludedQuota,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouteCostSource {
    PublicApiPricing,
    PublicPlanPricing,
    RuntimePlan,
    OpenRouterEndpoint,
    OpenRouterCatalog,
    /// Live models.dev pricing catalog (https://models.dev/api.json).
    ModelsDevCatalog,
    Heuristic,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouteCostConfidence {
    Exact,
    High,
    Medium,
    Low,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteCheapnessEstimate {
    pub billing_kind: RouteBillingKind,
    pub source: RouteCostSource,
    pub confidence: RouteCostConfidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_price_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_price_per_mtok_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_price_per_mtok_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_price_per_mtok_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub included_requests_per_month: Option<u64>,
    pub reference_input_tokens: u64,
    pub reference_output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_reference_cost_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl RouteCheapnessEstimate {
    pub fn metered(
        source: RouteCostSource,
        confidence: RouteCostConfidence,
        input_price_per_mtok_micros: u64,
        output_price_per_mtok_micros: u64,
        cache_read_price_per_mtok_micros: Option<u64>,
        note: impl Into<Option<String>>,
    ) -> Self {
        Self {
            billing_kind: RouteBillingKind::Metered,
            source,
            confidence,
            monthly_price_micros: None,
            input_price_per_mtok_micros: Some(input_price_per_mtok_micros),
            output_price_per_mtok_micros: Some(output_price_per_mtok_micros),
            cache_read_price_per_mtok_micros,
            included_requests_per_month: None,
            reference_input_tokens: CHEAPNESS_REFERENCE_INPUT_TOKENS,
            reference_output_tokens: CHEAPNESS_REFERENCE_OUTPUT_TOKENS,
            estimated_reference_cost_micros: Some(
                (input_price_per_mtok_micros * CHEAPNESS_REFERENCE_INPUT_TOKENS
                    + output_price_per_mtok_micros * CHEAPNESS_REFERENCE_OUTPUT_TOKENS)
                    / 1_000_000,
            ),
            note: note.into(),
        }
    }

    pub fn subscription(
        source: RouteCostSource,
        confidence: RouteCostConfidence,
        monthly_price_micros: u64,
        included_requests_per_month: Option<u64>,
        note: impl Into<Option<String>>,
    ) -> Self {
        Self {
            billing_kind: RouteBillingKind::Subscription,
            source,
            confidence,
            monthly_price_micros: Some(monthly_price_micros),
            input_price_per_mtok_micros: None,
            output_price_per_mtok_micros: None,
            cache_read_price_per_mtok_micros: None,
            included_requests_per_month,
            reference_input_tokens: CHEAPNESS_REFERENCE_INPUT_TOKENS,
            reference_output_tokens: CHEAPNESS_REFERENCE_OUTPUT_TOKENS,
            estimated_reference_cost_micros: {
                let requests = included_requests_per_month.unwrap_or(1000);
                Some(monthly_price_micros / requests)
            },
            note: note.into(),
        }
    }

    pub fn unknown() -> Self {
        Self {
            billing_kind: RouteBillingKind::Unknown,
            source: RouteCostSource::Heuristic,
            confidence: RouteCostConfidence::Unknown,
            monthly_price_micros: None,
            input_price_per_mtok_micros: None,
            output_price_per_mtok_micros: None,
            cache_read_price_per_mtok_micros: None,
            included_requests_per_month: None,
            reference_input_tokens: CHEAPNESS_REFERENCE_INPUT_TOKENS,
            reference_output_tokens: CHEAPNESS_REFERENCE_OUTPUT_TOKENS,
            estimated_reference_cost_micros: None,
            note: None,
        }
    }

    pub fn included_quota(
        source: RouteCostSource,
        confidence: RouteCostConfidence,
        monthly_price_micros: u64,
        included_requests_per_month: Option<u64>,
        estimated_reference_cost_micros: Option<u64>,
        note: impl Into<Option<String>>,
    ) -> Self {
        Self {
            billing_kind: RouteBillingKind::IncludedQuota,
            source,
            confidence,
            monthly_price_micros: Some(monthly_price_micros),
            input_price_per_mtok_micros: None,
            output_price_per_mtok_micros: None,
            cache_read_price_per_mtok_micros: None,
            included_requests_per_month,
            reference_input_tokens: CHEAPNESS_REFERENCE_INPUT_TOKENS,
            reference_output_tokens: CHEAPNESS_REFERENCE_OUTPUT_TOKENS,
            estimated_reference_cost_micros,
            note: note.into(),
        }
    }
}
