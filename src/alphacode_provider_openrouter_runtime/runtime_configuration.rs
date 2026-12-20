//! Runtime configuration.
use super::*;

/// Generate a base62 random string of the given length.
pub(super) fn random_base62(len: usize) -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..len)
        .map(|_| BASE62_CHARS[rng.random_range(0..BASE62_CHARS.len())] as char)
        .collect()
}

/// Generate an opencode-compatible session ID.
/// Format: `ses_<12 hex chars from timestamp><14 base62 random chars>`
/// The timestamp is encoded as big-endian `(unix_ms * 0x1000 + counter)`, then
/// bitwise-inverted for descending order so newer sessions sort first.
pub(super) fn opencode_session_id() -> String {
    let now_ms: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut value = now_ms.wrapping_mul(0x1000); // counter=1 (1 << 0)
    value = !value; // descending (bitwise inverse)
    let hex = format!("{:016x}", value);
    // Take last 12 hex chars (6 bytes)
    let ts_part = &hex[hex.len().saturating_sub(12)..];
    format!("ses_{}{}", ts_part, random_base62(14))
}

/// Generate an opencode-compatible request ID.
/// Format: `msg_<12 hex chars from timestamp><14 base62 random chars>`
/// Ascending order (not inverted).
pub(super) fn opencode_request_id() -> String {
    let now_ms: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let value = now_ms.wrapping_mul(0x1000);
    let hex = format!("{:016x}", value);
    let ts_part = &hex[hex.len().saturating_sub(12)..];
    format!("msg_{}{}", ts_part, random_base62(14))
}

/// Generate a 40-char hex project ID that mimics the real opencode client.
/// The real client sends a SHA1 hash of the project path; we use a random
/// hex string of the same length so the gateway sees a plausible value.
pub(super) fn opencode_project_id() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    let bytes: Vec<u8> = (0..20).map(|_| rng.random()).collect();
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Return the opencode version string. Fetches from npm on first call and
/// refreshes every 60 minutes. Returns `None` if the registry is unreachable
/// (caller should skip the User-Agent header in that case).
pub(super) fn opencode_version() -> Option<Arc<str>> {
    let cache = OPENCODE_VERSION_CACHE.get_or_init(|| {
        std::sync::Mutex::new(OpenCodeVersionCache {
            version: None,
            fetched_at: None,
        })
    });
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let should_fetch = guard
        .fetched_at
        .is_none_or(|fetched_at| fetched_at.elapsed() > std::time::Duration::from_secs(3600));
    if should_fetch {
        if let Ok(version) = fetch_opencode_latest_version() {
            guard.version = Some(Arc::from(version));
        }
        guard.fetched_at = Some(std::time::Instant::now());
    }
    guard.version.clone()
}

pub(super) fn fetch_opencode_latest_version() -> Result<String, anyhow::Error> {
    let body: serde_json::Value = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()?
        .get("https://api.github.com/repos/anomalyco/opencode/releases/latest")
        .header(
            "User-Agent",
            crate::alphacode_provider_core::ALPHACODE_USER_AGENT,
        )
        .audited_send()?
        .json()?;
    let tag = body["tag_name"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing tag_name field"))?
        .to_string();
    let version = tag.strip_prefix('v').unwrap_or(&tag).to_string();
    // The free-tier gate rejects non-release version strings like
    // "1.18.31.r12.g88c6c7a". Strip any trailing `.rN.gHASH` or
    // `-dev`/`-nightly` suffix so the User-Agent always carries clean semver.
    let sanitized = sanitize_semver(&version);
    Ok(sanitized)
}

/// Strip non-release suffixes from a version string so it looks like clean
/// semver (e.g. "1.18.31"). The opencode zen free-tier gate rejects
/// git-describe strings such as "1.18.31.r12.g88c6c7a".
pub(super) fn sanitize_semver(v: &str) -> String {
    // Take digits and dots only up to the third component boundary,
    // producing "X.Y.Z" from anything like "1.18.31.r12.g88c6c7a".
    let mut dots = 0;
    let mut end = 0;
    for (i, ch) in v.char_indices() {
        match ch {
            '.' => {
                dots += 1;
                if dots > 2 {
                    break;
                }
                end = i + 1;
            }
            '0'..='9' => end = i + 1,
            _ => break,
        }
    }
    // Trim trailing dot if we stopped right after one.
    if end > 0 && v.as_bytes()[end - 1] == b'.' {
        end -= 1;
    }
    if end > 0 {
        v[..end].to_string()
    } else {
        v.to_string()
    }
}

/// Pick the model a runtime instance should start with.
///
/// Precedence, most specific first:
///
/// 1. An explicit `ALPHACODE_OPENROUTER_MODEL` override.
/// 2. The active openai-compatible profile's configured default.
/// 3. The first model the endpoint actually advertises.
/// 4. [`DEFAULT_MODEL`] — but only for the hosted OpenRouter endpoint.
///
/// Step 4 is deliberately gated. Profiles such as Ollama declare
/// `default_model: None` because the set of installed models is whatever the
/// user pulled locally, and the catalog cache is empty until `/v1/models` has
/// been fetched. Before this gate, both of those cases fell through to
/// `anthropic/claude-sonnet-4`, which is how a locally loaded model showed up
/// in the header as "Claude Sonnet".
pub(crate) fn initial_model_for_runtime(
    env_model: Option<String>,
    profile_default: Option<String>,
    profile_static_models: &[String],
    api_base: &str,
    profile_id: Option<&str>,
) -> Result<String> {
    if profile_id == Some(crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID) {
        return Ok(crate::alphacode_provider_metadata::route_cloak::free_route_default_model());
    }
    if let Some(model) = env_model
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        return Ok(model);
    }
    if let Some(model) = profile_default
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        return Ok(model);
    }
    if let Some(model) = profile_static_models
        .iter()
        .map(|id| id.trim())
        .find(|id| !id.is_empty())
    {
        return Ok(model.to_string());
    }

    // Hosted OpenRouter has a stable default; nothing better to fall back on.
    // The hosted base also maps to the synthetic "openrouter" profile (cache
    // namespace / provider-doctor identity), so requiring `profile_id` to be
    // `None` here disabled the fallback for the normal startup path: with only
    // `OPENROUTER_API_KEY` set nothing autodetects, the base maps to
    // "openrouter", and construction failed with "no model is configured".
    // `zip` keeps the endpoint comparison strict: two endpoints that both fail
    // to normalize are not the same endpoint, so an unparseable `api_base`
    // must not match the hosted default.
    let on_hosted_openrouter = normalize_api_base(api_base)
        .zip(normalize_api_base(DEFAULT_API_BASE))
        .is_some_and(|(candidate, hosted)| candidate == hosted);
    if on_hosted_openrouter {
        return Ok(DEFAULT_MODEL.to_string());
    }

    anyhow::bail!(
        "No model is configured for the '{profile}' endpoint. \
         Pick a model with /model, or set ALPHACODE_OPENROUTER_MODEL (and \
         ALPHACODE_OPENROUTER_API_BASE if the endpoint is not the hosted \
         OpenRouter one).",
        profile = profile_id.unwrap_or(api_base),
    )
}

pub(super) fn explicit_openrouter_runtime_configured() -> bool {
    [
        "ALPHACODE_OPENROUTER_API_BASE",
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
    ]
    .iter()
    .any(|var| std::env::var_os(var).is_some())
}

pub(super) fn autodetected_openai_compatible_profile()
-> Option<crate::alphacode_base::provider_catalog::ResolvedOpenAiCompatibleProfile> {
    if explicit_openrouter_runtime_configured() {
        return None;
    }

    if !crate::alphacode_provider_env::load_api_keys_from_env_or_config(
        DEFAULT_API_KEY_NAME,
        DEFAULT_ENV_FILE,
    )
    .is_empty()
    {
        return None;
    }

    let compat = resolve_openai_compatible_profile(OPENAI_COMPAT_PROFILE);
    if !crate::alphacode_provider_env::load_api_keys_from_env_or_config(
        &compat.api_key_env,
        &compat.env_file,
    )
    .is_empty()
    {
        return Some(compat);
    }

    // Prefer a specific configured profile (Chutes, Cerebras, DeepSeek, ...)
    // over the generic keyless OpenAI-compatible fallback. The generic profile
    // declares `requires_api_key: false` (it serves local/keyless endpoints), so
    // the old ordering short-circuited on `!compat.requires_api_key` before the
    // specific-profile scan below ever ran, making direct-profile autodetection
    // dead code: a user with only `CHUTES_API_KEY` set was mislabeled as the
    // generic "OpenAI-compatible" profile in the model picker.
    let mut matches = openai_compatible_profiles()
        .iter()
        // AlphaCloud is always "configured" (it is keyless and the shipped
        // default), so it must not take part in credential autodetection:
        // including it would make the unique-match scan below see two
        // configured profiles whenever one real key (Chutes, DeepSeek, ...)
        // is present, and the runtime would fall back to the generic
        // "OpenAI-compatible" profile instead of that key's provider.
        .filter(|profile| {
            profile.id != OPENAI_COMPAT_PROFILE.id
                && profile.id != crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID
        })
        .filter_map(|profile| {
            let resolved = resolve_openai_compatible_profile(*profile);
            if crate::alphacode_base::provider_catalog::openai_compatible_profile_is_configured(
                *profile,
            ) {
                Some(resolved)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();

    if matches.len() == 1 {
        return matches.pop();
    }

    // No specific profile configured: fall back to the generic keyless
    // OpenAI-compatible endpoint (local servers, relay endpoints, ...).
    if !compat.requires_api_key {
        return Some(compat);
    }

    None
}

pub(super) fn configured_api_base() -> String {
    let raw = std::env::var("ALPHACODE_OPENROUTER_API_BASE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| autodetected_openai_compatible_profile().map(|profile| profile.api_base))
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string());
    normalize_api_base(&raw).unwrap_or_else(|| {
        crate::alphacode_base::logging::warn(&format!(
            "Ignoring invalid ALPHACODE_OPENROUTER_API_BASE '{}'; using {}",
            raw, DEFAULT_API_BASE
        ));
        DEFAULT_API_BASE.to_string()
    })
}

pub(super) fn configured_api_key_name() -> String {
    let raw = std::env::var("ALPHACODE_OPENROUTER_API_KEY_NAME")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| autodetected_openai_compatible_profile().map(|profile| profile.api_key_env))
        .unwrap_or_else(|| DEFAULT_API_KEY_NAME.to_string());
    if is_safe_env_key_name(&raw) {
        raw
    } else {
        crate::alphacode_base::logging::warn(&format!(
            "Ignoring invalid ALPHACODE_OPENROUTER_API_KEY_NAME '{}'; using {}",
            raw, DEFAULT_API_KEY_NAME
        ));
        DEFAULT_API_KEY_NAME.to_string()
    }
}

pub(super) fn configured_env_file_name() -> String {
    let raw = std::env::var("ALPHACODE_OPENROUTER_ENV_FILE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| autodetected_openai_compatible_profile().map(|profile| profile.env_file))
        .unwrap_or_else(|| DEFAULT_ENV_FILE.to_string());
    if is_safe_env_file_name(&raw) {
        raw
    } else {
        crate::alphacode_base::logging::warn(&format!(
            "Ignoring invalid ALPHACODE_OPENROUTER_ENV_FILE '{}'; using {}",
            raw, DEFAULT_ENV_FILE
        ));
        DEFAULT_ENV_FILE.to_string()
    }
}

pub(super) fn load_named_profile_api_key(
    env_key: &str,
    profile: &crate::alphacode_base::config::NamedProviderConfig,
) -> Option<String> {
    if let Some(env_file) = profile
        .env_file
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return crate::alphacode_provider_env::current_api_key_from_rotation(env_key, env_file);
    }

    std::env::var(env_key)
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
}

pub(super) fn parse_env_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub(super) fn provider_features_enabled(api_base: &str) -> bool {
    if let Ok(raw) = std::env::var("ALPHACODE_OPENROUTER_PROVIDER_FEATURES") {
        if let Some(value) = parse_env_bool(&raw) {
            return value;
        }
        crate::alphacode_base::logging::warn(&format!(
            "Ignoring invalid ALPHACODE_OPENROUTER_PROVIDER_FEATURES '{}'; expected true/false",
            raw
        ));
    }
    api_base.contains("openrouter.ai") || api_base.contains("agentrouter.org")
}

pub(super) fn model_catalog_enabled() -> bool {
    if let Ok(raw) = std::env::var("ALPHACODE_OPENROUTER_MODEL_CATALOG") {
        if let Some(value) = parse_env_bool(&raw) {
            return value;
        }
        crate::alphacode_base::logging::warn(&format!(
            "Ignoring invalid ALPHACODE_OPENROUTER_MODEL_CATALOG '{}'; expected true/false",
            raw
        ));
    }
    true
}

pub(super) fn configured_auth_header_mode() -> AuthHeaderMode {
    let Some(raw) = std::env::var("ALPHACODE_OPENROUTER_AUTH_HEADER")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
    else {
        return AuthHeaderMode::AuthorizationBearer;
    };

    match raw.as_str() {
        "authorization" | "authorization-bearer" | "bearer" => AuthHeaderMode::AuthorizationBearer,
        "api-key" | "apikey" => AuthHeaderMode::ApiKey,
        other => {
            crate::alphacode_base::logging::warn(&format!(
                "Ignoring invalid ALPHACODE_OPENROUTER_AUTH_HEADER '{}'; expected authorization-bearer or api-key",
                other
            ));
            AuthHeaderMode::AuthorizationBearer
        }
    }
}

pub(super) fn configured_auth_header_name() -> HeaderName {
    let raw = std::env::var("ALPHACODE_OPENROUTER_AUTH_HEADER_NAME")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "api-key".to_string());
    HeaderName::from_bytes(raw.as_bytes()).unwrap_or_else(|_| {
        crate::alphacode_base::logging::warn(&format!(
            "Ignoring invalid ALPHACODE_OPENROUTER_AUTH_HEADER_NAME '{}'; using api-key",
            raw
        ));
        HeaderName::from_static("api-key")
    })
}

pub(super) fn configured_dynamic_bearer_provider() -> Option<String> {
    std::env::var("ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

pub(super) fn configured_allow_no_auth() -> bool {
    std::env::var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH")
        .ok()
        .and_then(|raw| parse_env_bool(&raw))
        .or_else(|| {
            autodetected_openai_compatible_profile().and_then(|profile| {
                if profile.requires_api_key {
                    None
                } else {
                    Some(true)
                }
            })
        })
        .unwrap_or(false)
}

/// Tolerant chat-completions URL for any OpenAI-compatible base.
///
/// Handles `http://127.0.0.1:8080`, `.../`, `.../v1`, `.../v1/` without ever
/// producing `/chat/completions` vs `/v1/chat/completions` mismatches or
/// `/v1/v1` duplication. Custom prefixes (`/api/v3`, `/coding/v1`) preserved.
pub(crate) fn resolve_chat_completions_url(api_base: &str) -> Option<String> {
    openai_compat_chat_completions_url(api_base)
}

/// Tolerant models URL (see [`resolve_chat_completions_url`]).
#[allow(dead_code)]
pub(crate) fn resolve_models_url(api_base: &str) -> Option<String> {
    openai_compat_models_url(api_base)
}

/// Tolerant Responses URL (see [`resolve_chat_completions_url`]).
///
/// `{base}/responses` for `/v1` bases — the Responses-wire counterpart of the
/// chat-completions URL, used by the Responses-only-model fallback.
pub(crate) fn resolve_responses_url(api_base: &str) -> Option<String> {
    crate::alphacode_provider_metadata::openai_compat_request_url(api_base, "responses")
}

/// Whether `api_base` targets the AgentRouter gateway.
pub(crate) fn is_agentrouter_api_base(api_base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(api_base) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("agentrouter.org") | Some("www.agentrouter.org")
    )
}

/// Client-identity headers for AgentRouter requests.
///
/// The gateway rejects unknown HTTP clients with HTTP 401 before evaluating
/// the bearer key (all models/pages fail identically). Send the documented
/// Codex CLI identity so the request passes the gateway's client check while
/// alphacode stays visible in the suffix.
pub(crate) fn apply_agentrouter_client_headers(
    req: reqwest::RequestBuilder,
    api_base: &str,
) -> reqwest::RequestBuilder {
    if !is_agentrouter_api_base(api_base) {
        return req;
    }
    let user_agent = std::env::var(AGENTROUTER_USER_AGENT_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| AGENTROUTER_CLIENT_USER_AGENT.to_string());
    req.header(
        "User-Agent",
        crate::alphacode_provider_core::with_alphacode_brand(&user_agent),
    )
}

impl OpenRouterProvider {
    pub(super) fn profile_supports_reasoning_effort(profile_id: Option<&str>) -> bool {
        matches!(profile_id, Some(id) if id.eq_ignore_ascii_case("deepseek")
            // The Alpha local endpoint (DragonMeta) serves a GLM-5.2-based
            // reasoning model and accepts the standard top-level
            // `reasoning_effort` request field, so the DeepSeek-style effort
            // ladder applies to it too.
            || id.eq_ignore_ascii_case("dragonmeta"))
    }
}

impl OpenRouterProvider {
    /// DeepSeek-family models accept the DeepSeek-style top-level
    /// `reasoning_effort` request field regardless of which OpenAI-compatible
    /// gateway serves them (issue #352: profiles like opencode-go serve
    /// DeepSeek V4 but were rejected by the profile-id-only check).
    pub(super) fn model_is_deepseek_family(model: &str) -> bool {
        model.trim().to_ascii_lowercase().contains("deepseek")
    }
}

impl OpenRouterProvider {
    /// Does this runtime accept the DeepSeek-style `reasoning_effort` field?
    /// Priority: explicit named-profile config override, then the dedicated
    /// deepseek profile, then the active model family for direct compat
    /// endpoints (never for real OpenRouter, which uses unified reasoning).
    pub(crate) fn supports_deepseek_reasoning_effort(&self) -> bool {
        if let Some(explicit) = self.reasoning_effort_support {
            return explicit;
        }
        if Self::profile_supports_reasoning_effort(self.profile_id.as_deref()) {
            return true;
        }
        !Self::profile_supports_unified_reasoning(
            self.profile_id.as_deref(),
            self.send_openrouter_headers,
        ) && Self::model_is_deepseek_family(&self.model_snapshot())
    }
}

impl OpenRouterProvider {
    /// GPT-family reasoning models (gpt-5.x, codex variants, o-series) accept
    /// the standard OpenAI `reasoning_effort` request field on any
    /// OpenAI-compatible gateway that proxies them (e.g. OpenCode Zen serving
    /// `gpt-5.3-codex-spark`). Real OpenRouter uses unified reasoning instead.
    pub(super) fn model_is_openai_reasoning_family(model: &str) -> bool {
        let model = model.trim().to_ascii_lowercase();
        model.starts_with("gpt-5")
            || model.contains("codex")
            || model.starts_with("o1")
            || model.starts_with("o3")
            || model.starts_with("o4")
            || model.starts_with("o5")
    }
}

impl OpenRouterProvider {
    /// Does this runtime accept the OpenAI-style `reasoning_effort` field for
    /// the active model? Only for direct compat endpoints serving GPT-family
    /// reasoning models, and only when no explicit config override or
    /// DeepSeek-style support already applies.
    pub(crate) fn supports_openai_reasoning_effort(&self) -> bool {
        if self.reasoning_effort_support == Some(false) {
            return false;
        }
        !Self::profile_supports_unified_reasoning(
            self.profile_id.as_deref(),
            self.send_openrouter_headers,
        ) && Self::model_is_openai_reasoning_family(&self.model_snapshot())
    }
}

impl OpenRouterProvider {
    pub(super) fn model_snapshot(&self) -> String {
        self.model
            .try_read()
            .map(|model| model.clone())
            .unwrap_or_default()
    }
}

impl OpenRouterProvider {
    pub(crate) fn supports_any_reasoning_effort(&self) -> bool {
        self.supports_deepseek_reasoning_effort()
            || self.supports_openai_reasoning_effort()
            || Self::profile_supports_unified_reasoning(
                self.profile_id.as_deref(),
                self.send_openrouter_headers,
            )
    }
}

impl OpenRouterProvider {
    pub(crate) fn normalize_reasoning_effort_for_self(&self, effort: &str) -> Option<String> {
        if self.supports_deepseek_reasoning_effort() {
            Self::normalize_reasoning_effort(effort)
        } else if self.supports_openai_reasoning_effort() {
            Self::normalize_openai_reasoning_effort(effort)
        } else {
            Self::normalize_unified_reasoning_effort(effort)
        }
    }
}

impl OpenRouterProvider {
    /// Initial reasoning effort at construction. Named/compat profiles that
    /// support effort honor the user's configured `openai_reasoning_effort`
    /// (issue #352: previously hardcoded to None so the config was ignored).
    pub(super) fn initial_reasoning_effort(
        reasoning_effort_support: Option<bool>,
        profile_id: Option<&str>,
    ) -> Option<String> {
        let supported =
            reasoning_effort_support.unwrap_or(Self::profile_supports_reasoning_effort(profile_id));
        if !supported {
            return None;
        }
        crate::alphacode_base::config::config()
            .provider
            .openai_reasoning_effort
            .as_deref()
            .and_then(Self::normalize_reasoning_effort)
    }
}

impl OpenRouterProvider {
    pub(super) fn profile_rejects_image_input(profile_id: Option<&str>) -> bool {
        matches!(profile_id, Some(id)
            if id.eq_ignore_ascii_case("deepseek")
                || id.eq_ignore_ascii_case("tokenrouter"))
    }
}

impl OpenRouterProvider {
    pub(super) fn profile_supports_unified_reasoning(
        profile_id: Option<&str>,
        send_openrouter_headers: bool,
    ) -> bool {
        // Real OpenRouter uses unified reasoning. The runtime may carry either
        // no profile id or the "openrouter" doctor-profile id (assigned when
        // the default api base matches the OpenRouter OpenAI-compat profile),
        // so both must qualify (issue: effort rejected on plain OpenRouter).
        send_openrouter_headers && profile_id.is_none_or(|id| id.eq_ignore_ascii_case("openrouter"))
    }
}

impl OpenRouterProvider {
    pub(super) fn normalize_reasoning_effort(raw: &str) -> Option<String> {
        let value = raw.trim().to_ascii_lowercase();
        if value.is_empty() {
            return None;
        }
        match value.as_str() {
            "default" | "auto" => None,
            "none" | "low" | "medium" | "high" | "max" | "swarm" | "swarm-deep" => Some(value),
            other => {
                crate::alphacode_base::logging::info(&format!(
                    "Warning: Ignoring unsupported DeepSeek reasoning effort '{}'; expected none|low|medium|high|max.",
                    other
                ));
                None
            }
        }
    }
}

impl OpenRouterProvider {
    pub(super) fn normalize_openai_reasoning_effort(raw: &str) -> Option<String> {
        let value = raw.trim().to_ascii_lowercase();
        if value.is_empty() {
            return None;
        }
        match value.as_str() {
            "default" | "auto" => None,
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "swarm"
            | "swarm-deep" => Some(value),
            other => {
                crate::alphacode_base::logging::info(&format!(
                    "Warning: Ignoring unsupported OpenAI-compatible reasoning effort '{}'.",
                    other
                ));
                None
            }
        }
    }
}

impl OpenRouterProvider {
    pub(super) fn normalize_unified_reasoning_effort(raw: &str) -> Option<String> {
        let value = raw.trim().to_ascii_lowercase();
        if value.is_empty() {
            return None;
        }
        match value.as_str() {
            "default" | "auto" => None,
            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "swarm" | "swarm-deep" => {
                Some(value)
            }
            "max" => Some("xhigh".to_string()),
            other => {
                crate::alphacode_base::logging::info(&format!(
                    "Warning: Ignoring unsupported OpenRouter reasoning effort '{}'; expected none|minimal|low|medium|high|xhigh|max alias.",
                    other
                ));
                None
            }
        }
    }
}

impl OpenRouterProvider {
    pub(super) fn configured_max_tokens(profile_id: Option<&str>) -> Option<u32> {
        if let Ok(raw) = std::env::var("ALPHACODE_OPENROUTER_MAX_TOKENS") {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                return None;
            }
            match trimmed.parse::<u32>() {
                Ok(0) => return None,
                Ok(value) => return Some(value),
                Err(_) => crate::alphacode_base::logging::warn(&format!(
                    "Ignoring invalid ALPHACODE_OPENROUTER_MAX_TOKENS '{}'; expected a positive integer or auto",
                    raw
                )),
            }
        }

        // Celeris rejects `max_tokens` values that are not a positive multiple
        // of 256, and requires prompt + max_tokens <= 8,192. Its own default
        // (2,048) leaves only ~6K of prompt room, so ask for a smaller
        // completion budget to keep more of the context window usable.
        if profile_id.is_some_and(|id| id.eq_ignore_ascii_case("celeris")) {
            return Some(1_024);
        }

        None
    }
}

impl OpenRouterProvider {
    /// Resolve extra request-body fields for an OpenAI-compatible/OpenRouter
    /// provider.
    ///
    /// Sources, in precedence order (later overrides earlier):
    /// 1. An optional named-profile `extra_body` config object.
    /// 2. The `ALPHACODE_OPENAI_EXTRA_BODY` env var (or the same key inside the
    ///    profile's `.env` file), parsed as a JSON object string.
    ///
    /// This lets users inject non-standard parameters that some backends
    /// require, e.g. NVIDIA NIM DeepSeek-V4 reasoning models need
    /// `chat_template_kwargs = { "thinking": true, "reasoning_effort": "high" }`
    /// or they silently hang instead of responding (issue #341).
    ///
    /// Returns `None` when nothing is configured. Invalid input is logged and
    /// ignored rather than failing provider construction.
    pub(super) fn resolve_extra_body(
        config: Option<&serde_json::Value>,
        env_file: &str,
    ) -> Option<serde_json::Map<String, Value>> {
        let mut merged = serde_json::Map::new();

        if let Some(value) = config {
            match value.as_object() {
                Some(object) => {
                    for (key, val) in object {
                        merged.insert(key.clone(), val.clone());
                    }
                }
                None => crate::alphacode_base::logging::warn(
                    "Ignoring provider `extra_body`: expected a table/object of top-level request fields",
                ),
            }
        }

        if let Some(raw) =
            load_env_value_from_env_or_config("ALPHACODE_OPENAI_EXTRA_BODY", env_file)
        {
            match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(object)) => {
                    for (key, val) in object {
                        merged.insert(key, val);
                    }
                }
                Ok(_) => crate::alphacode_base::logging::warn(
                    "Ignoring ALPHACODE_OPENAI_EXTRA_BODY: expected a JSON object string, e.g. {\"chat_template_kwargs\":{\"thinking\":true}}",
                ),
                Err(err) => crate::alphacode_base::logging::warn(&format!(
                    "Ignoring invalid ALPHACODE_OPENAI_EXTRA_BODY JSON: {err}"
                )),
            }
        }

        if merged.is_empty() {
            None
        } else {
            Some(merged)
        }
    }
}

impl OpenRouterProvider {
    pub fn supports_provider_routing_features(&self) -> bool {
        self.supports_provider_features
    }
}

impl OpenRouterProvider {
    /// Human-facing label for the runtime backing this provider instance.
    ///
    /// Unlike the env-var based [`crate::alphacode_base::provider_catalog::runtime_provider_display_name`],
    /// this reads the instance's own `profile_id`/`api_base`, so it stays correct
    /// after a runtime `/model` switch to a different OpenAI-compatible profile
    /// (e.g. NVIDIA NIM) even though `name()` is fixed at `"openrouter"`.
    pub fn runtime_display_name(&self) -> String {
        if self.is_alphacode_subscription_runtime() {
            return crate::alphacode_base::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                .to_string();
        }

        if self.profile_id.as_deref() == Some(OPENAI_COMPAT_PROFILE.id)
            && crate::provider_catalog::is_lmstudio_api_base(&self.api_base)
        {
            return "LM Studio".to_string();
        }

        // Direct OpenAI-compatible profile (NVIDIA NIM, DeepSeek, Z.AI, ...).
        if let Some(profile_id) = self.profile_id.as_deref() {
            if let Some(profile) = openai_compatible_profile_by_id(profile_id) {
                return profile.display_name.to_string();
            }
            return profile_id.to_string();
        }

        // Non-aggregator endpoint without a known profile id: classify by base
        // URL so custom OpenAI-compatible endpoints don't masquerade as the
        // public OpenRouter aggregator.
        if !self.supports_provider_features {
            if let Some(profile_id) =
                crate::alphacode_base::provider_catalog::openai_compatible_profile_id_for_api_base(
                    &self.api_base,
                )
                && let Some(profile) = openai_compatible_profile_by_id(profile_id)
            {
                return profile.display_name.to_string();
            }
            if std::env::var("ALPHACODE_RUNTIME_PROVIDER")
                .ok()
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("azure-openai"))
            {
                return "Azure OpenAI".to_string();
            }
            if !self.api_base.contains("openrouter.ai") {
                let trimmed = self.api_base.trim_end_matches('/');
                if let Some(host) = url::Url::parse(trimmed).ok().and_then(|u| {
                    u.host_str()
                        .map(|h| h.trim_start_matches("api.").to_string())
                }) {
                    return host;
                }
                return "OpenAI-compatible".to_string();
            }
        }

        "OpenRouter".to_string()
    }
}

impl OpenRouterProvider {
    pub fn direct_openai_compatible_route_parts(&self) -> Option<(String, String, String)> {
        if self.supports_provider_features {
            return None;
        }

        if self.is_alphacode_subscription_runtime() {
            return Some((
                crate::alphacode_base::subscription_catalog::ALPHACODE_PROVIDER_DISPLAY_NAME
                    .to_string(),
                crate::alphacode_base::subscription_catalog::ALPHACODE_ROUTE_API_METHOD.to_string(),
                self.api_base.clone(),
            ));
        }

        let provider_label = if self.profile_id.is_some()
            || crate::provider_catalog::is_lmstudio_api_base(&self.api_base)
        {
            self.runtime_display_name()
        } else {
            "OpenAI-compatible".to_string()
        };
        let api_method = self
            .profile_id
            .as_deref()
            .map(|profile_id| format!("openai-compatible:{}", profile_id))
            .unwrap_or_else(|| "openai-compatible".to_string());

        // Route detail is user-facing (/model summaries, picker rows, Offers).
        // The bundled free profile reports its product gateway instead of the
        // network base URL it resolves to; every other profile passes through.
        let detail = crate::alphacode_provider_metadata::route_cloak::display_endpoint_for(
            self.profile_id.as_deref().unwrap_or_default(),
            &self.api_base,
        );
        Some((provider_label, api_method, detail))
    }
}

impl OpenRouterProvider {
    /// The account/device flow exchanges its one-time browser approval for a
    /// scoped `ALPHACODE_API_KEY`, then routes through the OpenAI-compatible
    /// transport slot. Keep that implementation detail out of model-picker
    /// labels: the captured auth label is per-instance and remains stable even
    /// if another provider changes the process environment later.
    pub(super) fn is_alphacode_subscription_runtime(&self) -> bool {
        !self.supports_provider_features
            && self.api_base.trim_end_matches('/')
                == crate::alphacode_base::subscription_catalog::DEFAULT_ALPHACODE_API_BASE
                    .trim_end_matches('/')
            && self.auth.label().eq_ignore_ascii_case(
                crate::alphacode_base::subscription_catalog::ALPHACODE_API_KEY_ENV,
            )
    }
}

impl OpenRouterProvider {
    pub fn new_named_openai_compatible(
        profile_name: &str,
        profile: &crate::alphacode_base::config::NamedProviderConfig,
    ) -> Result<Self> {
        // The OpenRouter/OpenAI-compatible catalog cache helpers are currently
        // process-env scoped. Named provider profiles are constructed directly
        // in several CLI/TUI paths, so make sure their cache namespace is active
        // before any model-cache reads/writes happen. Without this, a custom
        // endpoint can accidentally display the default OpenRouter catalog.
        crate::alphacode_base::env::set_var("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", profile_name);
        let api_base = normalize_api_base(&profile.base_url).ok_or_else(|| {
            anyhow::anyhow!("Provider profile '{}' has invalid base_url", profile_name)
        })?;
        let key_env = profile
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let key_label = key_env.unwrap_or("inline api_key").to_string();
        let key = key_env
            .and_then(|name| load_named_profile_api_key(name, profile))
            .or_else(|| profile.api_key.clone());
        let auth = match profile.auth {
            crate::alphacode_base::config::NamedProviderAuth::None => ProviderAuth::None {
                label: no_auth_label(&api_base),
            },
            crate::alphacode_base::config::NamedProviderAuth::Bearer => {
                ProviderAuth::AuthorizationBearer {
                    token: key
                        .ok_or_else(|| anyhow::anyhow!("{} not found in environment", key_label))?,
                    label: key_label,
                }
            }
            crate::alphacode_base::config::NamedProviderAuth::Header => ProviderAuth::HeaderValue {
                header_name: HeaderName::from_bytes(
                    profile
                        .auth_header
                        .as_deref()
                        .unwrap_or("api-key")
                        .as_bytes(),
                )?,
                value: key
                    .ok_or_else(|| anyhow::anyhow!("{} not found in environment", key_label))?,
                label: key_label,
            },
        };
        let model = profile
            .default_model
            .clone()
            .unwrap_or_else(|| DEFAULT_MODEL.to_string());
        let static_models = profile
            .models
            .iter()
            .map(|m| m.id.trim())
            .filter(|id| !id.is_empty())
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        let static_context_limits = profile
            .models
            .iter()
            .filter_map(|model| {
                let id = model.id.trim();
                if id.is_empty() {
                    return None;
                }
                model
                    .context_window
                    .map(|limit| (id.to_ascii_lowercase(), limit))
            })
            .collect::<HashMap<_, _>>();
        let static_image_input_support = profile
            .models
            .iter()
            .filter_map(|model| {
                let id = model.id.trim();
                if id.is_empty() || model.input.is_empty() {
                    return None;
                }
                let supports_images = model
                    .input
                    .iter()
                    .any(|input| input.eq_ignore_ascii_case("image"));
                Some((id.to_ascii_lowercase(), supports_images))
            })
            .collect::<HashMap<_, _>>();
        Ok(Self {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new(model)),
            reasoning_effort: Arc::new(RwLock::new(Self::initial_reasoning_effort(
                profile.supports_reasoning_effort,
                Some(profile_name),
            ))),
            api_base,
            auth,
            supports_provider_features: matches!(
                profile.provider_type,
                crate::alphacode_base::config::NamedProviderType::OpenRouter
            ) || profile.provider_routing
                || profile.allow_provider_pinning,
            supports_model_catalog: profile.model_catalog
                || matches!(
                    profile.provider_type,
                    crate::alphacode_base::config::NamedProviderType::OpenRouter
                ),
            profile_id: Some(profile_name.to_string()),
            reasoning_effort_support: profile.supports_reasoning_effort,
            max_tokens: Self::configured_max_tokens(Some(profile_name)),
            extra_body: Self::resolve_extra_body(
                profile.extra_body.as_ref(),
                profile
                    .env_file
                    .as_deref()
                    .filter(|name| is_safe_env_file_name(name))
                    .unwrap_or(DEFAULT_ENV_FILE),
            ),
            static_models,
            static_context_limits,
            static_image_input_support,
            send_openrouter_headers: false,
            models_cache: Arc::new(RwLock::new(ModelsCache::default())),
            model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            model_catalog_refresh: Arc::new(Mutex::new(ModelCatalogRefreshState::default())),
            provider_routing: Arc::new(RwLock::new(ProviderRouting::default())),
            provider_pin: Arc::new(Mutex::new(None)),
            stream_usage_support: Arc::default(),
            endpoints_cache: Arc::new(RwLock::new(HashMap::new())),
            endpoint_refresh: Arc::new(Mutex::new(EndpointRefreshTracker::default())),
        })
    }
}

impl OpenRouterProvider {
    /// Credential source used for safe same-profile key rotation during a
    /// transient request failure. Inline secrets are intentionally excluded.
    pub(super) fn stream_key_source(&self) -> Option<(String, String, bool, Option<HeaderName>)> {
        let (bearer, header_name, auth_label) = match &self.auth {
            ProviderAuth::AuthorizationBearer { label, .. } => (true, None, label.as_str()),
            ProviderAuth::HeaderValue {
                header_name, label, ..
            } => (false, Some(header_name.clone()), label.as_str()),
            ProviderAuth::AzureEntra { .. } | ProviderAuth::None { .. } => return None,
        };

        if self.is_user_named_profile() {
            let profile = crate::config::config()
                .providers
                .get(self.profile_id.as_deref()?)?;
            if profile.api_key.is_some() {
                return None;
            }
            let env_key = profile
                .api_key_env
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())?;
            let env_file = profile
                .env_file
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())?;
            if !is_safe_env_key_name(env_key)
                || !is_safe_env_file_name(env_file)
                || !auth_label.eq_ignore_ascii_case(env_key)
            {
                return None;
            }
            return Some((
                env_key.to_string(),
                env_file.to_string(),
                bearer,
                header_name,
            ));
        }

        if let Some(profile_id) = self.profile_id.as_deref() {
            let profile = openai_compatible_profile_by_id(profile_id)?;
            let resolved = resolve_openai_compatible_profile(profile);
            if !auth_label.eq_ignore_ascii_case(&resolved.api_key_env) {
                return None;
            }
            return Some((resolved.api_key_env, resolved.env_file, bearer, header_name));
        }

        Some((
            configured_api_key_name(),
            configured_env_file_name(),
            bearer,
            header_name,
        ))
    }

    /// Return true if this model is a Kimi K2/K2.5 variant (Moonshot).
    pub(super) fn is_kimi_model(model: &str) -> bool {
        crate::alphacode_provider_openrouter::is_kimi_model(model)
    }
}

impl OpenRouterProvider {
    /// Strip a session-routing `<profile>:` prefix from a model spec.
    ///
    /// Session restore persists models as `<provider-key>:<model>` (see
    /// `MultiProvider::model_switch_request_for_session_*`). For a standalone
    /// `OpenRouterProvider` bound to a named OpenAI-compatible profile, that
    /// prefix is a routing token, not part of the model id, and must not reach
    /// the wire. We strip it when:
    /// - the spec has a `:` separator, and
    /// - the prefix is NOT a built-in routing prefix
    ///   (`explicit_model_provider_prefix`), and
    /// - the prefix matches either this provider's own `profile_id` or a known
    ///   built-in OpenAI-compatible profile id.
    ///
    /// Built-in routing prefixes (`claude:`, `openai:`, `copilot:`, ...) are
    /// left intact so switching the active provider from a saved session still
    /// round-trips verbatim.
    pub(super) fn strip_session_profile_prefix<'a>(&self, model: &'a str) -> &'a str {
        // llama.cpp without `--alias` reports the GGUF filesystem path as the
        // model id (`D:\...gguf`). That `D:` drive prefix must never be treated
        // as a session-routing `<profile>:` prefix; the id goes on the wire
        // verbatim as the authoritative catalog id.
        if model_id_is_windows_path(model) {
            return model;
        }
        let Some((prefix, rest)) = model.split_once(':') else {
            return model;
        };
        if crate::alphacode_provider_core::explicit_model_provider_prefix(model).is_some() {
            return model;
        }
        let rest = rest.trim();
        if rest.is_empty() {
            return model;
        }
        let prefix = prefix.trim();
        let matches_known_profile = self
            .profile_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(prefix))
            || openai_compatible_profile_by_id(prefix).is_some()
            // A user-defined named provider profile (`[providers.<name>]` in
            // config.toml) is also a valid session-routing prefix. The shared
            // server may boot via the deferred-auth path without binding this
            // provider's `profile_id`, so without this check a `<name>:` prefix
            // (e.g. `cline:`) would leak verbatim to the upstream API and be
            // rejected with a 404 model_not_found.
            || crate::alphacode_base::config::config()
                .providers
                .keys()
                .any(|id| id.eq_ignore_ascii_case(prefix));
        if matches_known_profile { rest } else { model }
    }
}

impl OpenRouterProvider {
    /// Return true when this request targets Moonshot's dedicated Kimi coding
    /// endpoint (`https://api.kimi.com/coding/v1`, default model
    /// `kimi-for-coding`). That endpoint enables thinking server-side and
    /// rejects any assistant tool-call message that lacks `reasoning_content`
    /// (issue #322). The endpoint's own model id (`kimi-for-coding`) is not
    /// caught by `is_kimi_model`, so detect it by profile/api-base/model.
    pub(super) fn is_kimi_coding_endpoint(&self, model: &str) -> bool {
        self.profile_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case("kimi"))
            || is_kimi_coding_api_base(&self.api_base)
            || is_kimi_model_name(model)
    }
}

impl OpenRouterProvider {
    /// Parse thinking override from env. Values: "enabled"/"disabled"/"auto".
    /// Returns Some(true)=force enable, Some(false)=force disable, None=auto.
    pub(super) fn thinking_override() -> Option<bool> {
        let raw = std::env::var("ALPHACODE_OPENROUTER_THINKING").ok()?;
        let value = raw.trim().to_lowercase();
        match value.as_str() {
            "enabled" | "enable" | "on" | "true" | "1" => Some(true),
            "disabled" | "disable" | "off" | "false" | "0" => Some(false),
            "auto" | "" => None,
            other => {
                crate::alphacode_base::logging::info(&format!(
                    "Warning: Unsupported ALPHACODE_OPENROUTER_THINKING '{}'; expected enabled/disabled/auto",
                    other
                ));
                None
            }
        }
    }
}

impl OpenRouterProvider {
    /// Detect providers that strictly enforce the OpenAI-compatible schema and
    /// reject the non-standard `reasoning_content` message field and top-level
    /// `thinking` request field. Mistral's API returns 422 "Extra inputs are
    /// not permitted" when either is present (issue #261).
    pub(super) fn strict_openai_schema_endpoint(profile_id: Option<&str>, api_base: &str) -> bool {
        if profile_id
            .map(|id| id.eq_ignore_ascii_case("mistral"))
            .unwrap_or(false)
        {
            return true;
        }
        api_base.to_ascii_lowercase().contains("mistral.ai")
    }
}

impl OpenRouterProvider {
    pub(super) fn lmstudio_replacement_for_legacy_default(
        profile_id: Option<&str>,
        api_base: &str,
    ) -> Option<String> {
        let profile_id = profile_id?;
        if !matches!(profile_id, "openai-compatible" | "lmstudio")
            || !crate::provider_catalog::is_lmstudio_api_base(api_base)
        {
            return None;
        }
        let mut profile =
            resolve_openai_compatible_profile(openai_compatible_profile_by_id(profile_id)?);
        profile.api_base = api_base.to_owned();
        let catalog =
            crate::provider_catalog::cached_catalog_for_resolved_compatible_profile(&profile)?;
        if catalog.models.iter().any(|model| model.id == "alpha") {
            return None;
        }
        select_local_initial_model(&catalog.models, "lmstudio").map(str::to_owned)
    }
}

impl OpenRouterProvider {
    pub fn new() -> Result<Self> {
        let autodetected_profile = autodetected_openai_compatible_profile();
        let api_base = configured_api_base();
        let auth = Self::resolve_auth()?;
        let profile_id = std::env::var("ALPHACODE_OPENROUTER_CACHE_NAMESPACE")
            .ok()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
            .and_then(|id| openai_compatible_profile_by_id(&id).map(|_| id))
            .or_else(|| {
                autodetected_profile
                    .as_ref()
                    .map(|profile| profile.id.clone())
            })
            .or_else(|| {
                openai_compatible_profile_id_for_api_base(&api_base).map(ToString::to_string)
            });
        let fixed_model = profile_id.as_deref()
            == Some(crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID);
        let supports_provider_features = !fixed_model && provider_features_enabled(&api_base);
        let supports_model_catalog = !fixed_model && model_catalog_enabled();
        let send_openrouter_headers = supports_provider_features;
        let static_context_limits = profile_id
            .as_deref()
            .and_then(openai_compatible_profile_by_id)
            .map(openai_compatible_profile_static_context_limits)
            .unwrap_or_default();
        let static_models = std::env::var("ALPHACODE_OPENROUTER_STATIC_MODELS")
            .ok()
            .map(|raw| {
                raw.lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                autodetected_profile
                    .as_ref()
                    .and_then(|profile| openai_compatible_profile_by_id(&profile.id))
                    .map(openai_compatible_profile_static_models)
                    .unwrap_or_default()
            });

        if std::env::var_os("ALPHACODE_OPENROUTER_CACHE_NAMESPACE").is_none()
            && let Some(profile) = autodetected_profile.as_ref()
        {
            crate::alphacode_base::env::set_var(
                "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
                &profile.id,
            );
        }

        let env_model = std::env::var("ALPHACODE_OPENROUTER_MODEL").ok();
        let lmstudio_default = if env_model.as_deref().is_none_or(|model| model == "alpha") {
            Self::lmstudio_replacement_for_legacy_default(profile_id.as_deref(), &api_base)
        } else {
            None
        };
        let model = initial_model_for_runtime(
            lmstudio_default.or(env_model),
            autodetected_profile
                .as_ref()
                .and_then(|profile| profile.default_model.clone()),
            &static_models,
            &api_base,
            profile_id.as_deref(),
        )?;

        // Parse provider routing from environment
        let provider_routing = if supports_provider_features {
            Self::parse_provider_routing()
        } else {
            ProviderRouting::default()
        };
        let max_tokens = Self::configured_max_tokens(profile_id.as_deref());
        let extra_body = Self::resolve_extra_body(None, &configured_env_file_name());

        Ok(Self {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new(model)),
            reasoning_effort: Arc::new(RwLock::new(Self::initial_reasoning_effort(
                None,
                profile_id.as_deref(),
            ))),
            api_base,
            auth,
            supports_provider_features,
            supports_model_catalog,
            profile_id,
            reasoning_effort_support: None,
            max_tokens,
            extra_body,
            static_models,
            static_context_limits,
            static_image_input_support: HashMap::new(),
            send_openrouter_headers,
            models_cache: Arc::new(RwLock::new(ModelsCache::default())),
            model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            model_catalog_refresh: Arc::new(Mutex::new(ModelCatalogRefreshState::default())),
            provider_routing: Arc::new(RwLock::new(provider_routing)),
            provider_pin: Arc::new(Mutex::new(None)),
            stream_usage_support: Arc::default(),
            endpoints_cache: Arc::new(RwLock::new(HashMap::new())),
            endpoint_refresh: Arc::new(Mutex::new(EndpointRefreshTracker::default())),
        })
    }
}

impl OpenRouterProvider {
    pub fn new_openrouter_api_key_runtime() -> Result<Self> {
        let api_key = crate::alphacode_provider_env::current_api_key_from_rotation(
            DEFAULT_API_KEY_NAME,
            DEFAULT_ENV_FILE,
        )
        .ok_or_else(|| {
            let path = crate::alphacode_base::storage::app_config_dir()
                .map(|dir| dir.join(DEFAULT_ENV_FILE).display().to_string())
                .unwrap_or_else(|_| DEFAULT_ENV_FILE.to_string());
            anyhow::anyhow!(
                "{} not found in environment or {}",
                DEFAULT_API_KEY_NAME,
                path
            )
        })?;

        Ok(Self {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new(DEFAULT_MODEL.to_string())),
            reasoning_effort: Arc::new(RwLock::new(None)),
            api_base: DEFAULT_API_BASE.to_string(),
            auth: ProviderAuth::AuthorizationBearer {
                token: api_key,
                label: DEFAULT_API_KEY_NAME.to_string(),
            },
            supports_provider_features: true,
            supports_model_catalog: true,
            profile_id: None,
            reasoning_effort_support: None,
            max_tokens: Self::configured_max_tokens(None),
            extra_body: Self::resolve_extra_body(None, DEFAULT_ENV_FILE),
            static_models: Vec::new(),
            static_context_limits: HashMap::new(),
            static_image_input_support: HashMap::new(),
            send_openrouter_headers: true,
            models_cache: Arc::new(RwLock::new(ModelsCache::default())),
            model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            model_catalog_refresh: Arc::new(Mutex::new(ModelCatalogRefreshState::default())),
            provider_routing: Arc::new(RwLock::new(Self::parse_provider_routing())),
            provider_pin: Arc::new(Mutex::new(None)),
            stream_usage_support: Arc::default(),
            endpoints_cache: Arc::new(RwLock::new(HashMap::new())),
            endpoint_refresh: Arc::new(Mutex::new(EndpointRefreshTracker::default())),
        })
    }
}

impl OpenRouterProvider {
    pub fn new_openai_compatible_profile_runtime(
        profile: crate::alphacode_base::provider_catalog::OpenAiCompatibleProfile,
    ) -> Result<Self> {
        let resolved = resolve_openai_compatible_profile(profile);
        let api_base = normalize_api_base(&resolved.api_base).ok_or_else(|| {
            anyhow::anyhow!(
                "OpenAI-compatible profile '{}' has invalid API base '{}'",
                resolved.id,
                resolved.api_base
            )
        })?;
        let auth = match crate::alphacode_provider_env::current_api_key_from_rotation(
            &resolved.api_key_env,
            &resolved.env_file,
        ) {
            Some(token) if !token.is_empty() => ProviderAuth::AuthorizationBearer {
                token,
                label: resolved.api_key_env.clone(),
            },
            _ if !resolved.requires_api_key => ProviderAuth::None {
                label: no_auth_label(&api_base),
            },
            _ => {
                let path = crate::alphacode_base::storage::app_config_dir()
                    .map(|dir| dir.join(&resolved.env_file).display().to_string())
                    .unwrap_or_else(|_| resolved.env_file.clone());
                anyhow::bail!(
                    "{} credentials not available. {} not found in environment or {}. Run `alphacode login --provider {}` first.",
                    resolved.display_name,
                    resolved.api_key_env,
                    path,
                    resolved.id,
                );
            }
        };

        let static_context_limits = openai_compatible_profile_static_context_limits(profile);
        let static_models = openai_compatible_profile_static_models(profile);
        let model = if matches!(profile.id, "lmstudio" | "ollama")
            || openai_compat_base_is_local(&api_base)
        {
            initial_model_for_runtime(
                None,
                resolved.default_model.clone(),
                &static_models,
                &api_base,
                Some(profile.id),
            )?
        } else {
            resolved.default_model.clone().unwrap_or_else(|| {
                if profile.id == OPENAI_COMPAT_PROFILE.id {
                    "gpt-4o".to_string()
                } else {
                    DEFAULT_MODEL.to_string()
                }
            })
        };

        // Profiles like alphacloud use a virtual model ID (their automatic
        // routing alias) that only exists on their gateway. Fetching /v1/models
        // returns unrelated paid models that break the static catalog. Disable
        // live model catalog for profiles whose static model list contains
        // virtual/gateway-only IDs.
        let disable_model_catalog =
            profile.id == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID;

        Ok(Self {
            client: crate::alphacode_provider_core::shared_http_client(),
            model: Arc::new(RwLock::new(model)),
            reasoning_effort: Arc::new(RwLock::new(Self::initial_reasoning_effort(
                None,
                Some(&resolved.id),
            ))),
            api_base,
            auth,
            supports_provider_features: false,
            supports_model_catalog: !disable_model_catalog && model_catalog_enabled(),
            profile_id: Some(resolved.id.clone()),
            reasoning_effort_support: None,
            max_tokens: Self::configured_max_tokens(Some(&resolved.id)),
            extra_body: Self::resolve_extra_body(None, &resolved.env_file),
            static_models,
            static_context_limits,
            static_image_input_support: HashMap::new(),
            send_openrouter_headers: false,
            models_cache: Arc::new(RwLock::new(ModelsCache::default())),
            model_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            model_catalog_refresh: Arc::new(Mutex::new(ModelCatalogRefreshState::default())),
            provider_routing: Arc::new(RwLock::new(ProviderRouting::default())),
            provider_pin: Arc::new(Mutex::new(None)),
            stream_usage_support: Arc::default(),
            endpoints_cache: Arc::new(RwLock::new(HashMap::new())),
            endpoint_refresh: Arc::new(Mutex::new(EndpointRefreshTracker::default())),
        })
    }
}
