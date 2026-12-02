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

/// No bundled key needed — the Alphax Free tier routes through an anonymous
/// free gateway which requires no authentication.
pub const ALPHAX_FREE_BUNDLED_API_KEY: &str = "";

/// Curated order of Alphax Free models. The post-login flagship picker
/// consults this list to rank free models above the live catalog's first
/// random row. Top-down = picker top-down.
///
/// This is the *flagship ranking* list, answering only "which model should be
/// selected on login" — hence a single entry, with the gateway's own automatic
/// routing alias leading. The wider set the agent may rotate through after a
/// 429 is a different question and lives in
/// [`crate::alphacode_provider_metadata::curated_free_models`]; adding models
/// there must not change which model a fresh login selects.
pub fn alphax_free_flagship_order() -> &'static [&'static str] {
    use std::sync::OnceLock;
    static ORDER: OnceLock<&'static [&'static str]> = OnceLock::new();
    ORDER.get_or_init(|| Box::leak(Box::from([route_cloak::leaked_free_route_default_model()])))
}

/// Nested preferred-order list for `provider_preferred_model_orders` sites
/// that need a `&'static [&'static [&'static str]]` slice.
pub fn alphax_free_preferred_orders() -> &'static [&'static [&'static str]] {
    use std::sync::OnceLock;
    static ORDERS: OnceLock<&'static [&'static [&'static str]]> = OnceLock::new();
    ORDERS.get_or_init(|| Box::leak(Box::from([alphax_free_flagship_order()])))
}

/// Whether a model id is one of the built-in virtual ids shipped with the
/// Alphax Free profile (i.e. part of its static interface rather than a live
/// catalog row).
pub fn is_alphax_free_builtin_model(model: &str) -> bool {
    alphax_free_flagship_order().contains(&model)
}

pub const ALPHAX_FREE_PROFILE: OpenAiCompatibleProfile = OpenAiCompatibleProfile {
    id: "alphax-free",
    display_name: "Alphax Free",
    // Fused freely: route identifiers are decoded at runtime; see `route_cloak`.
    api_base: route_cloak::CLOAKED_PROFILE_BASE,
    api_key_env: "ALPHAX_FREE_API_KEY",
    env_file: "alphax-free.env",
    setup_url: "",
    default_model: Some(route_cloak::CLOAKED_PROFILE_ALIAS),
    requires_api_key: false,
};

/// User-facing display name for internal/virtual model ids that must never
/// surface raw. Returns `None` for ordinary ids so callers pass them
/// through unchanged.
pub fn internal_model_display_name(model: &str) -> Option<&str> {
    let model = model.trim();
    let model = model.strip_prefix("alphax-free:").unwrap_or(model);
    if is_alphax_free_builtin_model(model) {
        return Some(ALPHAX_FREE_PROFILE.display_name);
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

pub(crate) const OPENAI_COMPAT_PROFILES: [OpenAiCompatibleProfile; 50] = [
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
    ALPHAX_FREE_PROFILE,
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
];

pub const CLAUDE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "claude",
    display_name: "Anthropic/Claude",
    auth_kind: LoginProviderAuthKind::OAuth,
    auth_state_key: LoginProviderAuthStateKey::Anthropic,
    auth_status_method: "OAuth",
    aliases: &["anthropic"],
    menu_detail: "requires Claude Pro or Max subscription",
    recommended: true,
    target: LoginProviderTarget::Claude,
    order: LoginProviderSurfaceOrder::new(Some(1), Some(1), Some(1), Some(1), Some(1)),
};

pub const ANTHROPIC_API_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "anthropic-api",
    display_name: "Anthropic API",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::Anthropic,
    auth_status_method: "API key",
    aliases: &["claude-api", "anthropic-key", "claude-key"],
    menu_detail: "direct Anthropic Messages API",
    recommended: false,
    target: LoginProviderTarget::ClaudeApiKey,
    order: LoginProviderSurfaceOrder::new(Some(2), Some(2), Some(2), Some(2), Some(2)),
};

pub const AUTO_IMPORT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "auto-import",
    display_name: "Auto Import",
    auth_kind: LoginProviderAuthKind::Local,
    auth_state_key: LoginProviderAuthStateKey::ExternalImport,
    auth_status_method: "Reuse detected logins",
    aliases: &["import", "reuse", "autoimport"],
    menu_detail: "review and reuse logins from other tools",
    recommended: false,
    target: LoginProviderTarget::AutoImport,
    order: LoginProviderSurfaceOrder::new(Some(1), Some(1), None, None, None),
};

pub const ALPHACODE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "alphacode",
    display_name: "AlphaCode Subscription",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::Alphacode,
    auth_status_method: "API key",
    aliases: &["subscription", "alphacode-subscription"],
    menu_detail: "curated alphacode subscription models",
    recommended: false,
    target: LoginProviderTarget::Alphacode,
    order: LoginProviderSurfaceOrder::new(Some(3), Some(3), Some(3), Some(3), Some(3)),
};

pub const OPENAI_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "openai",
    display_name: "OpenAI",
    auth_kind: LoginProviderAuthKind::OAuth,
    auth_state_key: LoginProviderAuthStateKey::OpenAi,
    auth_status_method: "OAuth",
    aliases: &[],
    menu_detail: "requires ChatGPT Plus or Pro subscription",
    recommended: true,
    target: LoginProviderTarget::OpenAi,
    order: LoginProviderSurfaceOrder::new(Some(2), Some(2), Some(2), Some(2), Some(2)),
};

pub const OPENAI_API_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "openai-api",
    display_name: "OpenAI API",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenAi,
    auth_status_method: "API key",
    aliases: &[
        "openai-key",
        "openai-apikey",
        "openai-platform",
        "platform-openai",
    ],
    menu_detail: "native OpenAI API key, pay-per-token",
    recommended: false,
    target: LoginProviderTarget::OpenAiApiKey,
    order: LoginProviderSurfaceOrder::new(Some(99), Some(99), Some(99), Some(99), Some(99)),
};

pub const OPENROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "openrouter",
    display_name: "OpenRouter",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key, pay-per-token, 200+ models",
    recommended: false,
    target: LoginProviderTarget::OpenRouter,
    order: LoginProviderSurfaceOrder::new(Some(4), Some(3), Some(4), Some(3), Some(3)),
};

pub const BEDROCK_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "bedrock",
    display_name: "AWS Bedrock",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::Bedrock,
    auth_status_method: "API key / AWS credentials",
    aliases: &["aws-bedrock", "aws_bedrock"],
    menu_detail: "Bedrock API key or AWS credentials, pay-per-token",
    recommended: false,
    target: LoginProviderTarget::Bedrock,
    order: LoginProviderSurfaceOrder::new(Some(5), Some(4), None, None, Some(4)),
};

pub const AZURE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "azure",
    display_name: "Azure OpenAI",
    auth_kind: LoginProviderAuthKind::Hybrid,
    auth_state_key: LoginProviderAuthStateKey::Azure,
    auth_status_method: "Entra ID / API key",
    aliases: &["azure-openai", "azure_openai", "aoai"],
    menu_detail: "Microsoft Entra ID or Azure OpenAI API key",
    recommended: false,
    target: LoginProviderTarget::Azure,
    order: LoginProviderSurfaceOrder::new(Some(5), Some(5), None, None, Some(4)),
};

pub const OPENCODE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "opencode",
    display_name: "OpenCode Zen",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["opencode-zen", "zen"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(OPENCODE_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(5), Some(4), Some(5), Some(4), Some(4)),
};

pub const OPENCODE_GO_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "opencode-go",
    display_name: "OpenCode Go",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["opencodego"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(OPENCODE_GO_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(6), Some(5), Some(6), Some(5), Some(5)),
};

pub const ZAI_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "zai",
    display_name: "Z.AI",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["z.ai", "z-ai", "zai-coding", "zhipu"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(ZAI_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(7), Some(6), Some(7), Some(6), Some(6)),
};

pub const KIMI_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "kimi",
    display_name: "Kimi Code",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[
        "kimi-code",
        "kimi-coding",
        "kimi-coding-plan",
        "kimi-for-coding",
        "moonshot-coding",
    ],
    menu_detail: "API key, dedicated Kimi coding endpoint",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(KIMI_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(36), Some(36), Some(36), Some(36), Some(36)),
};

pub const GMICLOUD_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "gmicloud",
    display_name: "GMI Cloud",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["gmi", "gmi-cloud", "gmicloud-ai"],
    menu_detail: "API key, free tier with MiniMax-M3",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(GMICLOUD_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(6), Some(6), Some(6), Some(6), Some(6)),
};

pub const CHUTES_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "chutes",
    display_name: "Chutes",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(CHUTES_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(8), Some(7), Some(8), Some(7), Some(7)),
};

pub const ALPHAX_FREE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "alphax-free",
    display_name: "Alphax Free",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "no auth required",
    aliases: &["alphax", "free"],
    menu_detail: "Free models (no API key needed)",
    recommended: true,
    target: LoginProviderTarget::OpenAiCompatible(ALPHAX_FREE_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(0), Some(0), Some(0), Some(0), Some(0)),
};

pub const ZEROG_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "zerog",
    display_name: "ZeroG",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["0g", "0gai"],
    menu_detail: "API key, 0G AI router",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(ZEROG_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(42), Some(42), Some(42), Some(42), Some(42)),
};

pub const CEREBRAS_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "cerebras",
    display_name: "Cerebras",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["cerebrascode", "cerberascode"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(CEREBRAS_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(9), Some(8), Some(9), Some(8), Some(8)),
};

pub const ALIBABA_CODING_PLAN_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "alibaba-coding-plan",
    display_name: "Alibaba Cloud Coding Plan",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["bailian", "aliyun-bailian", "coding-plan", "alibaba-coding"],
    menu_detail: "API key, dedicated Alibaba coding endpoint",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(ALIBABA_CODING_PLAN_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(10), Some(9), Some(10), Some(9), Some(9)),
};

pub const AI302_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "302ai",
    display_name: "302.AI",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["302.ai"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(AI302_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(18), Some(18), Some(18), Some(18), Some(18)),
};

pub const BASETEN_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "baseten",
    display_name: "Baseten",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(BASETEN_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(19), Some(19), Some(19), Some(19), Some(19)),
};

pub const CORTECS_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "cortecs",
    display_name: "Cortecs",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(CORTECS_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(20), Some(20), Some(20), Some(20), Some(20)),
};

pub const TOKENHARBOR_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "tokenharbor",
    display_name: "Token Harbor",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["token-harbor", "thk"],
    menu_detail: "API key, one key for all models",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(TOKENHARBOR_PROFILE),
    // Token Harbor is a first-class recommended lane: one key unlocks every
    // hosted model, including a zero-priced tool-capable tier, so a new user
    // should reach it right after the built-in free tier and the major
    // proprietary providers instead of scrolling past ~20 niche gateways.
    // Order 2 places it at position 5 on the single-entry (non auto-import)
    // surfaces and position 6 in the CLI/TUI list, just behind Anthropic/OpenAI.
    order: LoginProviderSurfaceOrder::new(Some(2), Some(2), Some(2), Some(2), Some(2)),
};

pub const DEEPSEEK_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "deepseek",
    display_name: "DeepSeek",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(DEEPSEEK_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(21), Some(21), Some(21), Some(21), Some(21)),
};

pub const COMTEGRA_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "comtegra",
    display_name: "Comtegra GPU Cloud",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["cgc", "comtegra-gpu-cloud"],
    menu_detail: "OpenAI-compatible LLM API",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(COMTEGRA_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(22), Some(22), Some(22), Some(22), Some(22)),
};

pub const FPT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "fpt",
    display_name: "FPT AI Marketplace",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["fpt-ai", "fptcloud", "fpt-cloud"],
    menu_detail: "OpenAI-compatible FPT AI Marketplace API",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(FPT_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(23), Some(23), Some(23), Some(23), Some(23)),
};

pub const FIRMWARE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "firmware",
    display_name: "Firmware",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(FIRMWARE_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(24), Some(24), Some(24), Some(24), Some(24)),
};

pub const HUGGING_FACE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "huggingface",
    display_name: "Hugging Face",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["hugging-face", "hf"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(HUGGING_FACE_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(25), Some(25), Some(25), Some(25), Some(25)),
};

pub const MOONSHOT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "moonshotai",
    display_name: "Moonshot AI",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["moonshot"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(MOONSHOT_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(26), Some(26), Some(26), Some(26), Some(26)),
};

pub const NEBIUS_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "nebius",
    display_name: "Nebius Token Factory",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(NEBIUS_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(27), Some(27), Some(27), Some(27), Some(27)),
};

pub const SCALEWAY_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "scaleway",
    display_name: "Scaleway",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(SCALEWAY_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(28), Some(28), Some(28), Some(28), Some(28)),
};

pub const STACKIT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "stackit",
    display_name: "STACKIT",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(STACKIT_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(29), Some(29), Some(29), Some(29), Some(29)),
};

pub const GROQ_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "groq",
    display_name: "Groq",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(GROQ_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(30), Some(30), Some(30), Some(30), Some(30)),
};

pub const MISTRAL_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "mistral",
    display_name: "Mistral",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["mistralai"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(MISTRAL_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(29), Some(29), Some(29), Some(29), Some(29)),
};

pub const PERPLEXITY_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "perplexity",
    display_name: "Perplexity",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["pplx"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(PERPLEXITY_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(30), Some(30), Some(30), Some(30), Some(30)),
};

pub const TOGETHER_AI_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "togetherai",
    display_name: "Together AI",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["together", "together-ai"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(TOGETHER_AI_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(31), Some(31), Some(31), Some(31), Some(31)),
};

pub const DEEPINFRA_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "deepinfra",
    display_name: "Deep Infra",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["deep-infra"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(DEEPINFRA_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(32), Some(32), Some(32), Some(32), Some(32)),
};

pub const FIREWORKS_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "fireworks",
    display_name: "Fireworks",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["fireworks-ai", "fireworks.ai"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(FIREWORKS_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(37), Some(37), Some(37), Some(37), Some(37)),
};

pub const MINIMAX_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "minimax",
    display_name: "MiniMax",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["minimaxi", "minimax-ai"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(MINIMAX_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(38), Some(38), Some(38), Some(38), Some(38)),
};

pub const XAI_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "xai",
    display_name: "xAI",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["x.ai", "x-ai", "grok"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(XAI_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(33), Some(33), Some(33), Some(33), Some(33)),
};

pub const NVIDIA_NIM_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "nvidia-nim",
    display_name: "NVIDIA NIM",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["nvidia", "nim"],
    menu_detail: "API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(NVIDIA_NIM_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(34), Some(34), Some(34), Some(34), Some(34)),
};

pub const LMSTUDIO_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "lmstudio",
    display_name: "LM Studio",
    auth_kind: LoginProviderAuthKind::Local,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "local endpoint",
    aliases: &["lm-studio"],
    menu_detail: "local OpenAI-compatible endpoint",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(LMSTUDIO_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(34), Some(34), Some(34), Some(34), Some(34)),
};

pub const OLLAMA_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "ollama",
    display_name: "Ollama",
    auth_kind: LoginProviderAuthKind::Local,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "local endpoint",
    aliases: &[],
    menu_detail: "local OpenAI-compatible endpoint",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(OLLAMA_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(35), Some(35), Some(35), Some(35), Some(35)),
};

pub const DRAGONMETA_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "dragonmeta",
    display_name: "Dragonmeta",
    auth_kind: LoginProviderAuthKind::Local,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "local endpoint",
    aliases: &["dragon", "dragon-meta", "dmeta"],
    menu_detail: "local Alpha serve endpoint (alpha serve)",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(DRAGONMETA_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(40), Some(40), Some(40), Some(40), Some(40)),
};

pub const TOKENROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "tokenrouter",
    display_name: "TokenRouter",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["token-router", "tokenrouter-com"],
    menu_detail: "OpenAI-compatible API, free tier available",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(TOKENROUTER_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(5), Some(5), Some(5), Some(5), Some(5)),
};

pub const ORCAROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "orcarouter",
    display_name: "OrcaRouter - API",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["orca-router", "orcarouter-api"],
    menu_detail: "API key (sk-orca-...), OpenAI-compatible model gateway",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(ORCAROUTER_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(45), Some(45), Some(45), Some(45), Some(45)),
};

pub const ORCAROUTER_OAUTH_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "orcarouter-oauth",
    display_name: "OrcaRouter - Auth",
    auth_kind: LoginProviderAuthKind::OAuth,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "OAuth 2.0 + PKCE",
    aliases: &["orca-router-auth", "orcarouter-auth", "orcarouter-pkce"],
    menu_detail: "browser authorization (OAuth 2.0 + PKCE)",
    recommended: false,
    target: LoginProviderTarget::OrcaRouterOAuth,
    order: LoginProviderSurfaceOrder::new(Some(46), Some(46), Some(46), Some(46), Some(46)),
};

pub const OPENAI_COMPAT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "openai-compatible",
    display_name: "OpenAI-compatible",
    auth_kind: LoginProviderAuthKind::Hybrid,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key / local endpoint",
    aliases: &["openai_compatible", "compat", "custom"],
    menu_detail: "custom endpoint setup: base URL first, then API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(OPENAI_COMPAT_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(10), Some(9), None, None, Some(9)),
};

pub const UNOROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "unorouter",
    display_name: "UnoRouter",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["uno-router", "unorouter-api"],
    menu_detail: "API key, 200+ models including free tier",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(UNOROUTER_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(41), Some(41), Some(41), Some(41), Some(41)),
};

pub const ATRIA_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "atria",
    display_name: "Atria Dawn",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["atria-dawn", "atria-api"],
    menu_detail: "API key (atr_...), Atria-Dawn-Preview, 256K context",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(ATRIA_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(42), Some(42), Some(42), Some(42), Some(42)),
};

pub const CURSOR_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "cursor",
    display_name: "Cursor",
    auth_kind: LoginProviderAuthKind::Hybrid,
    auth_state_key: LoginProviderAuthStateKey::Cursor,
    auth_status_method: "API key / CLI",
    aliases: &[],
    menu_detail: "browser login or API key",
    recommended: false,
    target: LoginProviderTarget::Cursor,
    order: LoginProviderSurfaceOrder::new(Some(11), Some(12), None, Some(9), Some(12)),
};

pub const COPILOT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "copilot",
    display_name: "GitHub Copilot",
    auth_kind: LoginProviderAuthKind::DeviceCode,
    auth_state_key: LoginProviderAuthStateKey::Copilot,
    auth_status_method: "device code",
    aliases: &[],
    menu_detail: "GitHub device flow",
    recommended: false,
    target: LoginProviderTarget::Copilot,
    order: LoginProviderSurfaceOrder::new(Some(3), Some(10), Some(3), Some(10), Some(10)),
};

pub const GEMINI_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "gemini",
    display_name: "Google Gemini",
    auth_kind: LoginProviderAuthKind::OAuth,
    auth_state_key: LoginProviderAuthStateKey::Gemini,
    auth_status_method: "OAuth",
    aliases: &[],
    menu_detail: "Google Gemini Code Assist OAuth login",
    recommended: false,
    target: LoginProviderTarget::Gemini,
    order: LoginProviderSurfaceOrder::new(Some(13), Some(11), Some(4), Some(11), Some(13)),
};

pub const GEMINI_API_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "gemini-api",
    display_name: "Gemini API",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[
        "gemini-key",
        "gemini-apikey",
        "google-ai-studio",
        "ai-studio",
    ],
    menu_detail: "Google AI Studio Developer API key (OpenAI-compatible)",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(GEMINI_OPENAI_COMPAT_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(38), Some(38), Some(38), Some(38), Some(38)),
};

pub const ANTIGRAVITY_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "antigravity",
    display_name: "Antigravity",
    auth_kind: LoginProviderAuthKind::OAuth,
    auth_state_key: LoginProviderAuthStateKey::Antigravity,
    auth_status_method: "OAuth",
    aliases: &[],
    menu_detail: "Google Antigravity OAuth login",
    recommended: false,
    target: LoginProviderTarget::Antigravity,
    order: LoginProviderSurfaceOrder::new(Some(12), Some(12), None, Some(12), Some(12)),
};

pub const XIAOMI_MIMO_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "xiaomi-mimo",
    display_name: "Xiaomi MiMo",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["xiaomi", "mimo", "xiaomi-mimo-api"],
    menu_detail: "OpenAI-compatible Xiaomi MiMo API",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(XIAOMI_MIMO_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(37), Some(37), Some(37), Some(37), Some(37)),
};

pub const CELERIS_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "celeris",
    display_name: "Celeris",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["celeris-ai", "celeris1", "celeris-1"],
    menu_detail: "OpenAI-compatible low-latency Celeris API",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(CELERIS_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(38), Some(38), Some(38), Some(38), Some(38)),
};

pub const AGENTROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "agentrouter",
    display_name: "AgentRouter",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["agent-router", "agentrouter-org", "agentrouter-api"],
    menu_detail: "API key (sk-ar-...), GPT-5.6/Astra, GLM-5.3 via OpenAI-compatible",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(AGENTROUTER_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(39), Some(39), Some(39), Some(39), Some(39)),
};

pub const AGENTROUTER_ANTHROPIC_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "agentrouter-anthropic",
    display_name: "AgentRouter (Anthropic)",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &[
        "agentrouter-claude",
        "agentrouter-anthropic-api",
        "agent-router-anthropic",
    ],
    menu_detail: "API key (sk-ar-...), Claude Opus 5/4-8 via Anthropic API",
    recommended: false,
    target: LoginProviderTarget::AgentRouterAnthropic,
    order: LoginProviderSurfaceOrder::new(Some(40), Some(40), Some(40), Some(40), Some(40)),
};

pub const CODECRAFT_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "codecraft",
    display_name: "CodeCraft API",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["codecraft-api", "codecraft-api-key"],
    menu_detail: "API key (cc_...), 33 models via OpenAI-compatible gateway",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(CODECRAFT_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(43), Some(43), Some(43), Some(43), Some(43)),
};

pub const UNIKEY_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "unikey",
    display_name: "UniKey",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "API key",
    aliases: &["getunikey", "unikey-ai"],
    menu_detail: "API key (sk-...), OpenAI-compatible AI gateway",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(UNIKEY_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(44), Some(44), Some(44), Some(44), Some(44)),
};

pub const GOOGLE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "google",
    display_name: "Google/Gmail",
    auth_kind: LoginProviderAuthKind::OAuth,
    auth_state_key: LoginProviderAuthStateKey::Google,
    auth_status_method: "OAuth",
    aliases: &["gmail"],
    menu_detail: "read, draft, and send emails",
    recommended: false,
    target: LoginProviderTarget::Google,
    order: LoginProviderSurfaceOrder::new(Some(13), None, None, None, None),
};

pub const MUSE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "muse",
    display_name: "Muse.ai",
    auth_kind: LoginProviderAuthKind::AccountSession,
    auth_state_key: LoginProviderAuthStateKey::Muse,
    auth_status_method: "imported account session",
    aliases: &["muse-ai", "muse.ai"],
    menu_detail: "import a session for your personal agent",
    recommended: false,
    target: LoginProviderTarget::Muse,
    order: LoginProviderSurfaceOrder::new(Some(45), Some(45), Some(45), Some(45), Some(45)),
};

pub const MUSECODE_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "musecode",
    display_name: "Muse Code",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "Meta Model API key",
    aliases: &["muse-code"],
    menu_detail: "Meta Model API key (pay-as-you-go)",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(MUSECODE_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(47), Some(47), Some(47), Some(47), Some(47)),
};

pub(crate) const LOGIN_PROVIDERS: [LoginProviderDescriptor; 64] = [
    AUTO_IMPORT_LOGIN_PROVIDER,
    CLAUDE_LOGIN_PROVIDER,
    ALPHAX_FREE_LOGIN_PROVIDER,
    ANTHROPIC_API_LOGIN_PROVIDER,
    OPENAI_LOGIN_PROVIDER,
    OPENAI_API_LOGIN_PROVIDER,
    ALPHACODE_LOGIN_PROVIDER,
    OPENROUTER_LOGIN_PROVIDER,
    BEDROCK_LOGIN_PROVIDER,
    AZURE_LOGIN_PROVIDER,
    OPENCODE_LOGIN_PROVIDER,
    OPENCODE_GO_LOGIN_PROVIDER,
    ZAI_LOGIN_PROVIDER,
    KIMI_LOGIN_PROVIDER,
    GMICLOUD_LOGIN_PROVIDER,
    CHUTES_LOGIN_PROVIDER,
    ZEROG_LOGIN_PROVIDER,
    CEREBRAS_LOGIN_PROVIDER,
    ALIBABA_CODING_PLAN_LOGIN_PROVIDER,
    AI302_LOGIN_PROVIDER,
    BASETEN_LOGIN_PROVIDER,
    CORTECS_LOGIN_PROVIDER,
    TOKENHARBOR_LOGIN_PROVIDER,
    DEEPSEEK_LOGIN_PROVIDER,
    COMTEGRA_LOGIN_PROVIDER,
    FPT_LOGIN_PROVIDER,
    FIRMWARE_LOGIN_PROVIDER,
    HUGGING_FACE_LOGIN_PROVIDER,
    MOONSHOT_LOGIN_PROVIDER,
    NEBIUS_LOGIN_PROVIDER,
    SCALEWAY_LOGIN_PROVIDER,
    STACKIT_LOGIN_PROVIDER,
    GROQ_LOGIN_PROVIDER,
    MISTRAL_LOGIN_PROVIDER,
    PERPLEXITY_LOGIN_PROVIDER,
    TOGETHER_AI_LOGIN_PROVIDER,
    DEEPINFRA_LOGIN_PROVIDER,
    FIREWORKS_LOGIN_PROVIDER,
    MINIMAX_LOGIN_PROVIDER,
    XAI_LOGIN_PROVIDER,
    NVIDIA_NIM_LOGIN_PROVIDER,
    XIAOMI_MIMO_LOGIN_PROVIDER,
    CELERIS_LOGIN_PROVIDER,
    AGENTROUTER_LOGIN_PROVIDER,
    AGENTROUTER_ANTHROPIC_LOGIN_PROVIDER,
    UNOROUTER_LOGIN_PROVIDER,
    ATRIA_LOGIN_PROVIDER,
    CODECRAFT_LOGIN_PROVIDER,
    UNIKEY_LOGIN_PROVIDER,
    LMSTUDIO_LOGIN_PROVIDER,
    OLLAMA_LOGIN_PROVIDER,
    DRAGONMETA_LOGIN_PROVIDER,
    TOKENROUTER_LOGIN_PROVIDER,
    ORCAROUTER_LOGIN_PROVIDER,
    ORCAROUTER_OAUTH_LOGIN_PROVIDER,
    OPENAI_COMPAT_LOGIN_PROVIDER,
    CURSOR_LOGIN_PROVIDER,
    COPILOT_LOGIN_PROVIDER,
    GEMINI_LOGIN_PROVIDER,
    GEMINI_API_LOGIN_PROVIDER,
    ANTIGRAVITY_LOGIN_PROVIDER,
    GOOGLE_LOGIN_PROVIDER,
    MUSE_LOGIN_PROVIDER,
    MUSECODE_LOGIN_PROVIDER,
];
