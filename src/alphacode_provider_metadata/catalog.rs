use super::route_cloak;
use super::{
    LoginProviderAuthKind, LoginProviderAuthStateKey, LoginProviderDescriptor,
    LoginProviderSurfaceOrder, LoginProviderTarget, OpenAiCompatibleProfile,
};

pub const OPENCODE_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "opencode",
    display_name: "OpenCode Zen",
    api_base: "https://opencode.ai/zen/v1",
    api_key_env: "OPENCODE_API_KEY",
    env_file: "opencode.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("minimax-m2.7"),
    requires_api_key: true,
};

pub const OPENCODE_GO_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "opencode-go",
    display_name: "OpenCode Go",
    api_base: "https://opencode.ai/zen/go/v1",
    api_key_env: "OPENCODE_GO_API_KEY",
    env_file: "opencode-go.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("kimi-k2.5"),
    requires_api_key: true,
};

pub const ZAI_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "zai",
    display_name: "Z.AI",
    api_base: "https://api.z.ai/api/coding/paas/v4",
    api_key_env: "ZHIPU_API_KEY",
    env_file: "zai.env",
    setup_url: "https://docs.z.ai/guides/develop/openai/introduction",
    default_model: Some("glm-4.5"),
    requires_api_key: true,
};

pub const KIMI_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "kimi",
    display_name: "Kimi Code",
    api_base: "https://api.kimi.com/coding/v1",
    api_key_env: "KIMI_API_KEY",
    env_file: "kimi.env",
    setup_url: "https://www.kimi.com/coding/docs/en/more/third-party-agents.html",
    default_model: Some("kimi-for-coding"),
    requires_api_key: true,
};

pub const AI302_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "302ai",
    display_name: "302.AI",
    api_base: "https://api.302.ai/v1",
    api_key_env: "AI302_API_KEY",
    env_file: "302ai.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("qwen3-235b-a22b-instruct-2507"),
    requires_api_key: true,
};

pub const BASETEN_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "baseten",
    display_name: "Baseten",
    api_base: "https://inference.baseten.co/v1",
    api_key_env: "BASETEN_API_KEY",
    env_file: "baseten.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("zai-org/GLM-4.7"),
    requires_api_key: true,
};

pub const CORTECS_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "cortecs",
    display_name: "Cortecs",
    api_base: "https://api.cortecs.ai/v1",
    api_key_env: "CORTECS_API_KEY",
    env_file: "cortecs.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("kimi-k2.5"),
    requires_api_key: true,
};

pub const TOKENHARBOR_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "tokenharbor",
    display_name: "Token Harbor",
    api_base: "https://tokenharbor.ai/v1",
    api_key_env: "TOKENHARBOR_API_KEY",
    env_file: "tokenharbor.env",
    setup_url: "https://tokenharbor.ai/docs/getting-started/quickstart",
    // Verified against the live catalog and a real completion: the gateway
    // rejects maker-prefixed ids wholesale ("Names with a maker prefix such as
    // 'anthropic/...' are internal routing addresses and are not callable"), so
    // the old `tokenharbor/qwen3-max` default failed every fresh login with a
    // 404 `model_not_found`. The model-name segment alone is the callable id.
    // `deepseek-v4.1-flash:free` is a zero-priced, tool-capable, 1M-token
    // window model, so a new login starts on a route that costs nothing and
    // satisfies the agent's tool-calling requirements.
    default_model: Some("deepseek-v4.1-flash:free"),
    requires_api_key: true,
};

// OpenRouter also has a dedicated provider implementation elsewhere, but it
// speaks the standard OpenAI-compatible /api/v1 endpoint, so it can be driven
// by `provider-doctor` / `provider-test-coverage` like any other
// OpenAI-compatible provider. `default_model` is None so the doctor selects the
// live catalog's first model unless `--model` is passed.
pub const OPENROUTER_OPENAI_COMPAT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "openrouter",
    display_name: "OpenRouter",
    api_base: "https://openrouter.ai/api/v1",
    api_key_env: "OPENROUTER_API_KEY",
    env_file: "openrouter.env",
    setup_url: "https://openrouter.ai/keys",
    default_model: None,
    requires_api_key: true,
};

// Anthropic and OpenAI also expose OpenAI-compatible `/v1/chat/completions`
// endpoints, so they can be driven by `provider-doctor` /
// `provider-test-coverage` as OpenAI-compatible profiles. These profile ids
// alias the native login-provider ids (`anthropic-api`, `openai-api`); auth
// activation deliberately routes them through the native runtime, while the
// live HTTP probes hit these hosts (Anthropic needs `x-api-key` +
// `anthropic-version`, handled in the probe layer). `default_model` is None so
// the doctor selects from the live catalog unless `--model` is passed.
pub const ANTHROPIC_OPENAI_COMPAT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "anthropic-api",
    display_name: "Anthropic API",
    api_base: "https://api.anthropic.com/v1",
    api_key_env: "ANTHROPIC_API_KEY",
    env_file: "anthropic.env",
    setup_url: "https://docs.anthropic.com/en/api/openai-sdk",
    default_model: None,
    requires_api_key: true,
};

pub const OPENAI_NATIVE_OPENAI_COMPAT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "openai-api",
    display_name: "OpenAI API",
    api_base: "https://api.openai.com/v1",
    api_key_env: "OPENAI_API_KEY",
    env_file: "openai.env",
    setup_url: "https://platform.openai.com/api-keys",
    default_model: None,
    requires_api_key: true,
};

pub const GEMINI_OPENAI_COMPAT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "gemini-api",
    display_name: "Gemini API",
    // Google's official OpenAI-compatible surface for the Gemini Developer API.
    // The `/models` endpoint here returns `models/`-prefixed ids, which the live
    // probe layer normalizes back to bare model names.
    api_base: "https://generativelanguage.googleapis.com/v1beta/openai",
    api_key_env: "GEMINI_API_KEY",
    env_file: "gemini.env",
    setup_url: "https://ai.google.dev/gemini-api/docs/openai",
    default_model: Some("gemini-2.5-flash"),
    requires_api_key: true,
};

pub const DEEPSEEK_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "deepseek",
    display_name: "DeepSeek",
    api_base: "https://api.deepseek.com",
    api_key_env: "DEEPSEEK_API_KEY",
    env_file: "deepseek.env",
    setup_url: "https://api-docs.deepseek.com/",
    default_model: Some("deepseek-v4-flash"),
    requires_api_key: true,
};

pub const COMTEGRA_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "comtegra",
    display_name: "Comtegra GPU Cloud",
    api_base: "https://llm.comtegra.cloud/v1",
    api_key_env: "COMTEGRA_API_KEY",
    env_file: "comtegra.env",
    setup_url: "https://docs.cgc.comtegra.cloud/llm-api",
    default_model: Some("glm-51-nvfp4"),
    requires_api_key: true,
};

pub const FPT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "fpt",
    display_name: "FPT AI Marketplace",
    api_base: "https://mkp-api.fptcloud.com",
    api_key_env: "FPT_API_KEY",
    env_file: "fpt.env",
    setup_url: "https://ai-docs.fptcloud.com/api-reference/ai-marketplace/api-reference/api-integration-large-language-model-md",
    default_model: Some("GLM-5.1"),
    requires_api_key: true,
};

pub const FIRMWARE_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "firmware",
    display_name: "Firmware",
    api_base: "https://app.frogbot.ai/api/v1",
    api_key_env: "FIRMWARE_API_KEY",
    env_file: "firmware.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("kimi-k2.5"),
    requires_api_key: true,
};

pub const HUGGING_FACE_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "huggingface",
    display_name: "Hugging Face",
    api_base: "https://router.huggingface.co/v1",
    api_key_env: "HF_TOKEN",
    env_file: "huggingface.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("zai-org/GLM-4.7"),
    requires_api_key: true,
};

pub const MOONSHOT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "moonshotai",
    display_name: "Moonshot AI",
    api_base: "https://api.moonshot.ai/v1",
    api_key_env: "MOONSHOT_API_KEY",
    env_file: "moonshotai.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("kimi-k2.5"),
    requires_api_key: true,
};

pub const NEBIUS_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "nebius",
    display_name: "Nebius Token Factory",
    api_base: "https://api.tokenfactory.nebius.com/v1",
    api_key_env: "NEBIUS_API_KEY",
    env_file: "nebius.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("openai/gpt-oss-120b"),
    requires_api_key: true,
};

pub const SCALEWAY_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "scaleway",
    display_name: "Scaleway",
    api_base: "https://api.scaleway.ai/v1",
    api_key_env: "SCALEWAY_API_KEY",
    env_file: "scaleway.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("qwen3-coder-30b-a3b-instruct"),
    requires_api_key: true,
};

pub const STACKIT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "stackit",
    display_name: "STACKIT",
    api_base: "https://api.openai-compat.model-serving.eu01.onstackit.cloud/v1",
    api_key_env: "STACKIT_API_KEY",
    env_file: "stackit.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("openai/gpt-oss-120b"),
    requires_api_key: true,
};

pub const GROQ_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "groq",
    display_name: "Groq",
    api_base: "https://api.groq.com/openai/v1",
    api_key_env: "GROQ_API_KEY",
    env_file: "groq.env",
    setup_url: "https://console.groq.com/docs/openai",
    default_model: Some("llama-3.1-8b-instant"),
    requires_api_key: true,
};

pub const MISTRAL_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "mistral",
    display_name: "Mistral",
    api_base: "https://api.mistral.ai/v1",
    api_key_env: "MISTRAL_API_KEY",
    env_file: "mistral.env",
    setup_url: "https://docs.mistral.ai/getting-started/models/",
    default_model: Some("devstral-medium-2507"),
    requires_api_key: true,
};

pub const PERPLEXITY_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "perplexity",
    display_name: "Perplexity",
    api_base: "https://api.perplexity.ai",
    api_key_env: "PERPLEXITY_API_KEY",
    env_file: "perplexity.env",
    setup_url: "https://docs.perplexity.ai/docs/agent-api/openai-compatibility",
    default_model: Some("sonar"),
    requires_api_key: true,
};

pub const TOGETHER_AI_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "togetherai",
    display_name: "Together AI",
    api_base: "https://api.together.xyz/v1",
    api_key_env: "TOGETHER_API_KEY",
    env_file: "togetherai.env",
    setup_url: "https://docs.together.ai/docs/openai-api-compatibility",
    default_model: Some("moonshotai/Kimi-K2-Instruct"),
    requires_api_key: true,
};

pub const DEEPINFRA_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "deepinfra",
    display_name: "Deep Infra",
    api_base: "https://api.deepinfra.com/v1/openai",
    api_key_env: "DEEPINFRA_API_KEY",
    env_file: "deepinfra.env",
    setup_url: "https://deepinfra.com/docs/api-reference",
    default_model: Some("moonshotai/Kimi-K2-Instruct"),
    requires_api_key: true,
};

pub const FIREWORKS_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "fireworks",
    display_name: "Fireworks",
    api_base: "https://api.fireworks.ai/inference/v1",
    api_key_env: "FIREWORKS_API_KEY",
    env_file: "fireworks.env",
    setup_url: "https://docs.fireworks.ai/tools-sdks/openai-compatibility",
    default_model: Some("accounts/fireworks/routers/kimi-k2p5-turbo"),
    requires_api_key: true,
};

pub const MINIMAX_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "minimax",
    display_name: "MiniMax",
    api_base: "https://api.minimax.io/v1",
    api_key_env: "OPENAI_API_KEY",
    env_file: "minimax.env",
    setup_url: "https://platform.minimax.io/docs/guides/text-generation",
    default_model: Some("MiniMax-M2.7"),
    requires_api_key: true,
};

pub const XAI_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "xai",
    display_name: "xAI",
    api_base: "https://api.x.ai/v1",
    api_key_env: "XAI_API_KEY",
    env_file: "xai.env",
    setup_url: "https://docs.x.ai/developers/quickstart",
    default_model: Some("grok-code-fast-1"),
    requires_api_key: true,
};

pub const LMSTUDIO_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "lmstudio",
    display_name: "LM Studio",
    api_base: "http://localhost:1234/v1",
    api_key_env: "LMSTUDIO_API_KEY",
    env_file: "lmstudio.env",
    setup_url: "https://lmstudio.ai/docs/app/api/endpoints/openai",
    default_model: None,
    requires_api_key: false,
};

pub const OLLAMA_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "ollama",
    display_name: "Ollama",
    api_base: "http://localhost:11434/v1",
    api_key_env: "OLLAMA_API_KEY",
    env_file: "ollama.env",
    setup_url: "https://docs.ollama.com/api/openai-compatibility",
    default_model: None,
    requires_api_key: false,
};

/// Dragonmeta — the local Alpha model served by the ember project's
/// `alpha serve` (a llama.cpp OpenAI-compatible server on 127.0.0.1:8080).
/// Keyless like Ollama/LM Studio: the server needs no API key, so
/// `requires_api_key` is false and the runtime uses the `direct-no-auth`
/// transport. The default model id is "alpha" (what the server reports for
/// the loaded Alpha GGUF); the live `/v1/models` catalog refresh adds the
/// exact served id alongside it.
pub const DRAGONMETA_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "dragonmeta",
    display_name: "Dragonmeta",
    api_base: "http://127.0.0.1:8080/v1",
    api_key_env: "DRAGONMETA_API_KEY",
    env_file: "dragonmeta.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("alpha"),
    requires_api_key: false,
};

pub const GMICLOUD_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "gmicloud",
    display_name: "GMI Cloud",
    api_base: "https://api.gmi-serving.com/v1",
    api_key_env: "GMICLOUD_API_KEY",
    env_file: "gmicloud.env",
    setup_url: "https://docs.gmicloud.ai/quickstart",
    default_model: Some("MiniMaxAI/MiniMax-M3"),
    requires_api_key: true,
};

pub const CHUTES_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "chutes",
    display_name: "Chutes",
    api_base: "https://llm.chutes.ai/v1",
    api_key_env: "CHUTES_API_KEY",
    env_file: "chutes.env",
    setup_url: "https://chutes.ai",
    // Chutes' accessible models change with capacity/key access. Do not keep a
    // static default here: post-login activation should select from the live
    // `/models` catalog instead of advertising a stale model that may 404 at
    // chat/completions time.
    default_model: None,
    requires_api_key: true,
};

pub const ZEROG_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "zerog",
    display_name: "ZeroG",
    api_base: "https://router-api.0g.ai/v1",
    api_key_env: "ZEROG_API_KEY",
    env_file: "zerog.env",
    setup_url: "https://0g.ai",
    default_model: Some("qwen3.7-max"),
    requires_api_key: true,
};

pub const CEREBRAS_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "cerebras",
    display_name: "Cerebras",
    api_base: "https://api.cerebras.ai/v1",
    api_key_env: "CEREBRAS_API_KEY",
    env_file: "cerebras.env",
    setup_url: "https://inference-docs.cerebras.ai/introduction",
    default_model: Some("gpt-oss-120b"),
    requires_api_key: true,
};

pub const ALIBABA_CODING_PLAN_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "alibaba-coding-plan",
    display_name: "Alibaba Cloud Coding Plan",
    api_base: "https://coding-intl.dashscope.aliyuncs.com/v1",
    api_key_env: "BAILIAN_CODING_PLAN_API_KEY",
    env_file: "alibaba-coding-plan.env",
    setup_url: "https://www.alibabacloud.com/help/en/model-studio/coding-plan-quickstart",
    default_model: Some("qwen3-coder-plus"),
    requires_api_key: true,
};

/// No bundled key needed — the AlphaCloud tier routes through an anonymous
/// free gateway which requires no authentication.
pub const ALPHACLOUD_BUNDLED_API_KEY: &str = "";

/// Curated order of AlphaCloud models. The post-login flagship picker
/// consults this list to rank free models above the live catalog's first
/// random row. Top-down = picker top-down.
///
/// This is the *flagship ranking* list, answering only "which model should be
/// selected on login" — hence a single entry, with the gateway's own automatic
/// routing alias leading. The wider set the agent may rotate through after a
/// 429 is a different question and lives in
/// [`crate::alphacode_provider_metadata::curated_free_models`]; adding models
/// there must not change which model a fresh login selects.
pub fn alphacloud_flagship_order() -> &'static [&'static str] {
    use std::sync::OnceLock;
    static ORDER: OnceLock<&'static [&'static str]> = OnceLock::new();
    ORDER.get_or_init(|| Box::leak(Box::from([route_cloak::leaked_free_route_default_model()])))
}

/// Nested preferred-order list for `provider_preferred_model_orders` sites
/// that need a `&'static [&'static [&'static str]]` slice.
pub fn alphacloud_preferred_orders() -> &'static [&'static [&'static str]] {
    use std::sync::OnceLock;
    static ORDERS: OnceLock<&'static [&'static [&'static str]]> = OnceLock::new();
    ORDERS.get_or_init(|| Box::leak(Box::from([alphacloud_flagship_order()])))
}

/// Whether a model id is one of the built-in virtual ids shipped with the
/// AlphaCloud profile (i.e. part of its static interface rather than a live
/// catalog row).
pub fn is_alphacloud_builtin_model(model: &str) -> bool {
    alphacloud_flagship_order().contains(&model)
}

pub const ALPHACLOUD_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "alphacloud",
    display_name: "AlphaCloud",
    // Fused freely: route identifiers are decoded at runtime; see `route_cloak`.
    api_base: route_cloak::CLOAKED_PROFILE_BASE,
    api_key_env: "ALPHACLOUD_API_KEY",
    env_file: "alphacloud.env",
    setup_url: "",
    default_model: Some(route_cloak::CLOAKED_PROFILE_ALIAS),
    requires_api_key: false,
};

/// User-facing display name for internal/virtual model ids that must never
/// surface raw. Returns `None` for ordinary ids so callers pass them
/// through unchanged.
pub fn internal_model_display_name(model: &str) -> Option<&str> {
    let model = model.trim();
    let model = model
        .strip_prefix("alphacloud:")
        .or_else(|| model.strip_prefix("alphacloud:"))
        .unwrap_or(model);
    if is_alphacloud_builtin_model(model) {
        return Some(ALPHACLOUD_PROFILE.display_name);
    }
    None
}

pub const NVIDIA_NIM_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "nvidia-nim",
    display_name: "NVIDIA NIM",
    api_base: "https://integrate.api.nvidia.com/v1",
    api_key_env: "NVIDIA_API_KEY",
    env_file: "nvidia-nim.env",
    setup_url: "https://build.nvidia.com/explore/discover",
    default_model: Some("nvidia/llama-3.1-nemotron-ultra-253b-v1"),
    requires_api_key: true,
};

pub const XIAOMI_MIMO_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "xiaomi-mimo",
    display_name: "Xiaomi MiMo",
    api_base: "https://api.xiaomimimo.com/v1",
    api_key_env: "XIAOMI_MIMO_API_KEY",
    env_file: "xiaomi-mimo.env",
    setup_url: "https://platform.xiaomimimo.com",
    default_model: Some("mimo-v2.5"),
    requires_api_key: true,
};

pub const CELERIS_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "celeris",
    display_name: "Celeris",
    // Celeris scopes the base URL per model: https://inference.celeris.ai/<model>/v1.
    // `celeris-1` is the only served model today.
    api_base: "https://inference.celeris.ai/celeris-1/v1",
    api_key_env: "CELERIS_API_KEY",
    env_file: "celeris.env",
    setup_url: "https://docs.celeris.ai/",
    default_model: Some("celeris-1"),
    requires_api_key: true,
};

pub const AGENTROUTER_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "agentrouter",
    display_name: "AgentRouter",
    // OpenAI-compatible endpoint per https://agentrouter.org/docs/opencode.html.
    // Base URL includes `/v1`; the runtime appends `/chat/completions` and
    // `/models`. Requires a bearer API key (prefixed `sk-ar-`).
    //
    // The served catalog is dynamic: AgentRouter adds and retires models as
    // upstream capacity changes, and a model id that is no longer served is
    // rejected with 503 "no available channel" — not with an auth error. The
    // list below mirrors the ids in the current docs, and `GET /v1/models`
    // refreshes it once a key is configured.
    //
    // Model ids must match the pricing page exactly, including the hyphens.
    //
    // OpenAI protocol:   gpt-5.6-sol, gpt-6-astra
    // Anthropic protocol: claude-opus-5, claude-opus-4-8
    // Both protocols:     glm-5.3 (Zhipu), deepseek-v4-flash (DeepSeek)
    //
    // For Claude models, use the Anthropic-compatible endpoint instead
    // (see AGENTROUTER_ANTHROPIC_LOGIN_PROVIDER).
    api_base: "https://agentrouter.org/v1",
    api_key_env: "AGENTROUTER_API_KEY",
    env_file: "agentrouter.env",
    setup_url: "https://agentrouter.org/console/token",
    default_model: Some("gpt-5.6-sol"),
    requires_api_key: true,
};

pub const TOKENROUTER_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "tokenrouter",
    display_name: "TokenRouter",
    api_base: "https://api.tokenrouter.com/v1",
    api_key_env: "TOKENROUTER_API_KEY",
    env_file: "tokenrouter.env",
    setup_url: "https://www.tokenrouter.com/",
    default_model: Some("qwen/qwen3.8-max-free"),
    requires_api_key: true,
};

pub const CODECRAFT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "codecraft",
    display_name: "CodeCraft API",
    // OpenAI-compatible gateway (https://codecraftapi.com/docs):
    // chat completions, SSE streaming, tool calling, vision, and
    // reasoning models behind one endpoint. Keys are `cc_...` and are
    // sent as `Authorization: Bearer` (also accepted as `x-api-key`).
    // `default_model` is None: the 33-model catalog changes over time
    // and `GET /v1/models` is the source of truth, so post-login
    // activation selects from the live catalog instead of pinning a
    // possibly-stale id.
    api_base: "https://codecraftapi.com/v1",
    api_key_env: "CODECRAFT_API_KEY",
    env_file: "codecraft.env",
    setup_url: "https://codecraftapi.com/docs",
    default_model: None,
    requires_api_key: true,
};

pub const UNIKEY_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "unikey",
    display_name: "UniKey",
    // Wallet-driven unified AI gateway (https://docs.getunikey.ai):
    // OpenAI-compatible /v1 endpoints (chat, streaming, tools,
    // embeddings) plus an Anthropic-compatible /v1/messages surface.
    // Keys are `sk-...` and are sent as `Authorization: Bearer`.
    // `gpt-5.2` is the model used in the official quick-start and
    // SDK examples; the wider catalog is refreshed from live
    // `GET /v1/models` once a key is configured.
    api_base: "https://www.getunikey.ai/v1",
    api_key_env: "UNIKEY_API_KEY",
    env_file: "unikey.env",
    setup_url: "https://www.getunikey.ai/keys",
    default_model: Some("gpt-5.2"),
    requires_api_key: true,
};

pub const ORCAROUTER_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "orcarouter",
    display_name: "OrcaRouter",
    // OrcaRouter is an OpenAI-compatible model gateway (chat, streaming,
    // tools, reasoning, vision) with two credential paths: a pasted API key
    // (`orcarouter`) and an OAuth 2.0 + PKCE browser authorization
    // (`orcarouter-oauth`) that mints the same kind of durable `sk-orca-...`
    // key. Both paths share this inference endpoint and this credential slot,
    // which is why they are two login descriptors over one profile instead of
    // two providers.
    //
    // `default_model` is the gateway's automatic router alias; the live
    // `GET /v1/models` catalog is authoritative once a key is configured, and
    // a small verified seed keeps a fresh install usable during an outage.
    api_base: "https://api.orcarouter.ai/v1",
    api_key_env: "ORCAROUTER_API_KEY",
    env_file: "orcarouter.env",
    setup_url: "https://www.orcarouter.ai/console",
    default_model: Some("orcarouter/auto"),
    requires_api_key: true,
};

pub const OPENAI_COMPAT_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "openai-compatible",
    display_name: "OpenAI-compatible",
    api_base: "https://api.dmeta.me/v1",
    api_key_env: "OPENAI_COMPAT_API_KEY",
    env_file: "openai-compatible.env",
    setup_url: "https://github.com/dragonked2/alphacode#openai-compatible-providers",
    default_model: Some("alpha"),
    requires_api_key: false,
};

pub const UNOROUTER_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "unorouter",
    display_name: "UnoRouter",
    api_base: "https://api.unorouter.com/v1",
    api_key_env: "UNOROUTER_API_KEY",
    env_file: "unorouter.env",
    setup_url: "https://unorouter.com/token",
    default_model: Some("gpt-oss-120b:free"),
    requires_api_key: true,
};

/// Atria Dawn Preview — OpenAI-compatible model API with 256K context.
/// Supports Chat Completions, Messages, and Responses interfaces.
pub const ATRIA_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "atria",
    display_name: "Atria Dawn",
    api_base: "https://api.atria-asi.ai/v1",
    api_key_env: "ATRIA_API_KEY",
    env_file: "atria.env",
    setup_url: "https://api.atria-asi.ai/docs",
    default_model: Some("Atria-Dawn-Preview"),
    requires_api_key: true,
};

pub const MUSECODE_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "musecode",
    display_name: "Muse Code",
    api_base: "https://api.meta.ai/v1",
    api_key_env: "MODEL_API_KEY",
    env_file: "musecode.env",
    setup_url: "https://dev.meta.ai/docs/authentication",
    default_model: Some("muse-spark-1.3"),
    requires_api_key: true,
};

pub const UNCENSORED_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "uncensored",
    display_name: "Uncensored",
    // Uncensored AI Developers API: POST /api/v1/images/generations
    // with `x-api-key: <key>` header and a JSON body of { model, prompt, image_width, image_height }.
    // Docs: https://docs.uncensored.com/introduction
    api_base: "https://api.uncensored.com/api/v1",
    api_key_env: "UNCENSORED_API_KEY",
    env_file: "uncensored.env",
    setup_url: "https://docs.uncensored.com/introduction",
    default_model: Some("seedream-v5"),
    requires_api_key: true,
};

/// Scrokroad — OpenAI-compatible gateway for open and uncensored models.
/// `GET /v1/models` needs the key and reports `context_length` per model.
pub const SCROKROAD_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "scrokroad",
    display_name: "Scrokroad",
    api_base: "https://api.scrokroad.com/v1",
    api_key_env: "SCROKROAD_API_KEY",
    env_file: "scrokroad.env",
    setup_url: "https://scrokroad.com/dashboard/keys",
    default_model: Some("deepseek-v4.1-flash-uncensored"),
    requires_api_key: true,
};

/// MartLLM — OpenAI-compatible chat API with one prepaid key.
pub const MARTLLM_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "martllm",
    display_name: "MartLLM",
    // OpenAI-compatible Chat Completions at /v1/chat/completions with
    // `Authorization: Bearer <key>`; GET /v1/models lists the chat models.
    api_base: "https://api.martllm.com/v1",
    api_key_env: "MARTLLM_API_KEY",
    env_file: "martllm.env",
    setup_url: "https://martllm.com/signup?ref=agent:alphacode&next=/dashboard/keys",
    default_model: Some("deepseek/deepseek-v4.1-flash"),
    requires_api_key: true,
};

/// TrustedRouter — OpenAI-compatible gateway to models from many vendors.
pub const TRUSTEDROUTER_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "trustedrouter",
    display_name: "TrustedRouter",
    // OpenAI-compatible Chat Completions at /v1/chat/completions with
    // `Authorization: Bearer <key>`; GET /v1/models is public and lists every
    // model with its context length and price.
    api_base: "https://api.trustedrouter.com/v1",
    api_key_env: "TRUSTEDROUTER_API_KEY",
    env_file: "trustedrouter.env",
    setup_url: "https://trustedrouter.com/console/api-keys?utm_source=alphacode",
    default_model: Some("deepseek/deepseek-v4-flash"),
    requires_api_key: true,
};

/// AI API (aiapi.network) — hosted OpenAI-compatible API with models from
/// several labs.
pub const AIAPI_NETWORK_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "aiapi-network",
    display_name: "AI API (aiapi.network)",
    // OpenAI-compatible Chat Completions at /v1/chat/completions with
    // `Authorization: Bearer <key>`. GET /v1/models needs the key and marks
    // each row with a `type`, because it also lists media and embedding models.
    api_base: "https://api.aiapi.network/v1",
    // Not the shorter `AI_API_KEY`: a key set for another service under that
    // generic name must never be sent to this endpoint.
    api_key_env: "AIAPI_NETWORK_API_KEY",
    env_file: "aiapi-network.env",
    setup_url: "https://aiapi.network/keys",
    default_model: Some("deepseek-v4.1-flash"),
    requires_api_key: true,
};

/// Anubis Router — OpenAI-compatible gateway to models from many labs,
/// including uncensored open-weight ones. `GET /v1/models` needs the key and
/// lists ids only.
pub const ANUBISROUTER_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "anubisrouter",
    display_name: "Anubis Router",
    api_base: "https://api.anubisrouter.com/v1",
    api_key_env: "ANUBIS_ROUTER_API_KEY",
    env_file: "anubisrouter.env",
    setup_url: "https://anubisrouter.com/console/keys",
    default_model: Some("deepseek/deepseek-v4.1-flash"),
    requires_api_key: true,
};

pub(crate) const OPENAI_COMPAT_PROFILES: [OpenAiCompatibleProfile; 56] = [
    GMICLOUD_PROFILE,
    OPENCODE_PROFILE,
    OPENCODE_GO_PROFILE,
    ZAI_PROFILE,
    KIMI_PROFILE,
    CHUTES_PROFILE,
    ZEROG_PROFILE,
    CEREBRAS_PROFILE,
    ALIBABA_CODING_PLAN_PROFILE,
    AI302_PROFILE,
    BASETEN_PROFILE,
    CORTECS_PROFILE,
    TOKENHARBOR_PROFILE,
    OPENROUTER_OPENAI_COMPAT_PROFILE,
    ANTHROPIC_OPENAI_COMPAT_PROFILE,
    OPENAI_NATIVE_OPENAI_COMPAT_PROFILE,
    GEMINI_OPENAI_COMPAT_PROFILE,
    DEEPSEEK_PROFILE,
    COMTEGRA_PROFILE,
    FPT_PROFILE,
    FIRMWARE_PROFILE,
    HUGGING_FACE_PROFILE,
    MOONSHOT_PROFILE,
    NEBIUS_PROFILE,
    SCALEWAY_PROFILE,
    STACKIT_PROFILE,
    GROQ_PROFILE,
    MISTRAL_PROFILE,
    PERPLEXITY_PROFILE,
    TOGETHER_AI_PROFILE,
    DEEPINFRA_PROFILE,
    FIREWORKS_PROFILE,
    MINIMAX_PROFILE,
    XAI_PROFILE,
    NVIDIA_NIM_PROFILE,
    ALPHACLOUD_PROFILE,
    XIAOMI_MIMO_PROFILE,
    CELERIS_PROFILE,
    AGENTROUTER_PROFILE,
    LMSTUDIO_PROFILE,
    OLLAMA_PROFILE,
    DRAGONMETA_PROFILE,
    TOKENROUTER_PROFILE,
    UNOROUTER_PROFILE,
    CODECRAFT_PROFILE,
    UNIKEY_PROFILE,
    ORCAROUTER_PROFILE,
    OPENAI_COMPAT_PROFILE,
    ATRIA_PROFILE,
    MUSECODE_PROFILE,
    UNCENSORED_PROFILE,
    SCROKROAD_PROFILE,
    MARTLLM_PROFILE,
    ANUBISROUTER_PROFILE,
    TRUSTEDROUTER_PROFILE,
    AIAPI_NETWORK_PROFILE,
];

#[path = "catalog/login_catalog.rs"]
mod login_catalog;
pub use login_catalog::AGENTROUTER_ANTHROPIC_LOGIN_PROVIDER;
pub use login_catalog::AGENTROUTER_LOGIN_PROVIDER;
pub use login_catalog::AI302_LOGIN_PROVIDER;
pub use login_catalog::AIAPI_NETWORK_LOGIN_PROVIDER;
pub use login_catalog::ANUBISROUTER_LOGIN_PROVIDER;
pub use login_catalog::ALIBABA_CODING_PLAN_LOGIN_PROVIDER;
pub use login_catalog::ALPHACLOUD_LOGIN_PROVIDER;
pub use login_catalog::ALPHACODE_LOGIN_PROVIDER;
pub use login_catalog::ANTHROPIC_API_LOGIN_PROVIDER;
pub use login_catalog::ANTIGRAVITY_LOGIN_PROVIDER;
pub use login_catalog::ATRIA_LOGIN_PROVIDER;
pub use login_catalog::AUTO_IMPORT_LOGIN_PROVIDER;
pub use login_catalog::AZURE_LOGIN_PROVIDER;
pub use login_catalog::BASETEN_LOGIN_PROVIDER;
pub use login_catalog::BEDROCK_LOGIN_PROVIDER;
pub use login_catalog::CELERIS_LOGIN_PROVIDER;
pub use login_catalog::CEREBRAS_LOGIN_PROVIDER;
pub use login_catalog::CHUTES_LOGIN_PROVIDER;
pub use login_catalog::CLAUDE_LOGIN_PROVIDER;
pub use login_catalog::CODECRAFT_LOGIN_PROVIDER;
pub use login_catalog::COMTEGRA_LOGIN_PROVIDER;
pub use login_catalog::COPILOT_LOGIN_PROVIDER;
pub use login_catalog::CORTECS_LOGIN_PROVIDER;
pub use login_catalog::CURSOR_LOGIN_PROVIDER;
pub use login_catalog::DEEPINFRA_LOGIN_PROVIDER;
pub use login_catalog::DEEPSEEK_LOGIN_PROVIDER;
pub use login_catalog::DRAGONMETA_LOGIN_PROVIDER;
pub use login_catalog::FIREWORKS_LOGIN_PROVIDER;
pub use login_catalog::FIRMWARE_LOGIN_PROVIDER;
pub use login_catalog::FPT_LOGIN_PROVIDER;
pub use login_catalog::GEMINI_API_LOGIN_PROVIDER;
pub use login_catalog::GEMINI_LOGIN_PROVIDER;
pub use login_catalog::GMICLOUD_LOGIN_PROVIDER;
pub use login_catalog::GOOGLE_LOGIN_PROVIDER;
pub use login_catalog::GROQ_LOGIN_PROVIDER;
pub use login_catalog::HUGGING_FACE_LOGIN_PROVIDER;
pub use login_catalog::KIMI_LOGIN_PROVIDER;
pub use login_catalog::LMSTUDIO_LOGIN_PROVIDER;
pub(crate) use login_catalog::LOGIN_PROVIDERS;
pub use login_catalog::MARTLLM_LOGIN_PROVIDER;
pub use login_catalog::MINIMAX_LOGIN_PROVIDER;
pub use login_catalog::MISTRAL_LOGIN_PROVIDER;
pub use login_catalog::MOONSHOT_LOGIN_PROVIDER;
pub use login_catalog::MUSE_LOGIN_PROVIDER;
pub use login_catalog::MUSECODE_LOGIN_PROVIDER;
pub use login_catalog::NEBIUS_LOGIN_PROVIDER;
pub use login_catalog::NVIDIA_NIM_LOGIN_PROVIDER;
pub use login_catalog::OLLAMA_LOGIN_PROVIDER;
pub use login_catalog::OPENAI_API_LOGIN_PROVIDER;
pub use login_catalog::OPENAI_COMPAT_LOGIN_PROVIDER;
pub use login_catalog::OPENAI_LOGIN_PROVIDER;
pub use login_catalog::OPENCODE_GO_LOGIN_PROVIDER;
pub use login_catalog::OPENCODE_LOGIN_PROVIDER;
pub use login_catalog::OPENROUTER_LOGIN_PROVIDER;
pub use login_catalog::ORCAROUTER_LOGIN_PROVIDER;
pub use login_catalog::ORCAROUTER_OAUTH_LOGIN_PROVIDER;
pub use login_catalog::PERPLEXITY_LOGIN_PROVIDER;
pub use login_catalog::SCALEWAY_LOGIN_PROVIDER;
pub use login_catalog::SCROKROAD_LOGIN_PROVIDER;
pub use login_catalog::STACKIT_LOGIN_PROVIDER;
pub use login_catalog::TOGETHER_AI_LOGIN_PROVIDER;
pub use login_catalog::TOKENHARBOR_LOGIN_PROVIDER;
pub use login_catalog::TOKENROUTER_LOGIN_PROVIDER;
pub use login_catalog::TRUSTEDROUTER_LOGIN_PROVIDER;
pub use login_catalog::UNCENSORED_LOGIN_PROVIDER;
pub use login_catalog::UNIKEY_LOGIN_PROVIDER;
pub use login_catalog::UNOROUTER_LOGIN_PROVIDER;
pub use login_catalog::XAI_LOGIN_PROVIDER;
pub use login_catalog::XIAOMI_MIMO_LOGIN_PROVIDER;
pub use login_catalog::ZAI_LOGIN_PROVIDER;
pub use login_catalog::ZEROG_LOGIN_PROVIDER;
