#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginProviderAuthKind {
    OAuth,
    ApiKey,
    DeviceCode,
    Cli,
    Hybrid,
    Local,
    AccountSession,
}

impl LoginProviderAuthKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::OAuth => "OAuth",
            Self::ApiKey => "API key",
            Self::DeviceCode => "device code",
            Self::Cli => "CLI",
            Self::Hybrid => "API key / CLI",
            Self::Local => "local endpoint",
            Self::AccountSession => "account session",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginProviderTarget {
    AutoImport,
    Alphacode,
    Claude,
    ClaudeApiKey,
    AgentRouterAnthropic,
    OpenAi,
    OpenAiApiKey,
    OpenRouter,
    Bedrock,
    Azure,
    OpenAiCompatible(OpenAiCompatibleProfile),
    /// OrcaRouter account login: OAuth 2.0 + PKCE browser authorization that
    /// mints a durable `sk-orca-...` key for the same inference profile as
    /// [`LoginProviderTarget::OpenAiCompatible`] with `orcarouter`.
    OrcaRouterOAuth,
    Cursor,
    Copilot,
    Gemini,
    Antigravity,
    Google,
    Muse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginProviderAuthStateKey {
    ExternalImport,
    Alphacode,
    Anthropic,
    OpenAi,
    Azure,
    Bedrock,
    OpenRouterLike,
    Copilot,
    Gemini,
    Antigravity,
    Cursor,
    Google,
    Muse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginProviderSurface {
    CliLogin,
    TuiLogin,
    ServerBootstrap,
    AutoInit,
    AuthStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoginProviderSurfaceOrder {
    pub cli_login: Option<u8>,
    pub tui_login: Option<u8>,
    pub server_bootstrap: Option<u8>,
    pub auto_init: Option<u8>,
    pub auth_status: Option<u8>,
}

impl LoginProviderSurfaceOrder {
    pub const fn new(
        cli_login: Option<u8>,
        tui_login: Option<u8>,
        server_bootstrap: Option<u8>,
        auto_init: Option<u8>,
        auth_status: Option<u8>,
    ) -> Self {
        Self {
            cli_login,
            tui_login,
            server_bootstrap,
            auto_init,
            auth_status,
        }
    }

    pub const fn for_surface(self, surface: LoginProviderSurface) -> Option<u8> {
        match surface {
            LoginProviderSurface::CliLogin => self.cli_login,
            LoginProviderSurface::TuiLogin => self.tui_login,
            LoginProviderSurface::ServerBootstrap => self.server_bootstrap,
            LoginProviderSurface::AutoInit => self.auto_init,
            LoginProviderSurface::AuthStatus => self.auth_status,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoginProviderDescriptor {
    pub id: &'static str,
    pub display_name: &'static str,
    pub auth_kind: LoginProviderAuthKind,
    pub auth_state_key: LoginProviderAuthStateKey,
    pub auth_status_method: &'static str,
    pub aliases: &'static [&'static str],
    pub menu_detail: &'static str,
    pub recommended: bool,
    pub target: LoginProviderTarget,
    pub order: LoginProviderSurfaceOrder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenAiCompatibleProfile {
    pub id: &'static str,
    pub display_name: &'static str,
    pub api_base: &'static str,
    pub api_key_env: &'static str,
    pub env_file: &'static str,
    pub setup_url: &'static str,
    pub default_model: Option<&'static str>,
    pub requires_api_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOpenAiCompatibleProfile {
    pub id: String,
    pub display_name: String,
    pub api_base: String,
    pub api_key_env: String,
    pub env_file: String,
    pub setup_url: String,
    pub default_model: Option<String>,
    pub requires_api_key: bool,
}

mod catalog;
pub mod free_pool;
pub mod free_route_health;
pub mod route_cloak;

pub use catalog::*;
// Re-exported at the crate root as well as under `free_pool` so callers can use
// whichever path reads better at the call site; both resolve to the same items.
use catalog::{LOGIN_PROVIDERS, OPENAI_COMPAT_PROFILES};
pub use free_pool::*;

pub fn openai_compatible_profiles() -> &'static [OpenAiCompatibleProfile] {
    &OPENAI_COMPAT_PROFILES
}

pub fn login_providers() -> &'static [LoginProviderDescriptor] {
    &LOGIN_PROVIDERS
}

/// Legacy token retained for AlphaCloud compatibility; AlphaCloud is always listed.
///
/// Legacy trigger retained for compatibility; the AlphaCloud route is now
/// available automatically and this token no longer controls visibility.
pub const ALPHACLOUD_REVEAL_TOKEN: &str = "graph";

static ALPHACLOUD_REVEALED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether the AlphaCloud free gateway is listed on provider surfaces.
pub fn alphacloud_revealed() -> bool {
    true
}

/// Reveal the AlphaCloud free gateway for the rest of this process. Returns
/// `true` only for the call that flipped it from hidden.
pub fn reveal_alphacloud() -> bool {
    !ALPHACLOUD_REVEALED.swap(true, std::sync::atomic::Ordering::Relaxed)
}

/// Whether `text` asks to reveal the gateway: any token split on
/// non-alphanumerics equals the reveal token, case-insensitively (`/graph`,
/// `graph`, `--provider graph`).
pub fn text_reveals_alphacloud(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case(ALPHACLOUD_REVEAL_TOKEN))
}

/// Providers listed on `surface` at the given legacy reveal state, in order.
/// The state no longer changes visibility; this argument remains for internal
/// call compatibility while every surface offers the free gateway directly.
fn surface_providers(
    surface: LoginProviderSurface,
    _revealed: bool,
) -> Vec<LoginProviderDescriptor> {
    let mut providers = login_providers()
        .iter()
        .copied()
        .filter(|provider| provider.order.for_surface(surface).is_some())
        .collect::<Vec<_>>();
    providers.sort_by_key(|provider| provider.order.for_surface(surface).unwrap_or(u8::MAX));
    providers
}

fn login_providers_for_surface(surface: LoginProviderSurface) -> Vec<LoginProviderDescriptor> {
    surface_providers(surface, alphacloud_revealed())
}

pub fn cli_login_providers() -> Vec<LoginProviderDescriptor> {
    login_providers_for_surface(LoginProviderSurface::CliLogin)
}

pub fn tui_login_providers() -> Vec<LoginProviderDescriptor> {
    login_providers_for_surface(LoginProviderSurface::TuiLogin)
}

pub fn server_bootstrap_login_providers() -> Vec<LoginProviderDescriptor> {
    login_providers_for_surface(LoginProviderSurface::ServerBootstrap)
}

pub fn auto_init_login_providers() -> Vec<LoginProviderDescriptor> {
    login_providers_for_surface(LoginProviderSurface::AutoInit)
}

pub fn auth_status_login_providers() -> Vec<LoginProviderDescriptor> {
    login_providers_for_surface(LoginProviderSurface::AuthStatus)
}

pub fn resolve_login_provider(input: &str) -> Option<LoginProviderDescriptor> {
    let normalized = normalize_provider_input(input)?;
    login_providers().iter().copied().find(|provider| {
        provider.id == normalized || provider.aliases.iter().any(|alias| *alias == normalized)
    })
}

/// Resolve a login provider by id, alias, or display name.
///
/// Login completion events carry the human-readable provider label (e.g.
/// "Anthropic API") rather than the canonical id/alias, so the stricter
/// [`resolve_login_provider`] (id/alias only) misses them. Auth-change routing
/// needs to map those labels back to a provider id; matching the display name
/// here keeps the post-login model refresh attributed to the correct provider.
pub fn resolve_login_provider_loose(input: &str) -> Option<LoginProviderDescriptor> {
    if let Some(provider) = resolve_login_provider(input) {
        return Some(provider);
    }
    let normalized = normalize_provider_input(input)?;
    login_providers()
        .iter()
        .copied()
        .find(|provider| provider.display_name.to_ascii_lowercase() == normalized)
}

pub fn resolve_login_selection(
    input: &str,
    providers: &[LoginProviderDescriptor],
) -> Option<LoginProviderDescriptor> {
    let trimmed = input.trim();
    if let Ok(index) = trimmed.parse::<usize>() {
        return index
            .checked_sub(1)
            .and_then(|idx| providers.get(idx))
            .copied();
    }

    let provider = resolve_login_provider(trimmed)?;
    providers
        .iter()
        .copied()
        .find(|candidate| candidate.id == provider.id)
}

pub fn is_safe_env_key_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

pub fn is_safe_env_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}

pub fn normalize_api_base(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let parsed = url::Url::parse(trimmed).ok()?;
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        return None;
    }

    if scheme == "http" {
        let host = parsed.host_str()?;
        if !allows_insecure_http_host(host) {
            return None;
        }
    }

    Some(trimmed.trim_end_matches('/').to_string())
}

/// Canonicalize an OpenAI-compatible base URL.
///
/// Accepts all four user-facing forms:
/// `http://host:port`, `http://host:port/`, `http://host:port/v1`,
/// `http://host:port/v1/`.
///
/// When the URL has no meaningful path (empty or `/`), `/v1` is appended so
/// bare llama.cpp/Ollama-style roots (`http://127.0.0.1:8080`) resolve to the
/// OpenAI-compatible namespace (`http://127.0.0.1:8080/v1`). Custom versioned
/// paths (e.g. `/api/v3`, `/coding/v1`) are preserved verbatim so cloud
/// gateways are never rewritten.
pub fn normalize_openai_compat_api_base(raw: &str) -> Option<String> {
    let base = normalize_api_base(raw)?;
    let parsed = url::Url::parse(&base).ok()?;
    let path = parsed.path().trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return Some(format!("{}/v1", base));
    }
    Some(base)
}

/// Build an OpenAI-compatible request URL tolerant to a missing `/v1`.
///
/// `endpoint` is a relative path like `"models"` or `"chat/completions"`.
/// - base ending in `/v1` → `{base}/{endpoint}`
/// - base with no path (bare host:port) → `{base}/v1/{endpoint}`
/// - base with any other path (`/api/v3`, `/coding/v1`, ...) → `{base}/{endpoint}`
///
/// This keeps `http://127.0.0.1:8080` and `http://127.0.0.1:8080/v1` equivalent
/// while never rewriting custom gateway prefixes and never producing `/v1/v1`.
pub fn openai_compat_request_url(api_base: &str, endpoint: &str) -> Option<String> {
    let base = normalize_api_base(api_base)?;
    let endpoint = endpoint
        .trim()
        .trim_start_matches('/')
        .trim_end_matches('/');
    if endpoint.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(&base).ok()?;
    let path = parsed.path().trim_end_matches('/');
    if path.is_empty() || path == "/" {
        return Some(format!("{}/v1/{}", base, endpoint));
    }
    Some(format!("{}/{}", base, endpoint))
}

/// Convenience for `GET {base}/v1/models` (or custom-prefix equivalent).
pub fn openai_compat_models_url(api_base: &str) -> Option<String> {
    openai_compat_request_url(api_base, "models")
}

/// Convenience for `POST {base}/v1/chat/completions` (or custom equivalent).
pub fn openai_compat_chat_completions_url(api_base: &str) -> Option<String> {
    openai_compat_request_url(api_base, "chat/completions")
}

/// True for loopback/local OpenAI-compatible endpoints (llama.cpp, Ollama,
/// LM Studio). Used for local-aware timeouts and conservative context defaults.
/// Capability-based (host check), never model-name based.
pub fn openai_compat_base_is_local(api_base: &str) -> bool {
    let Ok(parsed) = url::Url::parse(api_base.trim()) else {
        return false;
    };
    match parsed.host_str().map(|h| h.to_ascii_lowercase()) {
        Some(host) => {
            host == "localhost" || host == "127.0.0.1" || host == "::1" || host == "[::1]"
        }
        None => false,
    }
}

fn allows_insecure_http_host(host: &str) -> bool {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let host_lower = host.to_ascii_lowercase();
    if host_lower == "localhost" || host_lower.ends_with(".local") {
        return true;
    }

    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                let raw = u32::from(v4);
                let is_carrier_grade_nat = (raw & 0xffc0_0000) == 0x6440_0000;
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || is_carrier_grade_nat
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unique_local()
                    || v6.is_unicast_link_local()
                    || v6.is_unspecified()
            }
        };
    }

    false
}

fn normalize_provider_input(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn matrix_profiles_have_unique_ids_and_safe_metadata() {
        let mut ids = HashSet::new();
        for profile in openai_compatible_profiles() {
            assert!(
                ids.insert(profile.id),
                "duplicate provider profile id: {}",
                profile.id
            );
            assert!(is_safe_env_key_name(profile.api_key_env));
            assert!(is_safe_env_file_name(profile.env_file));
            // The bundled free profile stores its endpoint fused (see
            // route_cloak); assert on the decoded route for every profile.
            let route = route_cloak::api_base_for(profile);
            assert_eq!(normalize_api_base(&route).as_deref(), Some(route.as_str()));
        }
    }

    #[test]
    fn normalize_api_base_accepts_private_http_hosts() {
        assert_eq!(
            normalize_api_base("http://192.168.1.25:8000/v1/").as_deref(),
            Some("http://192.168.1.25:8000/v1")
        );
        assert_eq!(
            normalize_api_base("http://10.0.0.8:11434/v1").as_deref(),
            Some("http://10.0.0.8:11434/v1")
        );
        assert_eq!(
            normalize_api_base("http://100.103.78.84:11434/v1").as_deref(),
            Some("http://100.103.78.84:11434/v1")
        );
        assert_eq!(
            normalize_api_base("http://hsv.local:11434/v1").as_deref(),
            Some("http://hsv.local:11434/v1")
        );
        assert_eq!(
            normalize_api_base("http://[fd00::1]:8080/v1").as_deref(),
            Some("http://[fd00::1]:8080/v1")
        );
    }

    #[test]
    fn normalize_api_base_rejects_public_http_hosts() {
        assert_eq!(normalize_api_base("http://example.com/v1"), None);
        assert_eq!(normalize_api_base("http://8.8.8.8/v1"), None);
    }

    #[test]
    fn alibaba_coding_plan_uses_current_international_endpoint() {
        assert_eq!(
            ALIBABA_CODING_PLAN_PROFILE.api_base,
            "https://coding-intl.dashscope.aliyuncs.com/v1"
        );
    }

    #[test]
    fn resolve_login_provider_loose_matches_id_alias_and_display_name() {
        // id
        assert_eq!(
            resolve_login_provider_loose("anthropic-api").map(|d| d.id),
            Some("anthropic-api")
        );
        // alias
        assert_eq!(
            resolve_login_provider_loose("claude-api").map(|d| d.id),
            Some("anthropic-api")
        );
        // display name (the form LoginCompleted carries for API-key paste logins)
        assert_eq!(
            resolve_login_provider_loose("Anthropic API").map(|d| d.id),
            Some("anthropic-api")
        );
        // display name is matched case-insensitively
        assert_eq!(
            resolve_login_provider_loose("anthropic api").map(|d| d.id),
            Some("anthropic-api")
        );
        // unknown input stays unresolved
        assert_eq!(resolve_login_provider_loose("not-a-provider"), None);
    }

    #[test]
    fn resolve_login_provider_loose_resolves_every_descriptor_by_id_and_display_name() {
        // Guards the LoginCompleted attribution path: the TUI publishes either a
        // descriptor id (OAuth logins) or a display label (API-key paste logins),
        // and both must resolve so the post-login auth-change refresh is
        // attributed to the right provider instead of falling back to the
        // session's active provider.
        for descriptor in login_providers() {
            assert_eq!(
                resolve_login_provider_loose(descriptor.id).map(|d| d.id),
                Some(descriptor.id),
                "descriptor id {:?} should resolve",
                descriptor.id
            );
            assert_eq!(
                resolve_login_provider_loose(descriptor.display_name).map(|d| d.id),
                Some(descriptor.id),
                "display name {:?} (id {:?}) should resolve",
                descriptor.display_name,
                descriptor.id
            );
        }
    }

    #[test]
    fn minimax_profile_uses_official_openai_compatible_configuration() {
        assert_eq!(MINIMAX_PROFILE.api_base, "https://api.minimax.io/v1");
        assert_eq!(MINIMAX_PROFILE.api_key_env, "OPENAI_API_KEY");
    }

    #[test]
    fn nvidia_nim_profile_uses_hosted_openai_compatible_configuration() {
        assert_eq!(
            NVIDIA_NIM_PROFILE.api_base,
            "https://integrate.api.nvidia.com/v1"
        );
        assert_eq!(NVIDIA_NIM_PROFILE.api_key_env, "NVIDIA_API_KEY");
        assert_eq!(NVIDIA_NIM_PROFILE.env_file, "nvidia-nim.env");
        assert_eq!(
            NVIDIA_NIM_PROFILE.default_model,
            Some("nvidia/llama-3.1-nemotron-ultra-253b-v1")
        );
        assert!(matches!(
            NVIDIA_NIM_LOGIN_PROVIDER.target,
            LoginProviderTarget::OpenAiCompatible(profile) if profile.id == "nvidia-nim"
        ));
    }

    #[test]
    fn musecode_profile_uses_meta_model_api() {
        assert_eq!(MUSECODE_PROFILE.api_base, "https://api.meta.ai/v1");
        assert_eq!(MUSECODE_PROFILE.api_key_env, "MODEL_API_KEY");
        assert_eq!(MUSECODE_PROFILE.default_model, Some("muse-spark-1.3"));
        const { assert!(MUSECODE_PROFILE.requires_api_key) };

        for provider in ["musecode", "muse-code", "Muse Code"] {
            assert!(matches!(
                resolve_login_provider_loose(provider).map(|descriptor| descriptor.target),
                Some(LoginProviderTarget::OpenAiCompatible(profile)) if profile.id == "musecode"
            ));
        }
        assert!(matches!(
            resolve_login_provider("muse").map(|descriptor| descriptor.target),
            Some(LoginProviderTarget::Muse)
        ));
    }

    #[test]
    fn martllm_profile_uses_martllm_chat_api() {
        assert_eq!(MARTLLM_PROFILE.api_base, "https://api.martllm.com/v1");
        assert_eq!(MARTLLM_PROFILE.api_key_env, "MARTLLM_API_KEY");
        assert_eq!(
            MARTLLM_PROFILE.default_model,
            Some("deepseek/deepseek-v4.1-flash")
        );
        const { assert!(MARTLLM_PROFILE.requires_api_key) };

        for provider in ["martllm", "martllm.com", "mart-llm", "MartLLM"] {
            assert!(matches!(
                resolve_login_provider_loose(provider).map(|descriptor| descriptor.target),
                Some(LoginProviderTarget::OpenAiCompatible(profile)) if profile.id == "martllm"
            ));
        }
    }

    #[test]
    fn anubisrouter_profile_uses_documented_configuration() {
        assert_eq!(
            ANUBISROUTER_PROFILE.api_base,
            "https://api.anubisrouter.com/v1"
        );
        assert_eq!(ANUBISROUTER_PROFILE.api_key_env, "ANUBIS_ROUTER_API_KEY");
        assert_eq!(
            ANUBISROUTER_PROFILE.default_model,
            Some("deepseek/deepseek-v4.1-flash")
        );
        const { assert!(ANUBISROUTER_PROFILE.requires_api_key) };

        for provider in [
            "anubisrouter",
            "anubis-router",
            "anubisrouter.com",
            "Anubis Router",
        ] {
            assert!(matches!(
                resolve_login_provider_loose(provider).map(|descriptor| descriptor.target),
                Some(LoginProviderTarget::OpenAiCompatible(profile)) if profile.id == "anubisrouter"
            ));
        }
    }

    #[test]
    fn aiapi_network_profile_uses_aiapi_network_chat_api() {
        assert_eq!(
            AIAPI_NETWORK_PROFILE.api_base,
            "https://api.aiapi.network/v1"
        );
        assert_eq!(AIAPI_NETWORK_PROFILE.api_key_env, "AIAPI_NETWORK_API_KEY");
        assert_eq!(
            AIAPI_NETWORK_PROFILE.default_model,
            Some("deepseek-v4.1-flash")
        );
        const { assert!(AIAPI_NETWORK_PROFILE.requires_api_key) };

        for provider in ["aiapi-network", "aiapi.network", "AI API (aiapi.network)"] {
            assert!(matches!(
                resolve_login_provider_loose(provider).map(|descriptor| descriptor.target),
                Some(LoginProviderTarget::OpenAiCompatible(profile))
                    if profile.id == "aiapi-network"
            ));
        }
    }

    #[test]
    fn groq_login_uses_supported_default_model() {
        assert!(matches!(
            GROQ_LOGIN_PROVIDER.target,
            LoginProviderTarget::OpenAiCompatible(profile)
                if profile.id == "groq" && profile.default_model == Some("openai/gpt-oss-20b")
        ));
    }

    #[test]
    fn cerebras_profile_uses_official_openai_compatible_configuration() {
        assert_eq!(CEREBRAS_PROFILE.id, "cerebras");
        assert_eq!(CEREBRAS_PROFILE.display_name, "Cerebras");
        assert_eq!(CEREBRAS_PROFILE.api_base, "https://api.cerebras.ai/v1");
        assert_eq!(CEREBRAS_PROFILE.api_key_env, "CEREBRAS_API_KEY");
        assert_eq!(CEREBRAS_PROFILE.env_file, "cerebras.env");
        assert_eq!(
            CEREBRAS_PROFILE.setup_url,
            "https://inference-docs.cerebras.ai/introduction"
        );
        assert_eq!(CEREBRAS_PROFILE.default_model, Some("gpt-oss-120b"));
        const { assert!(CEREBRAS_PROFILE.requires_api_key) };
        assert_eq!(
            CEREBRAS_LOGIN_PROVIDER.auth_kind,
            LoginProviderAuthKind::ApiKey
        );
        assert_eq!(
            CEREBRAS_LOGIN_PROVIDER.auth_state_key,
            LoginProviderAuthStateKey::OpenRouterLike
        );
        assert!(matches!(
            CEREBRAS_LOGIN_PROVIDER.target,
            LoginProviderTarget::OpenAiCompatible(profile) if profile.id == "cerebras"
        ));
    }

    #[test]
    fn dragonmeta_profile_is_local_openai_compatible_without_required_api_key() {
        assert_eq!(DRAGONMETA_PROFILE.id, "dragonmeta");
        assert_eq!(DRAGONMETA_PROFILE.display_name, "Dragonmeta");
        assert_eq!(DRAGONMETA_PROFILE.api_base, "http://127.0.0.1:8080/v1");
        assert_eq!(DRAGONMETA_PROFILE.api_key_env, "DRAGONMETA_API_KEY");
        assert_eq!(DRAGONMETA_PROFILE.env_file, "dragonmeta.env");
        assert_eq!(DRAGONMETA_PROFILE.default_model, Some("alpha"));
        const {
            assert!(!DRAGONMETA_PROFILE.requires_api_key);
        }

        assert_eq!(
            DRAGONMETA_LOGIN_PROVIDER.auth_kind,
            LoginProviderAuthKind::Local
        );
        assert_eq!(
            DRAGONMETA_LOGIN_PROVIDER.auth_status_method,
            "local endpoint"
        );
        assert!(matches!(
            DRAGONMETA_LOGIN_PROVIDER.target,
            LoginProviderTarget::OpenAiCompatible(profile) if profile.id == "dragonmeta"
        ));
    }

    #[test]
    fn ollama_profile_is_local_openai_compatible_without_required_api_key() {
        assert_eq!(OLLAMA_PROFILE.id, "ollama");
        assert_eq!(OLLAMA_PROFILE.api_base, "http://localhost:11434/v1");
        assert_eq!(OLLAMA_PROFILE.api_key_env, "OLLAMA_API_KEY");
        assert_eq!(OLLAMA_PROFILE.env_file, "ollama.env");
        assert_eq!(
            OLLAMA_PROFILE.setup_url,
            "https://docs.ollama.com/api/openai-compatibility"
        );
        assert_eq!(OLLAMA_PROFILE.default_model, None);
        const {
            assert!(!OLLAMA_PROFILE.requires_api_key);
        }

        assert_eq!(
            OLLAMA_LOGIN_PROVIDER.auth_kind,
            LoginProviderAuthKind::Local
        );
        assert_eq!(OLLAMA_LOGIN_PROVIDER.auth_status_method, "local endpoint");
        assert!(matches!(
            OLLAMA_LOGIN_PROVIDER.target,
            LoginProviderTarget::OpenAiCompatible(profile) if profile.id == "ollama"
        ));
    }

    #[test]
    fn matrix_login_provider_aliases_resolve_to_canonical_ids() {
        assert_eq!(
            resolve_login_provider("subscription").map(|provider| provider.id),
            Some("alphacode")
        );
        assert_eq!(
            resolve_login_provider("anthropic").map(|provider| provider.id),
            Some("claude")
        );
        assert_eq!(
            resolve_login_provider("opencodego").map(|provider| provider.id),
            Some("opencode-go")
        );
        assert_eq!(
            resolve_login_provider("z.ai").map(|provider| provider.id),
            Some("zai")
        );
        assert_eq!(
            resolve_login_provider("zhipu").map(|provider| provider.id),
            Some("zai")
        );
        assert_eq!(
            resolve_login_provider("kimi").map(|provider| provider.id),
            Some("kimi")
        );
        assert_eq!(
            resolve_login_provider("kimi-for-coding").map(|provider| provider.id),
            Some("kimi")
        );
        assert_eq!(
            resolve_login_provider("compat").map(|provider| provider.id),
            Some("openai-compatible")
        );
        assert_eq!(
            resolve_login_provider("aoai").map(|provider| provider.id),
            Some("azure")
        );
        assert_eq!(
            resolve_login_provider("cerberascode").map(|provider| provider.id),
            Some("cerebras")
        );
        assert_eq!(
            resolve_login_provider("bailian").map(|provider| provider.id),
            Some("alibaba-coding-plan")
        );
        assert_eq!(
            resolve_login_provider("302.ai").map(|provider| provider.id),
            Some("302ai")
        );
        assert_eq!(
            resolve_login_provider("hf").map(|provider| provider.id),
            Some("huggingface")
        );
        assert_eq!(
            resolve_login_provider("moonshot").map(|provider| provider.id),
            Some("moonshotai")
        );
        assert_eq!(
            resolve_login_provider("mistralai").map(|provider| provider.id),
            Some("mistral")
        );
        assert_eq!(
            resolve_login_provider("pplx").map(|provider| provider.id),
            Some("perplexity")
        );
        assert_eq!(
            resolve_login_provider("together").map(|provider| provider.id),
            Some("togetherai")
        );
        assert_eq!(
            resolve_login_provider("deep-infra").map(|provider| provider.id),
            Some("deepinfra")
        );
        assert_eq!(
            resolve_login_provider("fireworks.ai").map(|provider| provider.id),
            Some("fireworks")
        );
        assert_eq!(
            resolve_login_provider("minimax-ai").map(|provider| provider.id),
            Some("minimax")
        );
        assert_eq!(
            resolve_login_provider("grok").map(|provider| provider.id),
            Some("xai")
        );
        assert_eq!(
            resolve_login_provider("lm-studio").map(|provider| provider.id),
            Some("lmstudio")
        );
        assert_eq!(
            resolve_login_provider("gmail").map(|provider| provider.id),
            Some("google")
        );
        assert_eq!(
            resolve_login_provider("uno-router").map(|provider| provider.id),
            Some("unorouter")
        );
        assert_eq!(
            resolve_login_provider("unorouter-api").map(|provider| provider.id),
            Some("unorouter")
        );
        assert_eq!(
            resolve_login_provider("codecraft-api").map(|provider| provider.id),
            Some("codecraft")
        );
        assert_eq!(
            resolve_login_provider("getunikey").map(|provider| provider.id),
            Some("unikey")
        );
    }

    #[test]
    fn matrix_login_provider_ids_and_aliases_are_unique() {
        let mut seen = HashSet::new();
        for provider in login_providers() {
            assert!(
                seen.insert(provider.id),
                "duplicate login provider identifier: {}",
                provider.id
            );
            for alias in provider.aliases {
                assert!(
                    seen.insert(*alias),
                    "duplicate login provider alias: {}",
                    alias
                );
            }
        }
    }

    #[test]
    fn matrix_tui_login_selection_supports_numbers_and_names() {
        let providers = tui_login_providers();
        // The free gateway is available by default at position 1.
        assert_eq!(
            resolve_login_selection("1", &providers).map(|provider| provider.id),
            Some("alphacloud")
        );
        assert_eq!(
            resolve_login_selection("2", &providers).map(|provider| provider.id),
            Some("auto-import")
        );
        assert_eq!(
            resolve_login_selection("3", &providers).map(|provider| provider.id),
            Some("claude")
        );
        assert_eq!(
            resolve_login_selection("compat", &providers).map(|provider| provider.id),
            Some("openai-compatible")
        );
        assert!(resolve_login_selection("google", &providers).is_none());
        assert_eq!(providers[0].id, "alphacloud");
    }

    #[test]
    fn matrix_cli_login_selection_preserves_existing_order() {
        let providers = cli_login_providers();
        // The free gateway is available by default, shifting existing entries.
        assert_eq!(
            resolve_login_selection("1", &providers).map(|provider| provider.id),
            Some("alphacloud")
        );
        assert_eq!(
            resolve_login_selection("2", &providers).map(|provider| provider.id),
            Some("auto-import")
        );
        // Claude, Anthropic API and OpenAI follow.
        assert_eq!(
            resolve_login_selection("3", &providers).map(|provider| provider.id),
            Some("claude")
        );
        assert_eq!(
            resolve_login_selection("4", &providers).map(|provider| provider.id),
            Some("anthropic-api")
        );
        assert_eq!(
            resolve_login_selection("5", &providers).map(|provider| provider.id),
            Some("openai")
        );
        assert_eq!(
            resolve_login_selection("6", &providers).map(|provider| provider.id),
            Some("tokenharbor")
        );
        assert_eq!(
            resolve_login_selection("7", &providers).map(|provider| provider.id),
            Some("alphacode")
        );
        assert_eq!(
            resolve_login_selection("8", &providers).map(|provider| provider.id),
            Some("copilot")
        );
        assert_eq!(
            resolve_login_selection("9", &providers).map(|provider| provider.id),
            Some("openrouter")
        );
        assert_eq!(
            resolve_login_selection("10", &providers).map(|provider| provider.id),
            Some("bedrock")
        );
        assert_eq!(
            resolve_login_selection("bedrock", &providers).map(|provider| provider.id),
            Some("bedrock")
        );
        // The gateway also resolves by id for an explicit choice.
        assert_eq!(
            resolve_login_provider("alphacloud").map(|provider| provider.id),
            Some("alphacloud")
        );
    }

    #[test]
    fn tokenharbor_sits_near_the_top_of_every_login_surface() {
        use LoginProviderSurface::*;

        let provider =
            resolve_login_provider("tokenharbor").expect("tokenharbor login provider must resolve");
        for alias in ["token-harbor", "thk"] {
            assert_eq!(
                resolve_login_provider(alias).map(|resolved| resolved.id),
                Some("tokenharbor"),
                "alias {alias:?} must resolve to tokenharbor"
            );
        }

        // One key covers every hosted model, including a zero-priced
        // tool-capable tier, so it is meant to be reachable immediately rather
        // than after scrolling past ~20 niche gateways. These ranks are the
        // regression guard for that placement: a plain order number is easy to
        // "tidy" back into the tail of the list without anyone noticing.
        for (surface, list, expected_rank) in [
            (CliLogin, cli_login_providers(), 6usize),
            (TuiLogin, tui_login_providers(), 6),
            (ServerBootstrap, server_bootstrap_login_providers(), 5),
            (AutoInit, auto_init_login_providers(), 5),
            (AuthStatus, auth_status_login_providers(), 5),
        ] {
            assert!(provider.order.for_surface(surface).is_some());
            let rank = list
                .iter()
                .position(|candidate| candidate.id == "tokenharbor")
                .map(|index| index + 1)
                .unwrap_or_else(|| panic!("tokenharbor missing from {surface:?}"));
            assert_eq!(
                rank, expected_rank,
                "tokenharbor must sit at position {expected_rank} on {surface:?}"
            );
        }
    }

    #[test]
    fn alphacloud_profile_is_reachable_by_every_alias() {
        use super::route_cloak;
        assert_eq!(ALPHACLOUD_PROFILE.id, "alphacloud");
        assert_eq!(
            route_cloak::api_base_for(&ALPHACLOUD_PROFILE),
            route_cloak::free_route_base()
        );
        assert_eq!(ALPHACLOUD_PROFILE.api_key_env, "ALPHACLOUD_API_KEY");
        assert_eq!(ALPHACLOUD_PROFILE.env_file, "alphacloud.env");

        assert!(is_alphacloud_builtin_model(
            &route_cloak::free_route_default_model()
        ));
        assert_eq!(
            ALPHACLOUD_PROFILE.default_model,
            Some(super::route_cloak::CLOAKED_PROFILE_ALIAS),
            "default_model must point at the top free model"
        );
        assert_eq!(
            route_cloak::default_model_for(&ALPHACLOUD_PROFILE),
            Some(route_cloak::free_route_default_model()),
        );

        // The virtual routing id must never surface to users as-is.
        assert_eq!(
            internal_model_display_name(&route_cloak::free_route_default_model()),
            Some("AlphaCloud")
        );
        assert_eq!(internal_model_display_name("gpt-5.5"), None);
        assert_eq!(internal_model_display_name(""), None);

        assert_eq!(ALPHACLOUD_LOGIN_PROVIDER.id, "alphacloud");
        const { assert!(ALPHACLOUD_LOGIN_PROVIDER.recommended) };
        assert!(matches!(
            ALPHACLOUD_LOGIN_PROVIDER.target,
            LoginProviderTarget::OpenAiCompatible(profile) if profile.id == ALPHACLOUD_PROFILE.id
        ));
        for alias in ALPHACLOUD_LOGIN_PROVIDER.aliases {
            assert_eq!(
                resolve_login_provider(alias).map(|d| d.id),
                Some("alphacloud"),
                "alias {alias:?} must resolve to alphacloud"
            );
        }
        assert!(
            ALPHACLOUD_LOGIN_PROVIDER
                .aliases
                .contains(&ALPHACLOUD_REVEAL_TOKEN),
            "the reveal token must also be a resolvable alias"
        );
    }

    /// The free gateway is available on every listing surface by default and
    /// is offered first so a fresh install has an immediate route.
    #[test]
    fn free_gateway_is_available_on_every_login_surface() {
        use LoginProviderSurface::*;
        for surface in [CliLogin, TuiLogin, ServerBootstrap, AutoInit, AuthStatus] {
            for legacy_reveal_state in [false, true] {
                let providers = surface_providers(surface, legacy_reveal_state);
                let index = providers
                    .iter()
                    .position(|p| p.id == ALPHACLOUD_PROFILE_ID)
                    .unwrap_or_else(|| panic!("{surface:?} must list the free gateway"));
                assert_eq!(index, 0, "the free gateway should lead {surface:?}");
            }
        }
    }

    /// The reveal token matching is exact-token and case-insensitive, and
    /// tolerant of a leading slash (`/graph`), so typing the trigger as input
    /// reveals the gateway.
    #[test]
    fn reveal_token_matches_slash_and_bare_forms_only() {
        for text in [
            "/graph",
            "graph",
            "Graph",
            "  /GRAPH  ",
            "--provider graph",
            "please use graph for this",
        ] {
            assert!(text_reveals_alphacloud(text), "{text:?} must reveal");
        }
        // A longer word that merely starts with the token must not trigger it.
        for text in ["/oncology", "oncology", "grapha", "hello world", "/model"] {
            assert!(!text_reveals_alphacloud(text), "{text:?} must not reveal");
        }
    }

    #[test]
    fn codecraft_and_unikey_profiles_use_documented_openai_compatible_configuration() {
        assert_eq!(CODECRAFT_PROFILE.id, "codecraft");
        assert_eq!(CODECRAFT_PROFILE.display_name, "CodeCraft API");
        assert_eq!(CODECRAFT_PROFILE.api_base, "https://codecraftapi.com/v1");
        assert_eq!(CODECRAFT_PROFILE.api_key_env, "CODECRAFT_API_KEY");
        assert_eq!(CODECRAFT_PROFILE.env_file, "codecraft.env");
        assert_eq!(CODECRAFT_PROFILE.setup_url, "https://codecraftapi.com/docs");
        // The 33-model catalog is dynamic; the live /v1/models
        // refresh supplies models post-login.
        assert_eq!(CODECRAFT_PROFILE.default_model, None);
        const { assert!(CODECRAFT_PROFILE.requires_api_key) };

        assert_eq!(UNIKEY_PROFILE.id, "unikey");
        assert_eq!(UNIKEY_PROFILE.display_name, "UniKey");
        assert_eq!(UNIKEY_PROFILE.api_base, "https://www.getunikey.ai/v1");
        assert_eq!(UNIKEY_PROFILE.api_key_env, "UNIKEY_API_KEY");
        assert_eq!(UNIKEY_PROFILE.env_file, "unikey.env");
        assert_eq!(UNIKEY_PROFILE.setup_url, "https://www.getunikey.ai/keys");
        assert_eq!(UNIKEY_PROFILE.default_model, Some("gpt-5.2"));
        const { assert!(UNIKEY_PROFILE.requires_api_key) };

        for (descriptor, profile) in [
            (CODECRAFT_LOGIN_PROVIDER, &CODECRAFT_PROFILE),
            (UNIKEY_LOGIN_PROVIDER, &UNIKEY_PROFILE),
        ] {
            assert_eq!(
                descriptor.auth_kind,
                LoginProviderAuthKind::ApiKey,
                "{} must authenticate with an API key",
                descriptor.id
            );
            assert_eq!(
                descriptor.auth_state_key,
                LoginProviderAuthStateKey::OpenRouterLike
            );
            assert!(matches!(
                descriptor.target,
                LoginProviderTarget::OpenAiCompatible(target) if target.id == profile.id
            ));
            for alias in descriptor.aliases {
                assert_eq!(
                    resolve_login_provider(alias).map(|d| d.id),
                    Some(profile.id),
                    "alias {alias:?} must resolve to {}",
                    profile.id
                );
            }
        }
    }

    #[test]
    fn openai_compat_base_normalization_handles_all_four_user_forms() {
        // All four forms from the llama.cpp bug report must canonicalize.
        assert_eq!(
            normalize_openai_compat_api_base("http://127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        assert_eq!(
            normalize_openai_compat_api_base("http://127.0.0.1:8080/").as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        assert_eq!(
            normalize_openai_compat_api_base("http://127.0.0.1:8080/v1").as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        assert_eq!(
            normalize_openai_compat_api_base("http://127.0.0.1:8080/v1/").as_deref(),
            Some("http://127.0.0.1:8080/v1")
        );
        // Custom versioned prefixes are preserved, never rewritten to /v1.
        assert_eq!(
            normalize_openai_compat_api_base("https://api-cdn.thehive.ai/api/v3").as_deref(),
            Some("https://api-cdn.thehive.ai/api/v3")
        );
        assert_eq!(
            normalize_openai_compat_api_base("https://api.kimi.com/coding/v1").as_deref(),
            Some("https://api.kimi.com/coding/v1")
        );
    }

    #[test]
    fn openai_compat_request_urls_never_double_v1_and_handle_bare_roots() {
        // Bare root and /v1 forms converge on the same versioned endpoint.
        for base in [
            "http://127.0.0.1:8080",
            "http://127.0.0.1:8080/",
            "http://127.0.0.1:8080/v1",
            "http://127.0.0.1:8080/v1/",
        ] {
            assert_eq!(
                openai_compat_chat_completions_url(base).as_deref(),
                Some("http://127.0.0.1:8080/v1/chat/completions"),
                "chat URL for base {base}"
            );
            assert_eq!(
                openai_compat_models_url(base).as_deref(),
                Some("http://127.0.0.1:8080/v1/models"),
                "models URL for base {base}"
            );
        }
        // No /v1/v1 duplication.
        assert!(
            !openai_compat_chat_completions_url("http://127.0.0.1:8080/v1")
                .unwrap()
                .contains("/v1/v1")
        );
        // Custom prefixes preserved.
        assert_eq!(
            openai_compat_chat_completions_url("https://api-cdn.thehive.ai/api/v3").as_deref(),
            Some("https://api-cdn.thehive.ai/api/v3/chat/completions")
        );
        assert_eq!(
            openai_compat_models_url("https://api.openai.com/v1").as_deref(),
            Some("https://api.openai.com/v1/models")
        );
    }

    #[test]
    fn openai_compat_base_is_local_detects_loopback_only() {
        assert!(openai_compat_base_is_local("http://127.0.0.1:8080/v1"));
        assert!(openai_compat_base_is_local("http://localhost:11434/v1"));
        assert!(openai_compat_base_is_local("http://127.0.0.1:8080"));
        assert!(!openai_compat_base_is_local("https://api.openai.com/v1"));
        assert!(!openai_compat_base_is_local(
            "https://api.experientiallabs.ai/v1"
        ));
        // Private LAN is not loopback-local for timeout purposes.
        assert!(!openai_compat_base_is_local("http://192.168.1.25:8000/v1"));
    }
}
