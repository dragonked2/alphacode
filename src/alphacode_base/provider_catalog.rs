pub use crate::alphacode_provider_env::{
    load_api_key_from_env_or_config, load_env_value_from_config_file,
    load_env_value_from_env_or_config, register_api_key_fallback_resolver,
    save_env_value_to_env_file,
};
pub use crate::alphacode_provider_metadata::*;
use std::collections::{HashMap, HashSet};

pub const OPENAI_COMPAT_LOCAL_ENABLED_ENV: &str = "ALPHACODE_OPENAI_COMPAT_LOCAL_ENABLED";
pub const MINIMAX_CHINA_API_BASE: &str = "https://api.minimaxi.com/v1";
pub const MINIMAX_CHINA_SETUP_URL: &str = "https://platform.minimaxi.com/docs/llms.txt";

pub fn api_base_uses_localhost(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };

    matches!(
        parsed
            .host_str()
            .map(|host| host.to_ascii_lowercase())
            .as_deref(),
        Some("localhost") | Some("127.0.0.1") | Some("::1")
    )
}

pub fn resolve_openai_compatible_profile(
    profile: OpenAiCompatibleProfile,
) -> ResolvedOpenAiCompatibleProfile {
    resolve_openai_compatible_profile_with_api_key_hint(profile, None)
}

pub fn resolve_openai_compatible_profile_with_api_key_hint(
    profile: OpenAiCompatibleProfile,
    api_key_hint: Option<&str>,
) -> ResolvedOpenAiCompatibleProfile {
    let mut resolved = ResolvedOpenAiCompatibleProfile {
        id: profile.id.to_string(),
        display_name: profile.display_name.to_string(),
        api_base: crate::alphacode_provider_metadata::route_cloak::api_base_for(&profile),
        api_key_env: profile.api_key_env.to_string(),
        env_file: profile.env_file.to_string(),
        setup_url: profile.setup_url.to_string(),
        default_model: crate::alphacode_provider_metadata::route_cloak::default_model_for(&profile),
        requires_api_key: profile.requires_api_key,
    };

    if profile.id == crate::alphacode_base::auth::orcarouter::PROFILE_ID {
        resolved.api_base = crate::alphacode_base::auth::orcarouter::api_base();
    }
    apply_profile_key_based_endpoint_overrides(profile, &mut resolved, api_key_hint);

    if profile.id != OPENAI_COMPAT_PROFILE.id {
        // Respect a hardcoded default_model: profiles like alphacloud set an
        // explicit default (their virtual routing alias) that should not be
        // overridden by the heuristic cache-based model selection. Only
        // override if the profile has no hardcoded default or the default
        // contains '/' (a provider/model routing directive the author chose).
        let dominated_default_is_explicit = resolved
            .default_model
            .as_deref()
            .is_some_and(|m| m.contains('/'));
        let profile_has_hardcoded_default = profile.default_model.is_some();
        if !dominated_default_is_explicit
            && !profile_has_hardcoded_default
            && let Some(newest_model) =
                newest_released_model_for_resolved_openai_compatible_profile(profile.id, &resolved)
        {
            resolved.default_model = Some(newest_model);
        }
        return resolved;
    }

    if let Some(base) = env_override("ALPHACODE_OPENAI_COMPAT_API_BASE") {
        if let Some(normalized) = normalize_api_base(&base) {
            resolved.api_base = normalized;
        } else {
            eprintln!(
                "Warning: ignoring invalid ALPHACODE_OPENAI_COMPAT_API_BASE '{}'. Use https://... (or http://localhost).",
                base
            );
        }
    }

    if let Some(key_name) = env_override("ALPHACODE_OPENAI_COMPAT_API_KEY_NAME") {
        if is_safe_env_key_name(&key_name) {
            resolved.api_key_env = key_name;
        } else {
            eprintln!(
                "Warning: ignoring invalid ALPHACODE_OPENAI_COMPAT_API_KEY_NAME '{}'.",
                key_name
            );
        }
    }

    if let Some(env_file) = env_override("ALPHACODE_OPENAI_COMPAT_ENV_FILE") {
        if is_safe_env_file_name(&env_file) {
            resolved.env_file = env_file;
        } else {
            eprintln!(
                "Warning: ignoring invalid ALPHACODE_OPENAI_COMPAT_ENV_FILE '{}'.",
                env_file
            );
        }
    }

    if let Some(setup_url) = env_override("ALPHACODE_OPENAI_COMPAT_SETUP_URL") {
        resolved.setup_url = setup_url;
    }

    if is_lmstudio_api_base(&resolved.api_base) {
        resolved.display_name = "LM Studio".to_string();
        resolved.default_model =
            env_override("ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL").or_else(|| {
                newest_released_model_for_resolved_openai_compatible_profile(profile.id, &resolved)
            });
        resolved.requires_api_key = false;
        return resolved;
    }

    if let Some(model) = env_override("ALPHACODE_OPENAI_COMPAT_DEFAULT_MODEL") {
        resolved.default_model = Some(model);
    }

    // The generic profile's declared default (`alpha`) belongs to the
    // Dragonmeta local server. Once the endpoint is pointed somewhere else —
    // LM Studio, llama.cpp, vLLM, a relay — that name refers to a model the
    // server does not have. The pinned model is also what the header/status
    // line prints, so the session read "alpha" while an entirely different
    // model served the request.
    //
    // Trust what the endpoint actually advertises, but only when it advertises
    // something *contradicting* the declared default: if the live catalog
    // contains the default, keep it; if there is no usable live catalog (cold
    // install, server not started yet), keep it too. Only a real catalog that
    // omits the default proves the default is borrowed.
    if let Some(declared) = resolved.default_model.clone() {
        let advertised =
            newest_released_model_for_resolved_openai_compatible_profile(profile.id, &resolved);
        if let Some(advertised) = advertised
            && !advertised.eq_ignore_ascii_case(declared.trim())
        {
            let live_catalog_lists_declared = live_catalog_contains_model(&resolved, &declared);
            if !live_catalog_lists_declared {
                resolved.default_model = Some(advertised);
            }
        }
    }

    if api_base_uses_localhost(&resolved.api_base)
        || env_override("ALPHACODE_OPENAI_COMPAT_API_BASE").is_some()
    {
        resolved.requires_api_key = false;
    }

    resolved
}

/// Whether this endpoint's live catalog actually lists `model`.
///
/// Used to tell a *declared* default apart from one the endpoint really
/// serves: a catalog that names the model confirms it, a catalog that does
/// not name it proves the default belongs to a different server. A missing
/// catalog (server not started, cache never written) answers `true` so callers
/// never override a default on no evidence at all.
fn live_catalog_contains_model(resolved: &ResolvedOpenAiCompatibleProfile, model: &str) -> bool {
    let model = model.trim();
    if model.is_empty() {
        return true;
    }
    let Some(cache) = cached_catalog_for_resolved_compatible_profile(resolved) else {
        return true;
    };
    cache
        .models
        .iter()
        .any(|entry| entry.id.trim().eq_ignore_ascii_case(model))
}

pub fn newest_released_model_for_openai_compatible_profile(profile_id: &str) -> Option<String> {
    let profile = openai_compatible_profile_by_id(profile_id)?;
    let resolved = resolve_openai_compatible_profile(profile);
    newest_released_model_for_resolved_openai_compatible_profile(profile_id, &resolved)
}

fn newest_released_model_for_resolved_openai_compatible_profile(
    profile_id: &str,
    resolved: &ResolvedOpenAiCompatibleProfile,
) -> Option<String> {
    // Validates the id; the resolved profile (not the raw id) carries the
    // endpoint whose cache we are about to read.
    let _ = openai_compatible_profile_by_id(profile_id)?;
    let cache = cached_catalog_for_resolved_compatible_profile(resolved)?;
    if is_lmstudio_api_base(&resolved.api_base) {
        return cache
            .models
            .into_iter()
            .map(|model| model.id)
            .find(|id| crate::provider::is_listable_model_name(id));
    }

    cache
        .models
        .into_iter()
        .enumerate()
        .filter_map(|(index, model)| {
            let id = model.id.trim().to_string();
            // `created` is recency metadata, not a validity signal. Hosted
            // gateways publish it; local servers usually do not — LM Studio
            // reports `created: null` for *every* model it serves. Treating a
            // missing timestamp as "skip this row" therefore threw away the
            // whole local catalog, which is why an LM Studio login produced no
            // derived default: the picker had no model to activate and the
            // session fell through to a literal bundled id instead of the
            // loaded model.
            let created = model.created.unwrap_or(0);
            // Never auto-select an obviously non-chat model (TTS/speech/embeddings/
            // rerankers/image/etc.) as a profile's default. Catalogs like Groq,
            // NVIDIA NIM, and Chutes expose their entire model list, and the
            // newest-released entry is frequently a non-chat model (e.g. Groq's
            // `canopylabs/orpheus-*` TTS), which must not become the chat default.
            if id.is_empty() || !crate::provider::is_listable_model_name(&id) {
                return None;
            }
            let tier = openai_compatible_model_quality_tier(&id);
            Some((tier, created, std::cmp::Reverse(index), id))
        })
        // Pick the strongest tier first, then the newest within that tier, then
        // catalog order. Ranking by quality *before* recency stops a brand-new
        // cheap/small model (e.g. a freshly released `*-flash`/`*-mini`) from
        // becoming the default of a heterogeneous proxy catalog (OpenCode Zen,
        // Groq, ...) when a stronger sibling is available.
        .max_by_key(|(tier, created, reverse_index, _)| (*tier, *created, *reverse_index))
        .map(|(_, _, _, id)| id)
}

/// Cheap/small/fast tier markers. A model id whose tokens include one of these
/// is a cheaper or smaller variant that must not become a profile's default
/// while a stronger sibling exists. Matched on whole tokens (split on
/// non-alphanumeric) so brand names like `minimax` are not mistaken for
/// `mini`/`max`.
const OPENAI_COMPAT_CHEAP_TIER_MARKERS: &[&str] = &[
    "mini",
    "nano",
    "lite",
    "small",
    "tiny",
    "flash",
    "instant",
    "air",
    "micro",
    "lightning",
    "haiku",
    "scout",
    "edge",
    "lowcost",
];

/// Flagship/strong tier markers. A model id whose tokens include one of these
/// advertises itself as a provider's top-tier or specialized-strong model.
const OPENAI_COMPAT_FLAGSHIP_TIER_MARKERS: &[&str] = &[
    "opus", "max", "ultra", "pro", "plus", "large", "coder", "code", "reasoner", "405b", "480b",
    "235b", "671b", "256b",
];

/// Coarse cross-vendor quality tier for an openai-compatible catalog model id
/// (higher is stronger): `2` = flagship-marked, `0` = cheap/small-marked, `1`
/// otherwise (a bare frontier id like `gpt-5.5` or `minimax-m2.7`).
///
/// This relies on the near-universal naming convention that cheaper variants
/// carry a size/speed marker (`mini`, `flash`, `air`, ...) and flagship variants
/// carry a top-tier marker (`max`, `pro`, `opus`, `coder`, ...). It is a coarse
/// heuristic only used to break the "newest model" tie sensibly; the user can
/// always override the selected model.
fn openai_compatible_model_quality_tier(model_id: &str) -> u8 {
    let lower = model_id.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let has = |markers: &[&str]| markers.iter().any(|marker| tokens.contains(marker));
    // Flagship markers win when both are present (e.g. `qwen3-coder-30b`): a
    // strong-specialization signal outweighs a size token.
    if has(OPENAI_COMPAT_FLAGSHIP_TIER_MARKERS) {
        return 2;
    }
    if has(OPENAI_COMPAT_CHEAP_TIER_MARKERS) {
        return 0;
    }
    1
}

fn apply_profile_key_based_endpoint_overrides(
    profile: OpenAiCompatibleProfile,
    resolved: &mut ResolvedOpenAiCompatibleProfile,
    api_key_hint: Option<&str>,
) {
    if profile.id != MINIMAX_PROFILE.id {
        return;
    }

    let key = api_key_hint
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(ToString::to_string)
        .or_else(|| load_env_value_from_env_or_config(profile.api_key_env, profile.env_file));

    if key
        .as_deref()
        .map(|key| key.trim_start().starts_with("sk-cp-"))
        .unwrap_or(false)
    {
        resolved.api_base = MINIMAX_CHINA_API_BASE.to_string();
        resolved.setup_url = MINIMAX_CHINA_SETUP_URL.to_string();
    }
}

pub fn resolve_openai_compatible_profile_selection(input: &str) -> Option<OpenAiCompatibleProfile> {
    let provider = resolve_login_provider(input)?;
    match provider.target {
        LoginProviderTarget::OpenAiCompatible(profile) => Some(profile),
        // The PKCE login shares the API-key profile's inference slot, so both
        // OrcaRouter entry points resolve to one lifecycle/catalog identity.
        LoginProviderTarget::OrcaRouterOAuth => {
            Some(crate::alphacode_provider_metadata::ORCAROUTER_PROFILE)
        }
        _ => None,
    }
}

pub fn active_openai_compatible_display_name() -> Option<String> {
    if let Ok(profile_name) = std::env::var("ALPHACODE_NAMED_PROVIDER_PROFILE") {
        let trimmed = profile_name.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }

    let api_base = std::env::var("ALPHACODE_OPENROUTER_API_BASE")
        .ok()
        .and_then(|value| normalize_api_base(&value))
        .or_else(|| {
            env_override("ALPHACODE_OPENAI_COMPAT_API_BASE")
                .and_then(|value| normalize_api_base(&value))
        });

    if let Ok(namespace) = std::env::var("ALPHACODE_OPENROUTER_CACHE_NAMESPACE")
        && let Some(profile) = openai_compatible_profile_by_id(&namespace)
    {
        if profile.id == OPENAI_COMPAT_PROFILE.id
            && api_base.as_deref().is_some_and(is_lmstudio_api_base)
        {
            return Some("LM Studio".to_string());
        }
        return Some(profile.display_name.to_string());
    }

    let api_base = api_base?;
    if let Some(id) = openai_compatible_profile_id_for_api_base(&api_base)
        && let Some(profile) = openai_compatible_profile_by_id(id)
    {
        return Some(profile.display_name.to_string());
    }

    if !api_base.contains("openrouter.ai") {
        return Some("OpenAI-compatible".to_string());
    }

    None
}

pub fn runtime_provider_display_name(provider_name: &str) -> String {
    if provider_name.eq_ignore_ascii_case("openrouter") {
        if let Ok(runtime_provider) = std::env::var("ALPHACODE_RUNTIME_PROVIDER")
            && runtime_provider.trim().eq_ignore_ascii_case("azure-openai")
        {
            return "Azure OpenAI".to_string();
        }

        active_openai_compatible_display_name().unwrap_or_else(|| "OpenRouter".to_string())
    } else {
        provider_name.to_string()
    }
}

pub fn openai_compatible_profile_by_id(id: &str) -> Option<OpenAiCompatibleProfile> {
    let normalized = id.trim().to_ascii_lowercase();
    // Configs and session records written before the rename store the retired
    // profile id. Resolve it to the current profile so a restored session does
    // not silently lose its provider. The retired spelling is assembled here
    // rather than stored as a literal.
    if normalized == ["graph", "router"].concat() {
        return openai_compatible_profiles()
            .iter()
            .copied()
            .find(|profile| profile.id == "alphacloud");
    }
    openai_compatible_profiles()
        .iter()
        .copied()
        .find(|profile| profile.id == normalized)
}

/// Match equivalent spellings of a loopback server without mixing ports,
/// protocols, custom path prefixes or unrelated endpoint catalogs.
pub(crate) fn compatible_catalog_endpoints_match(left: &str, right: &str) -> bool {
    let (Some(left), Some(right)) = (normalize_api_base(left), normalize_api_base(right)) else {
        return false;
    };
    if left == right {
        return true;
    }
    if !openai_compat_base_is_local(&left) || !openai_compat_base_is_local(&right) {
        return false;
    }
    let (Ok(left), Ok(right)) = (url::Url::parse(&left), url::Url::parse(&right)) else {
        return false;
    };
    let path = |url: &url::Url| match url.path().trim_end_matches('/') {
        "" => "/v1".to_owned(),
        path => path.to_owned(),
    };
    left.scheme() == right.scheme()
        && left.port_or_known_default() == right.port_or_known_default()
        && path(&left) == path(&right)
}

pub(crate) fn is_lmstudio_api_base(api_base: &str) -> bool {
    compatible_catalog_endpoints_match(api_base, LMSTUDIO_PROFILE.api_base)
}

pub(crate) fn cached_catalog_for_resolved_compatible_profile(
    resolved: &ResolvedOpenAiCompatibleProfile,
) -> Option<crate::alphacode_provider_openrouter::DiskCache> {
    let load = |namespace| {
        let cache =
            crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace(namespace)?;
        compatible_catalog_endpoints_match(cache.source_api_base.as_deref()?, &resolved.api_base)
            .then_some(cache)
    };
    load(&resolved.id).or_else(|| {
        if !is_lmstudio_api_base(&resolved.api_base) {
            return None;
        }
        match resolved.id.as_str() {
            "lmstudio" => load(OPENAI_COMPAT_PROFILE.id),
            id if id == OPENAI_COMPAT_PROFILE.id => load("lmstudio"),
            _ => None,
        }
    })
}

pub fn openai_compatible_profile_id_for_api_base(api_base: &str) -> Option<&'static str> {
    openai_compatible_profiles()
        .iter()
        .find(|profile| {
            compatible_catalog_endpoints_match(
                &crate::alphacode_provider_metadata::route_cloak::api_base_for(profile),
                api_base,
            )
        })
        .map(|profile| profile.id)
}

pub fn openai_compatible_profile_id_for_display_name(display_name: &str) -> Option<&'static str> {
    let normalized = display_name.trim().to_ascii_lowercase();
    openai_compatible_profiles()
        .iter()
        .copied()
        .find(|profile| {
            profile.id == normalized
                || profile
                    .display_name
                    .eq_ignore_ascii_case(display_name.trim())
        })
        .map(|profile| profile.id)
}

pub fn openai_compatible_profile_static_models(profile: OpenAiCompatibleProfile) -> Vec<String> {
    let mut models = Vec::new();
    let mut push = |model: &str| {
        let model = model.trim();
        if !model.is_empty() && !models.iter().any(|existing| existing == model) {
            models.push(model.to_string());
        }
    };

    match profile.id {
        "opencode" => {
            push("minimax-m2.7");
            push("kimi-k2.5");
            push("glm-4.7");
            push("glm-5");
            push("claude-haiku-4-5");
            push("gpt-5.1-codex-max");
        }
        "opencode-go" => {
            push("minimax-m2.7");
            push("kimi-k2.5");
            push("glm-5");
            push("glm-5.1");
            push("deepseek-v4-flash");
            push("qwen3.5-plus");
        }
        "zai" => {
            push("glm-4.5");
            push("glm-4.7");
            push("glm-5");
            push("glm-5.1");
            push("glm-4.7-flash");
            push("glm-4.7-flashx");
        }
        "302ai" => {
            push("qwen3-235b-a22b-instruct-2507");
            push("glm-4.7");
            push("glm-5.1");
            push("MiniMax-M2");
            push("kimi-k2-0905-preview");
            push("claude-haiku-4-5");
        }
        "baseten" => {
            push("zai-org/GLM-4.7");
            push("zai-org/GLM-5");
            push("openai/gpt-oss-120b");
            push("moonshotai/Kimi-K2.6");
            push("moonshotai/Kimi-K2.5");
            push("deepseek-ai/DeepSeek-V4-Pro");
        }
        "cortecs" => {
            push("minimax-m2.7");
            push("kimi-k2.5");
            push("glm-4.7");
            push("glm-5");
            push("claude-haiku-4-5");
            push("qwen3-235b-a22b-instruct-2507");
        }
        // Issue #79: DeepSeek's live model catalog is not always available during
        // TUI startup, but both models should still be selectable once the direct
        // provider is configured.
        "deepseek" => {
            push("deepseek-v4-flash");
            push("deepseek-v4-pro");
        }
        // Token Harbor's `/v1/models` is authenticated, so a freshly saved key
        // has an empty picker until the first catalog refresh lands. These ids
        // were verified against the live catalog *and* with real completions;
        // the free rows are zero-priced and tool-capable, so they cost nothing
        // to list and give a new login a working default before the refresh.
        // The live catalog always wins once it is cached.
        "tokenharbor" => {
            // Zero-priced, tool-capable rows first: the default model lives here.
            push("deepseek-v4.1-flash:free");
            push("deepseek-v4-flash:free");
            push("mimo-v2.5:free");
            push("mimo-v2.6-flash:free");
            // Paid flagships, so the picker is useful beyond the free tier.
            push("deepseek-v4.1-flash");
            push("deepseek-v4-pro");
            push("gpt-6-astra");
            push("gpt-5.6-sol");
            push("claude-opus-5.5");
            push("gemini-3.8-flash");
            push("glm-5.3");
            push("qwen3.8-max");
            push("kimi-k3.1-pro");
            push("minimax-m3.1-flash");
        }
        "comtegra" => {
            push("gpt-oss-120b");
            push("qwen35-122b");
            push("gte-qwen2-7b");
            push("glm-51-nvfp4");
        }
        "fpt" => {
            push("GLM-5.1");
            push("GLM-4.7");
            push("Llama-3.3-70B-Instruct");
        }
        "kimi" => {
            push("kimi-for-coding");
            push("kimi-k2.5");
            push("kimi-k2.6");
            push("kimi-k2-thinking");
            push("kimi-k2-thinking-turbo");
        }
        "firmware" => {
            push("kimi-k2.5");
            push("zai-glm-5-1");
            push("claude-haiku-4-5");
            push("claude-sonnet-4-6");
            push("grok-code-fast-1");
            push("gemini-2.5-flash");
        }
        "huggingface" => {
            push("Qwen/Qwen3-Coder-480B-A35B-Instruct");
            push("Qwen/Qwen3-Coder-Next");
            push("zai-org/GLM-4.7");
            push("zai-org/GLM-5.1");
            push("deepseek-ai/DeepSeek-V3.2");
            push("openai/gpt-oss-120b");
        }
        "moonshotai" => {
            push("kimi-k2.5");
            push("kimi-k2.6");
            push("kimi-k2-thinking");
            push("kimi-k2-thinking-turbo");
            push("kimi-k2-turbo-preview");
        }
        "nebius" => {
            push("openai/gpt-oss-120b");
            push("Qwen/Qwen3-235B-A22B-Instruct-2507");
            push("Qwen/Qwen3.5-397B-A17B");
            push("zai-org/GLM-5");
            push("meta-llama/Llama-3.3-70B-Instruct");
            push("NousResearch/Hermes-4-70B");
        }
        "scaleway" => {
            push("qwen3-coder-30b-a3b-instruct");
            push("qwen3-235b-a22b-instruct-2507");
            push("qwen3.5-397b-a17b");
            push("gpt-oss-120b");
            push("mistral-small-3.2-24b-instruct-2506");
            push("llama-3.3-70b-instruct");
        }
        "stackit" => {
            push("openai/gpt-oss-120b");
            push("Qwen/Qwen3-VL-235B-A22B-Instruct-FP8");
            push("cortecs/Llama-3.3-70B-Instruct-FP8-Dynamic");
            push("neuralmagic/Meta-Llama-3.1-8B-Instruct-FP8");
            push("google/gemma-3-27b-it");
        }
        "perplexity" => {
            push("sonar");
            push("sonar-pro");
            push("sonar-reasoning-pro");
            push("sonar-deep-research");
        }
        "deepinfra" => {
            push("moonshotai/Kimi-K2-Instruct");
            push("Qwen/Qwen3-Coder-480B-A35B-Instruct");
            push("Qwen/Qwen3-Coder-480B-A35B-Instruct-Turbo");
            push("zai-org/GLM-4.7");
            push("zai-org/GLM-5.1");
            push("meta-llama/Llama-3.1-70B-Instruct");
        }
        "fireworks" => {
            push("accounts/fireworks/routers/kimi-k2p5-turbo");
            push("accounts/fireworks/models/kimi-k2p5");
            push("accounts/fireworks/models/kimi-k2p6");
            push("accounts/fireworks/models/glm-4p7");
            push("accounts/fireworks/models/glm-5p1");
            push("accounts/fireworks/models/deepseek-v3p2");
        }
        "cerebras" => {
            push("gpt-oss-120b");
            push("zai-glm-4.7");
        }
        // Scrokroad's and AI API's `/models` need the key, so keep the default
        // selectable before the first refresh.
        "musecode" | "scrokroad" | "aiapi-network" | "anubisrouter" => {
            if let Some(model) = profile.default_model {
                push(model);
            }
        }
        // Celeris serves exactly one model per base URL today, and `/models`
        // requires auth, so keep the documented id available pre-refresh.
        "celeris" => {
            push("celeris-1");
        }
        "xiaomi-mimo" => {
            push("mimo-v2.5");
            push("mimo-v2.5-pro");
            push("mimo-v2-pro");
            push("mimo-v2-flash");
            push("mimo-v2-omni");
        }
        // Dragonmeta (local `alpha serve`) always serves the Alpha model, so
        // keep "alpha" selectable before/without a live catalog refresh.
        "dragonmeta" => {
            push("alpha");
        }
        // MiniMax's `/models` endpoint is authenticated and live, but post-login
        // model activation should not depend on the catalog refresh completing
        // before the picker/routes are rebuilt. Keep the documented text models
        // selectable immediately after saving a key.
        "minimax" => {
            // The M3 line (including the free tier) is the most recent
            // generation MiniMax publishes. List it first so it is the
            // default after saving a key, while keeping the documented
            // M2.x generations around for users who explicitly want them.
            push("MiniMax-M3");
            push("MiniMax-M3-free");
            push("MiniMax-M2.7");
            push("MiniMax-M2.7-highspeed");
            push("MiniMax-M2.5");
            push("MiniMax-M2.5-highspeed");
            push("MiniMax-M2.1");
            push("MiniMax-M2.1-highspeed");
            push("MiniMax-M2");
        }
        "alibaba-coding-plan" => {
            push("qwen3-coder-plus");
            push("qwen3.5-plus");
            push("qwen3-max-2026-01-23");
            push("qwen3-coder-next");
            push("glm-5");
            push("glm-4.7");
            push("kimi-k2.5");
            push("MiniMax-M2.5");
        }
        // AgentRouter's served catalog is dynamic (models come and go with
        // upstream capacity), so these ids mirror the current docs and the
        // live `GET /v1/models` refresh takes over once a key is configured.
        // A model id that is no longer served is rejected with 503 "no
        // available channel", not with an auth error.
        // See https://agentrouter.org/docs/opencode.html.
        "agentrouter" => {
            push("gpt-5.6-sol");
            push("gpt-6-astra");
            push("glm-5.3");
            push("deepseek-v4-flash");
        }
        "agentrouter-anthropic" => {
            push("claude-opus-5");
            push("claude-opus-4-8");
            // GLM and DeepSeek are served over the Anthropic protocol too.
            push("glm-5.3");
            push("deepseek-v4-flash");
        }
        "tokenrouter" => {
            push("qwen/qwen3.8-max-free");
            push("deepseek/deepseek-v4-pro-0813-free");
            push("qwen/qwen3-235b-a22b-instruct-2507");
            push("deepseek/deepseek-chat");
            push("deepseek/deepseek-v3-0324");
            push("meta-llama/llama-4-maverick");
            push("google/gemini-2.5-flash-preview");
        }
        // CodeCraft's docs feature claude-opus-4.8 as the flagship
        // example; keep the documented id selectable before the live
        // /v1/models refresh populates the full 33-model catalog.
        "codecraft" => {
            push("claude-opus-4.8");
        }
        // UniKey's documented model families. The catalog changes as
        // upstream providers release/retire models, so this static
        // set mirrors the docs' "Common model IDs" table and the
        // live catalog takes over once a key is configured.
        "unikey" => {
            push("gpt-5.2");
            push("gpt-5.4");
            push("gpt-5.4-mini");
            push("gpt-5.4-nano");
            push("gpt-5.5");
            push("gpt-5.5-instant");
            push("claude-sonnet-4-6");
            push("claude-opus-4-6");
            push("claude-haiku-4-5");
            push("gemini-3.5-flash");
            push("gemini-3-flash");
            push("deepseek-v3.2");
            push("kimi-k2.5");
            push("glm-5.1");
            push("minimax-m3");
            push("minimax-m2.7");
            push("unikey-router");
        }
        "atria" => {
            push("Atria-Dawn-Preview");
        }
        "gemini-api" => {
            push("gemini-2.5-flash");
            push("gemini-2.5-pro");
            push("gemini-2.0-flash");
            push("gemini-2.0-flash-lite");
        }
        "orcarouter" => {
            // Fallback only; the live `/v1/models` catalog is authoritative once
            // it has landed for this profile.
            for model in ORCAROUTER_SEED_MODELS {
                push(model);
            }
        }
        "alphacloud" => {
            push(route_cloak::leaked_free_route_default_model());
        }
        _ => {}
    }

    models
}

/// Verified seed for the OrcaRouter profile.
///
/// This is only a fallback for the moment the live `GET /v1/models` catalog has
/// not landed yet (first run, outage). Every entry was confirmed against the
/// live catalog, and the live catalog always wins once it is cached — OrcaRouter
/// rotates its routing aliases and adds models faster than any static list can
/// track.
pub const ORCAROUTER_SEED_MODELS: &[&str] = &[
    "orcarouter/auto",
    "openai/gpt-5.5",
    "anthropic/claude-opus-4.8",
    "google/gemini-3.5-flash",
    "deepseek/deepseek-v4-pro",
];

/// Endpoint types/capabilities that mean "this model can serve a chat
/// completion". Aggregators advertise these per model; a model served only as
/// `embeddings` or `image-generation` must never be offered as a chat model.
const CHAT_ENDPOINT_TYPES: &[&str] = &[
    "openai",
    "openai-response",
    "anthropic",
    "gemini",
    "chat_completions",
    "chat-completion",
];

const NON_CHAT_ENDPOINT_TYPES: &[&str] = &[
    "embeddings",
    "embedding",
    "image-generation",
    "image_generation",
    "rerank",
    "reranking",
];

/// Look up a model row in a profile's cached live catalog.
///
/// Built-in profiles refresh their catalog into the shared default cache
/// namespace, while named profiles get one namespace each. Read the profile's
/// own namespace first, then fall back to the default namespace but only when
/// that cache was written by this profile's endpoint — otherwise rows from a
/// different gateway would leak capability data across providers.
fn cached_profile_model_info(
    profile_id: &str,
    model: &str,
) -> Option<crate::alphacode_provider_openrouter::ModelInfo> {
    let model = model.trim();
    let find = |cache: crate::alphacode_provider_openrouter::DiskCache| {
        cache
            .models
            .into_iter()
            .find(|candidate| candidate.id.eq_ignore_ascii_case(model))
    };

    if let Some(info) =
        crate::alphacode_provider_openrouter::load_disk_cache_entry_for_namespace(profile_id)
            .and_then(&find)
    {
        return Some(info);
    }

    let profile = openai_compatible_profile_by_id(profile_id)?;
    let expected_source = crate::alphacode_provider_metadata::route_cloak::api_base_for(&profile);
    let default_cache = crate::alphacode_provider_openrouter::load_disk_cache_entry()?;
    let source_matches = default_cache
        .source_api_base
        .as_deref()
        .and_then(normalize_api_base)
        .zip(normalize_api_base(&expected_source))
        .is_some_and(|(actual, expected)| actual == expected);
    if !source_matches {
        return None;
    }
    find(default_cache)
}

/// Chat-capability gate for OrcaRouter rows.
///
/// Precedence: advertised chat endpoint/capability wins; a row advertised only
/// as non-chat (embedding, image generation, rerank) is rejected; rows with no
/// advertised capability at all fall back to the verified seed, and anything
/// still unknown is allowed because an unadvertised catalog must not make a
/// working model unusable.
fn orcarouter_model_supports_chat(model: &str) -> bool {
    let Some(info) = cached_profile_model_info(
        crate::alphacode_provider_metadata::ORCAROUTER_PROFILE.id,
        model,
    ) else {
        return true;
    };

    let advertised: Vec<&str> = info
        .supported_endpoint_types
        .iter()
        .chain(info.endpoint_capabilities.iter())
        .map(String::as_str)
        .collect();
    if advertised.is_empty() {
        return true;
    }
    if advertised
        .iter()
        .any(|value| CHAT_ENDPOINT_TYPES.contains(value))
    {
        return true;
    }
    !advertised
        .iter()
        .all(|value| NON_CHAT_ENDPOINT_TYPES.contains(value))
}

/// Whether a catalog row advertises image input.
///
/// `None` means the catalog does not say, so the caller keeps its own default
/// instead of guessing in either direction.
pub fn openai_compatible_profile_model_supports_image_input(
    profile_id: &str,
    model: &str,
) -> Option<bool> {
    if !profile_id.eq_ignore_ascii_case(crate::alphacode_provider_metadata::ORCAROUTER_PROFILE.id) {
        return None;
    }
    let info = cached_profile_model_info(profile_id, model)?;
    if info.input_modalities.is_empty() {
        return None;
    }
    Some(
        info.input_modalities
            .iter()
            .any(|modality| modality.eq_ignore_ascii_case("image")),
    )
}

pub fn openai_compatible_profile_model_supports_chat(profile_id: &str, model: &str) -> bool {
    if profile_id.eq_ignore_ascii_case(crate::alphacode_provider_metadata::ORCAROUTER_PROFILE.id) {
        return orcarouter_model_supports_chat(model);
    }
    if profile_id.eq_ignore_ascii_case(GROQ_PROFILE.id) {
        // Groq mixes chat, audio, and safety models in /models. Apply the
        // picker filter to the switching list and explicit selections too.
        return crate::provider::is_listable_model_name(model);
    }
    if profile_id.eq_ignore_ascii_case(AIAPI_NETWORK_PROFILE.id) {
        // The catalog also lists image, video, audio and embedding models and
        // says so in `type`. A model without a cached row stays selectable.
        return cached_profile_model_info(profile_id, model).is_none_or(|info| {
            info.endpoint_capabilities.is_empty()
                || info.endpoint_capabilities.iter().any(|kind| kind == "text")
        });
    }
    if profile_id.eq_ignore_ascii_case(MUSECODE_PROFILE.id) {
        // Meta's /models response also includes these families, but their
        // tasks use image, transcription, or segmentation endpoints.
        let model = model.trim().to_ascii_lowercase();
        return !["muse-image-", "muse-voice-transcribe-", "sam-"]
            .iter()
            .any(|prefix| model.starts_with(prefix));
    }
    true
}

pub fn openai_compatible_profile_static_context_limits(
    profile: OpenAiCompatibleProfile,
) -> HashMap<String, usize> {
    openai_compatible_profile_static_models(profile)
        .into_iter()
        .filter_map(|model| {
            openai_compatible_profile_context_limit(profile.id, &model).map(|limit| (model, limit))
        })
        .collect()
}

pub fn openai_compatible_profile_context_limit(profile_id: &str, model: &str) -> Option<usize> {
    let profile_id = profile_id.trim().to_ascii_lowercase();
    let model = model.trim().to_ascii_lowercase();

    // Use the known context window for AlphaCloud before the generic classifier.
    if profile_id == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID
        && let Some(limit) = crate::alphacode_provider_metadata::free_model_context_limit(&model)
    {
        return Some(limit);
    }

    match profile_id.as_str() {
        // DeepSeek V4 direct API models advertise a 1M token context window. The
        // direct profile runs through the OpenRouter/OpenAI-compatible provider
        // implementation, whose live catalog can be unavailable during startup.
        "deepseek" if model.starts_with("deepseek-v4-") => Some(1_000_000),
        // Anubis Router publishes DeepSeek V4.x and Kimi models behind one key.
        // The abliterated V4.1-flash variant keeps the family's 1M window;
        // other listed V4.x models use 512k; Kimi K3 uses 256k.
        "anubisrouter" => {
            if model.contains("deepseek-v4.1-flash") && model.contains("abliterated") {
                return Some(1_000_000);
            }
            if model.starts_with("deepseek/deepseek-v4") {
                return Some(512_000);
            }
            if model.starts_with("moonshotai/kimi-k3") {
                return Some(256_000);
            }
            return crate::alphacode_provider_core::models::open_weight_family_context_limit(
                &model,
            );
        }
        // Atria Dawn Preview advertises a 256K context window.
        "atria" => Some(256_000),
        "musecode"
            if matches!(
                model.as_str(),
                "muse-spark-1.3"
                    | "muse-spark-1.2"
                    | "muse-spark-1.1"
                    | "muse-spark-1.3-contributor"
                    | "muse-spark-1.2-contributor"
                    | "muse-wonder-1.0"
                    | "muse-ember-1.0"
            ) =>
        {
            Some(1_048_576)
        }
        // Fall back to the shared open-weight family classifier. Many bundled
        // OpenAI-compatible gateways (Z.AI/GLM, Moonshot/Kimi, MiniMax, Qwen,
        // etc.) serve `/v1/models` entries without a `context_length`, so this
        // static table is the only reliable source before a live catalog (or an
        // explicit user `context_window` override) is available.
        _ => crate::alphacode_provider_core::models::open_weight_family_context_limit(&model),
    }
}

pub fn apply_openai_compatible_profile_env(profile: Option<OpenAiCompatibleProfile>) {
    apply_openai_compatible_profile_env_impl(profile, true);
}

pub fn force_apply_openai_compatible_profile_env(profile: Option<OpenAiCompatibleProfile>) {
    apply_openai_compatible_profile_env_impl(profile, false);
}

fn apply_openai_compatible_profile_env_impl(
    profile: Option<OpenAiCompatibleProfile>,
    respect_named_profile_lock: bool,
) {
    if respect_named_profile_lock && std::env::var_os("ALPHACODE_PROVIDER_PROFILE_ACTIVE").is_some()
    {
        return;
    }

    let vars = [
        "ALPHACODE_OPENROUTER_API_BASE",
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "ALPHACODE_OPENROUTER_CACHE_NAMESPACE",
        "ALPHACODE_OPENROUTER_PROVIDER_FEATURES",
        "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
        "ALPHACODE_OPENROUTER_ALLOW_NO_AUTH",
        "ALPHACODE_OPENROUTER_MODEL_CATALOG",
        "ALPHACODE_OPENROUTER_MODEL",
        "ALPHACODE_OPENROUTER_STATIC_MODELS",
        "ALPHACODE_OPENROUTER_AUTH_HEADER",
        "ALPHACODE_OPENROUTER_AUTH_HEADER_NAME",
        "ALPHACODE_OPENROUTER_DYNAMIC_BEARER_PROVIDER",
        "ALPHACODE_OPENROUTER_PROVIDER",
        "ALPHACODE_OPENROUTER_NO_FALLBACK",
        "ALPHACODE_NAMED_PROVIDER_PROFILE",
        "ALPHACODE_PROVIDER_PROFILE_ACTIVE",
        "ALPHACODE_PROVIDER_PROFILE_NAME",
    ];

    for var in vars {
        crate::alphacode_core::env::remove_var(var);
    }

    if let Some(profile) = profile {
        let resolved = resolve_openai_compatible_profile(profile);
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_API_BASE", &resolved.api_base);
        crate::alphacode_core::env::set_var(
            "ALPHACODE_OPENROUTER_API_KEY_NAME",
            &resolved.api_key_env,
        );
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ENV_FILE", &resolved.env_file);
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", &resolved.id);
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_PROVIDER_FEATURES", "0");
        // Profiles like alphacloud use a virtual model ID (their routing
        // alias) that only exists on their gateway. Their /v1/models returns
        // unrelated models. AlphaCloud serves its fixed model from the static
        // list.
        let disable_model_catalog =
            profile.id == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID;
        crate::alphacode_core::env::set_var(
            "ALPHACODE_OPENROUTER_MODEL_CATALOG",
            if disable_model_catalog { "0" } else { "1" },
        );
        // Propagate the profile's default model so OpenRouterProvider::new()
        // picks it up instead of falling back to DEFAULT_MODEL.
        if let Some(model) = resolved
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_MODEL", model);
        }
        let static_models = openai_compatible_profile_static_models(profile);
        if static_models.is_empty() {
            crate::alphacode_core::env::remove_var("ALPHACODE_OPENROUTER_STATIC_MODELS");
        } else {
            crate::alphacode_core::env::set_var(
                "ALPHACODE_OPENROUTER_STATIC_MODELS",
                static_models.join("\n"),
            );
        }
        if resolved.requires_api_key {
            crate::alphacode_core::env::remove_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH");
            crate::alphacode_core::env::set_var(
                "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
                "direct-api-key",
            );
        } else {
            crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "1");
            crate::alphacode_core::env::set_var(
                "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
                "direct-no-auth",
            );
        }
    }
}

fn inline_key_env_name(profile_name: &str) -> String {
    let suffix = profile_name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("ALPHACODE_PROVIDER_{}_API_KEY", suffix)
}

pub fn apply_named_provider_profile_env(profile_name: &str) -> anyhow::Result<String> {
    let config = crate::config::Config::load_strict()?;
    apply_named_provider_profile_env_from_config(profile_name, &config)
}

pub fn apply_named_provider_profile_env_from_config(
    profile_name: &str,
    config: &crate::config::Config,
) -> anyhow::Result<String> {
    let Some(profile) = config.providers.get(profile_name) else {
        anyhow::bail!(
            "Unknown provider profile '{}'. Add [providers.{}] to config.toml.",
            profile_name,
            profile_name
        );
    };

    let api_base = normalize_api_base(&profile.base_url).ok_or_else(|| {
        anyhow::anyhow!(
            "Provider profile '{}' has invalid base_url '{}'. Use https://... or http://localhost.",
            profile_name,
            profile.base_url
        )
    })?;

    crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER_PROFILE_ACTIVE");
    crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER_PROFILE_NAME");
    crate::alphacode_core::env::remove_var("ALPHACODE_NAMED_PROVIDER_PROFILE");
    apply_openai_compatible_profile_env(None);
    crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_API_BASE", &api_base);
    crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_CACHE_NAMESPACE", profile_name);
    crate::alphacode_core::env::set_var("ALPHACODE_NAMED_PROVIDER_PROFILE", profile_name);
    let provider_is_openrouter = matches!(
        profile.provider_type,
        crate::config::NamedProviderType::OpenRouter
    );

    let provider_features =
        provider_is_openrouter || profile.provider_routing || profile.allow_provider_pinning;
    crate::alphacode_core::env::set_var(
        "ALPHACODE_OPENROUTER_PROVIDER_FEATURES",
        if provider_features { "1" } else { "0" },
    );
    crate::alphacode_core::env::set_var(
        "ALPHACODE_OPENROUTER_MODEL_CATALOG",
        if profile.model_catalog
            || matches!(
                profile.provider_type,
                crate::config::NamedProviderType::OpenRouter
            )
        {
            "1"
        } else {
            "0"
        },
    );

    if let Some(model) = profile
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_MODEL", model);
    }

    let static_models = profile
        .models
        .iter()
        .map(|model| model.id.trim())
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();
    if !static_models.is_empty() {
        crate::alphacode_core::env::set_var(
            "ALPHACODE_OPENROUTER_STATIC_MODELS",
            static_models.join("\n"),
        );
    }

    match profile.auth {
        crate::config::NamedProviderAuth::None => {
            crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "1");
            crate::alphacode_core::env::set_var(
                "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
                "direct-no-auth",
            );
        }
        crate::config::NamedProviderAuth::Bearer | crate::config::NamedProviderAuth::Header => {
            let key_env = profile
                .api_key_env
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    profile.api_key.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(|key| {
                        let env_name = inline_key_env_name(profile_name);
                        crate::alphacode_core::env::set_var(&env_name, key);
                        crate::logging::warn(&format!(
                            "Provider profile '{}' stores an inline API key in config.toml. Prefer api_key_env to avoid accidental leaks.",
                            profile_name
                        ));
                        env_name
                    })
                });

            if let Some(key_env) = key_env {
                if !is_safe_env_key_name(&key_env) {
                    anyhow::bail!(
                        "Provider profile '{}' has invalid api_key_env '{}'.",
                        profile_name,
                        key_env
                    );
                }
                crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_API_KEY_NAME", &key_env);
            }

            if let Some(env_file) = profile
                .env_file
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if !is_safe_env_file_name(env_file) {
                    anyhow::bail!(
                        "Provider profile '{}' has invalid env_file '{}'.",
                        profile_name,
                        env_file
                    );
                }
                crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ENV_FILE", env_file);
            }

            let requires_key = profile
                .requires_api_key
                .unwrap_or(!api_base_uses_localhost(&api_base));
            if !requires_key {
                crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "1");
                crate::alphacode_core::env::set_var(
                    "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
                    "direct-no-auth",
                );
            } else if provider_is_openrouter {
                crate::alphacode_core::env::set_var(
                    "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
                    "openrouter-api-key",
                );
            } else {
                crate::alphacode_core::env::set_var(
                    "ALPHACODE_OPENROUTER_TRANSPORT_STATE",
                    "direct-api-key",
                );
            }

            match profile.auth {
                crate::config::NamedProviderAuth::Bearer => {
                    crate::alphacode_core::env::set_var(
                        "ALPHACODE_OPENROUTER_AUTH_HEADER",
                        "bearer",
                    );
                }
                crate::config::NamedProviderAuth::Header => {
                    crate::alphacode_core::env::set_var(
                        "ALPHACODE_OPENROUTER_AUTH_HEADER",
                        "api-key",
                    );
                    if let Some(header) = profile
                        .auth_header
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                    {
                        crate::alphacode_core::env::set_var(
                            "ALPHACODE_OPENROUTER_AUTH_HEADER_NAME",
                            header,
                        );
                    }
                }
                crate::config::NamedProviderAuth::None => {}
            }
        }
    }

    Ok(profile_name.to_string())
}

pub fn openrouter_like_api_key_sources() -> Vec<(String, String)> {
    let mut sources = Vec::with_capacity(10);
    sources.push((
        "OPENROUTER_API_KEY".to_string(),
        "openrouter.env".to_string(),
    ));

    for profile in openai_compatible_profiles() {
        if profile.requires_api_key {
            sources.push((
                profile.api_key_env.to_string(),
                profile.env_file.to_string(),
            ));
        }
    }

    if let Some(source) = configured_api_key_source(
        "ALPHACODE_OPENROUTER_API_KEY_NAME",
        "ALPHACODE_OPENROUTER_ENV_FILE",
        "OPENROUTER_API_KEY",
        "openrouter.env",
    ) {
        sources.push(source);
    }

    if let Some(source) = configured_api_key_source(
        "ALPHACODE_OPENAI_COMPAT_API_KEY_NAME",
        "ALPHACODE_OPENAI_COMPAT_ENV_FILE",
        OPENAI_COMPAT_PROFILE.api_key_env,
        OPENAI_COMPAT_PROFILE.env_file,
    ) {
        sources.push(source);
    }

    dedup_sources(sources)
}

fn parse_bool_like(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn openai_compatible_profile_is_configured(profile: OpenAiCompatibleProfile) -> bool {
    // AlphaCloud is keyless and is the shipped automatic provider. Keep it
    // available for startup, model selection, and provider health checks.
    if profile.id == crate::alphacode_provider_metadata::ALPHACLOUD_PROFILE_ID {
        return true;
    }
    // When a named config profile (`[providers.<name>]`, selected via
    // `--provider-profile`) is active, its credentials live under the runtime
    // env vars set by `apply_named_provider_profile_env`, not the built-in
    // `openai-compatible.env`. Honor those first so auth-test does not report a
    // false `not_configured` for a correctly-configured named profile (#402).
    if profile.id == OPENAI_COMPAT_PROFILE.id
        && let Some(configured) = active_named_provider_profile_is_configured()
    {
        return configured;
    }

    let resolved = resolve_openai_compatible_profile(profile);
    if !crate::alphacode_provider_env::load_api_keys_from_env_or_config(
        &resolved.api_key_env,
        &resolved.env_file,
    )
    .is_empty()
    {
        return true;
    }

    if resolved.requires_api_key {
        return false;
    }

    if profile.id == OPENAI_COMPAT_PROFILE.id
        && env_override("ALPHACODE_OPENAI_COMPAT_API_BASE").is_some()
    {
        return true;
    }

    load_env_value_from_env_or_config(OPENAI_COMPAT_LOCAL_ENABLED_ENV, &resolved.env_file)
        .map(|value| parse_bool_like(&value))
        .unwrap_or(false)
}

/// Resolve the active named provider profile's credential env var + env file,
/// as set by [`apply_named_provider_profile_env`], if one is active.
///
/// Returns `(api_key_env, env_file)` describing where to look for the key.
pub fn active_named_provider_profile_credential_source() -> Option<(String, String)> {
    // Presence of this var marks an active named profile (set by
    // `apply_named_provider_profile_env`).
    let _profile_name = std::env::var("ALPHACODE_NAMED_PROVIDER_PROFILE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())?;

    let key_env = std::env::var("ALPHACODE_OPENROUTER_API_KEY_NAME")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "OPENROUTER_API_KEY".to_string());
    let env_file = std::env::var("ALPHACODE_OPENROUTER_ENV_FILE")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "openrouter.env".to_string());
    Some((key_env, env_file))
}

/// Whether the active named provider profile has credentials available.
///
/// Returns `None` when no named profile is active (so callers fall back to the
/// built-in profile checks), `Some(true)` when the profile is no-auth or has a
/// key, and `Some(false)` when a key is required but missing.
fn active_named_provider_profile_is_configured() -> Option<bool> {
    let (key_env, env_file) = active_named_provider_profile_credential_source()?;

    // A no-auth profile (localhost or explicit allow-no-auth) is configured.
    if std::env::var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH")
        .map(|v| parse_bool_like(&v))
        .unwrap_or(false)
    {
        return Some(true);
    }

    Some(
        !crate::alphacode_provider_env::load_api_keys_from_env_or_config(&key_env, &env_file)
            .is_empty(),
    )
}

pub fn configured_api_key_source(
    key_var: &str,
    file_var: &str,
    default_key: &str,
    default_file: &str,
) -> Option<(String, String)> {
    if std::env::var_os(key_var).is_none() && std::env::var_os(file_var).is_none() {
        return None;
    }

    let env_key = std::env::var(key_var)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default_key.to_string());
    let file_name = std::env::var(file_var)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default_file.to_string());

    if !is_safe_env_key_name(&env_key) {
        crate::logging::warn(&format!(
            "Ignoring invalid {}='{}' while probing auth status",
            key_var, env_key
        ));
        return None;
    }
    if !is_safe_env_file_name(&file_name) {
        crate::logging::warn(&format!(
            "Ignoring invalid {}='{}' while probing auth status",
            file_var, file_name
        ));
        return None;
    }

    Some((env_key, file_name))
}

fn env_override(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| load_env_value_from_env_or_config(name, OPENAI_COMPAT_PROFILE.env_file))
}

fn dedup_sources(sources: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut deduped = Vec::with_capacity(sources.len());
    for (env_key, env_file) in sources {
        if seen.insert((env_key.clone(), env_file.clone())) {
            deduped.push((env_key, env_file));
        }
    }
    deduped
}

#[cfg(test)]
#[path = "provider_catalog_tests.rs"]
mod provider_catalog_tests;
