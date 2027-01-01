//! Login catalog.
use super::*;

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

pub const ALPHACLOUD_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "alphacloud",
    display_name: "AlphaCloud",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "no auth required",
    // Preserve the former provider id as a compatibility alias. `free` keeps
    // the short form working; `graph` remains a legacy reveal token.
    aliases: &["free", "graph"],
    menu_detail: "automatic model selection",
    // AlphaCloud is the shipped default and requires no user credentials.
    recommended: true,
    target: LoginProviderTarget::OpenAiCompatible(ALPHACLOUD_PROFILE),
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

pub const UNCENSORED_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "uncensored",
    display_name: "Uncensored",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "Uncensored API key",
    aliases: &["uncensored.com"],
    menu_detail: "Uncensored image generation API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(UNCENSORED_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(48), Some(48), Some(48), Some(48), Some(48)),
};

pub const SCROKROAD_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "scrokroad",
    display_name: "Scrokroad",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "Scrokroad API key",
    aliases: &["scrokroad.com"],
    menu_detail: "API key, prepaid open and uncensored models",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(SCROKROAD_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(49), Some(49), Some(49), Some(49), Some(49)),
};

/// API-key login for the MartLLM OpenAI-compatible profile.
pub const MARTLLM_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "martllm",
    display_name: "MartLLM",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "MartLLM API key",
    aliases: &["martllm.com", "mart-llm"],
    menu_detail: "MartLLM API key (prepaid balance)",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(MARTLLM_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(50), Some(50), Some(50), Some(50), Some(50)),
};

/// API-key login for the TrustedRouter OpenAI-compatible profile.
pub const TRUSTEDROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "trustedrouter",
    display_name: "TrustedRouter",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "TrustedRouter API key",
    aliases: &["trustedrouter.com", "trusted-router"],
    menu_detail: "TrustedRouter API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(TRUSTEDROUTER_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(51), Some(51), Some(51), Some(51), Some(51)),
};

/// API-key login for the Anubis Router OpenAI-compatible profile.
pub const ANUBISROUTER_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "anubisrouter",
    display_name: "Anubis Router",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "Anubis Router API key",
    aliases: &["anubis-router", "anubisrouter.com"],
    menu_detail: "API key, prepaid models from many labs and uncensored ones",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(ANUBISROUTER_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(53), Some(53), Some(53), Some(53), Some(53)),
};

/// API-key login for the AI API (aiapi.network) OpenAI-compatible profile.
pub const AIAPI_NETWORK_LOGIN_PROVIDER: LoginProviderDescriptor = LoginProviderDescriptor {
    id: "aiapi-network",
    display_name: "AI API (aiapi.network)",
    auth_kind: LoginProviderAuthKind::ApiKey,
    auth_state_key: LoginProviderAuthStateKey::OpenRouterLike,
    auth_status_method: "AI API (aiapi.network) API key",
    aliases: &["aiapi.network"],
    menu_detail: "AI API (aiapi.network) API key",
    recommended: false,
    target: LoginProviderTarget::OpenAiCompatible(AIAPI_NETWORK_PROFILE),
    order: LoginProviderSurfaceOrder::new(Some(52), Some(52), Some(52), Some(52), Some(52)),
};

pub(crate) const LOGIN_PROVIDERS: [LoginProviderDescriptor; 70] = [
    AUTO_IMPORT_LOGIN_PROVIDER,
    CLAUDE_LOGIN_PROVIDER,
    ALPHACLOUD_LOGIN_PROVIDER,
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
    UNCENSORED_LOGIN_PROVIDER,
    SCROKROAD_LOGIN_PROVIDER,
    MARTLLM_LOGIN_PROVIDER,
    TRUSTEDROUTER_LOGIN_PROVIDER,
    ANUBISROUTER_LOGIN_PROVIDER,
    AIAPI_NETWORK_LOGIN_PROVIDER,
];
