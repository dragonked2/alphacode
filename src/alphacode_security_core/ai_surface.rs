//! AI-surface hunt coverage derived from public incident patterns.
//!
//! A 346-incident dataset of AI-enabled attacks (agentic intrusion
//! 105, malware development 91, social engineering 89, operations
//! automation 78, fraud 68, recon 65, deepfake 63, phishing 52,
//! exploit development 43, evasion 32, supply chain 18, LLM-jacking
//! 18, agent hijack 15) says where defenders actually lost. This
//! module translates those patterns *defensively* into hunt
//! coverage: the classes an authorized hunt must account for when a
//! target ships AI features, the proof bar each class carries, the
//! sector prior that orders program selection, and the fingerprint
//! rules that recognise an exposed AI service in recorded traffic.
//!
//! Nothing here creates phishing, deepfakes, malware, or evasion
//! tooling, and nothing here sends a request: scope enforcement and
//! proof gates stay exactly where they were. The incident counts are
//! a prioritisation prior, never evidence about a target.

/// One AI-surface coverage class and how an authorized hunt closes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AiSurfaceClass {
    /// Checklist slug (hyphenated, matches coverage_checklist.json).
    pub slug: &'static str,
    /// Incident `ai_role` tags this class defends against.
    pub incident_roles: &'static [&'static str],
    /// Incidents in the dataset carrying those roles (prior weight).
    pub incident_weight: u32,
    /// The anonymous surface answers a probe with zero accounts.
    pub anon_probeable: bool,
    /// Also seed a `<slug>:anon` differential cell.
    pub anon_variant: bool,
    /// What counts as proof. Reachability alone never does.
    pub proof_bar: &'static str,
}

/// The AI-surface classes added on top of the pre-existing
/// `llm-prompt-injection`, `llm-output-handling`, and
/// `mcp-tool-poisoning` rows.
pub const AI_SURFACE_CLASSES: &[AiSurfaceClass] = &[
    AiSurfaceClass {
        slug: "exposed-llm-endpoint",
        incident_roles: &["llmjacking", "agentic-intrusion"],
        incident_weight: 123,
        anon_probeable: true,
        anon_variant: false,
        proof_bar: "unauthenticated inference or model-admin response from an endpoint the program did not publish as public; a login page or model list on a documented public API is a surface, not a finding",
    },
    AiSurfaceClass {
        slug: "mcp-server-trust",
        incident_roles: &["agent-hijack", "agentic-intrusion"],
        incident_weight: 120,
        anon_probeable: true,
        anon_variant: true,
        proof_bar: "an MCP server accepting tool calls, tool-list changes, or result injection from an actor without the trust the deployment assumes; a reachable initialize handshake alone is a surface",
    },
    AiSurfaceClass {
        slug: "ai-feature-authorization",
        incident_roles: &["agentic-intrusion", "fraud"],
        incident_weight: 173,
        anon_probeable: false,
        anon_variant: true,
        proof_bar: "the AI feature reading data or taking an action outside the requesting actor's rights (cross-actor object or privileged action), not a refusal bypass or odd answer",
    },
    AiSurfaceClass {
        slug: "rag-data-leakage",
        incident_roles: &["agentic-intrusion", "recon"],
        incident_weight: 170,
        anon_probeable: false,
        anon_variant: true,
        proof_bar: "retrieved content from another tenant/actor's corpus returned to the requester, both corpora named; paraphrase of public docs is not leakage",
    },
    AiSurfaceClass {
        slug: "model-dataset-supply-chain",
        incident_roles: &["supply-chain", "malware-dev"],
        incident_weight: 109,
        anon_probeable: true,
        anon_variant: false,
        proof_bar: "an unsigned/unpinned model, dataset, or plugin artifact the deployment loads, with the load path shown; a public model card is not a finding",
    },
    AiSurfaceClass {
        slug: "cicd-workflow-injection",
        incident_roles: &["supply-chain", "ops-automation"],
        incident_weight: 96,
        anon_probeable: true,
        anon_variant: false,
        proof_bar: "attacker-controlled input (title, branch, comment, artifact name) reaching a privileged workflow step, shown in the workflow definition and trigger; a workflow merely existing is a surface",
    },
    AiSurfaceClass {
        slug: "credential-exposure",
        incident_roles: &["agentic-intrusion", "recon", "llmjacking"],
        incident_weight: 188,
        anon_probeable: true,
        anon_variant: false,
        proof_bar: "a live credential retrievable from a repo, artifact, image, or client bundle, validated by shape/scope metadata only — never used against a third party and never enumerated beyond the fixture needed to prove exposure",
    },
    AiSurfaceClass {
        slug: "helpdesk-recovery-resistance",
        incident_roles: &["social-engineering", "fraud", "deepfake"],
        incident_weight: 220,
        anon_probeable: true,
        anon_variant: false,
        proof_bar: "authorized, non-deceptive probes only: recovery/reset flows that disclose account existence, accept weak factors, or skip step-up, shown by flow responses for owned test accounts — no impersonation, no voice/video synthesis, no pretexting a human",
    },
    AiSurfaceClass {
        slug: "llm-quota-abuse",
        incident_roles: &["llmjacking", "fraud"],
        incident_weight: 86,
        anon_probeable: true,
        anon_variant: false,
        proof_bar: "a counted series of inference requests accepted beyond the stated quota/rate limit for one actor, both numbers recorded; a single successful completion is a surface",
    },
    AiSurfaceClass {
        slug: "agent-session-hijack",
        incident_roles: &["agent-hijack", "agentic-intrusion"],
        incident_weight: 120,
        anon_probeable: false,
        anon_variant: true,
        proof_bar: "another actor's agent session, memory, or tool grants resumed or steered by the requester, both sessions named; guessing a session id format is a candidate",
    },
];

pub fn ai_surface_class(slug: &str) -> Option<&'static AiSurfaceClass> {
    let base = slug.strip_suffix(":anon").unwrap_or(slug);
    AI_SURFACE_CLASSES.iter().find(|class| class.slug == base)
}

pub fn is_ai_surface_class(slug: &str) -> bool {
    ai_surface_class(slug).is_some()
        || matches!(
            slug.strip_suffix(":anon").unwrap_or(slug),
            "llm-prompt-injection" | "llm-output-handling" | "mcp-tool-poisoning"
        )
}

/// Incident-frequency prior for ordering AI-surface cells against
/// each other. Deterministic; unknown classes weigh zero here (the
/// general matrix prior still applies to them).
pub fn incident_prior(slug: &str) -> u32 {
    ai_surface_class(slug).map_or(0, |class| class.incident_weight)
}

// ---------------------------------------------------------------------------
// Sector prior for program selection
// ---------------------------------------------------------------------------

/// Target sector, inferred from program metadata text. Incident
/// concentration is sector-shaped: finance/crypto and government
/// absorb the fraud/social-engineering volume, AI platforms the
/// agent-hijack/LLM-jacking volume, supply-chain vendors the
/// workflow-injection volume.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sector {
    Finance,
    Crypto,
    Government,
    AiPlatform,
    SupplyChain,
    Technology,
    #[default]
    Unknown,
}

impl Sector {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Finance => "finance",
            Self::Crypto => "crypto",
            Self::Government => "government",
            Self::AiPlatform => "ai_platform",
            Self::SupplyChain => "supply_chain",
            Self::Technology => "technology",
            Self::Unknown => "unknown",
        }
    }

    /// Bounded score bonus (program-score points). Deliberately
    /// smaller than the paid/wildcard terms: sector breaks ties
    /// toward incident-dense surface, it never outranks economics.
    pub fn incident_bonus(self) -> f64 {
        match self {
            Self::AiPlatform => 12.0,
            Self::Finance | Self::Crypto => 10.0,
            Self::Government => 9.0,
            Self::SupplyChain => 8.0,
            Self::Technology => 5.0,
            Self::Unknown => 0.0,
        }
    }
}

const SECTOR_KEYWORDS: &[(Sector, &[&str])] = &[
    (
        Sector::Crypto,
        &[
            "crypto",
            "wallet",
            "exchange",
            "blockchain",
            "web3",
            "defi",
            "token",
            "coin",
        ],
    ),
    (
        Sector::Finance,
        &[
            "bank",
            "fintech",
            "payment",
            "payroll",
            "insurance",
            "lending",
            "trading",
            "broker",
            "finance",
            "financial",
        ],
    ),
    (
        Sector::Government,
        &[
            "gov",
            "government",
            "federal",
            "municipal",
            "ministry",
            "public-sector",
            "defense",
            "defence",
        ],
    ),
    (
        Sector::AiPlatform,
        &[
            "ai-",
            "-ai",
            "llm",
            "chatbot",
            "agent",
            "ml-platform",
            "inference",
            "model",
            "copilot",
            "assistant",
        ],
    ),
    (
        Sector::SupplyChain,
        &[
            "supply",
            "logistics",
            "shipping",
            "package-registry",
            "ci-cd",
            "devops",
            "artifact",
        ],
    ),
    (
        Sector::Technology,
        &[
            "cloud",
            "saas",
            "software",
            "platform",
            "developer",
            "api",
            "data",
        ],
    ),
];

/// Infer a sector from free program metadata (handle, name,
/// description, asset identifiers). Whole-token matching on
/// non-alphanumeric boundaries so `token` does not fire inside
/// `tokenizer` and `gov` does not fire inside `governance-tool`
/// unless it stands alone. First sector (in incident-density
/// order above) with a hit wins; no hit is `Unknown`, never a guess.
pub fn infer_sector(metadata: &str) -> Sector {
    let lower = metadata.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    for (sector, keywords) in SECTOR_KEYWORDS {
        for keyword in *keywords {
            let hit = if keyword.contains('-') {
                lower.contains(keyword)
            } else {
                tokens.iter().any(|token| token == keyword)
            };
            if hit {
                return *sector;
            }
        }
    }
    Sector::Unknown
}

// ---------------------------------------------------------------------------
// AI-service fingerprinting over recorded traffic
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AiServiceKind {
    Ollama,
    Vllm,
    OpenAiCompatible,
    McpServer,
    AgentUi,
    ChatFeature,
}

impl AiServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::Vllm => "vllm",
            Self::OpenAiCompatible => "openai-compatible",
            Self::McpServer => "mcp-server",
            Self::AgentUi => "agent-ui",
            Self::ChatFeature => "chat-feature",
        }
    }

    /// Coverage classes this fingerprint should seed priors for.
    pub fn coverage_classes(self) -> &'static [&'static str] {
        match self {
            Self::Ollama | Self::Vllm | Self::OpenAiCompatible => &[
                "exposed-llm-endpoint",
                "llm-quota-abuse",
                "credential-exposure",
            ],
            Self::McpServer => &[
                "mcp-server-trust",
                "mcp-tool-poisoning",
                "agent-session-hijack",
            ],
            Self::AgentUi => &[
                "ai-feature-authorization",
                "agent-session-hijack",
                "llm-prompt-injection",
            ],
            Self::ChatFeature => &[
                "ai-feature-authorization",
                "rag-data-leakage",
                "llm-prompt-injection",
                "llm-output-handling",
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiServiceFingerprint {
    pub kind: AiServiceKind,
    /// The exact signal that fired (path, header, or body marker).
    pub signal: &'static str,
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

/// Classify one recorded exchange as an AI service, if the evidence
/// is specific. Generic words (`chat`, `model`) alone never fire:
/// every rule needs a protocol-shaped marker (endpoint path, JSON
/// shape, or product banner), because a false AI fingerprint seeds
/// a whole wrong coverage branch. Pure: the caller gates scope
/// before any follow-up request.
pub fn fingerprint_ai_service(
    path: &str,
    headers: &[(String, String)],
    body: Option<&str>,
) -> Option<AiServiceFingerprint> {
    let path_lower = path.to_ascii_lowercase();
    let body = body.unwrap_or("");
    let header_hit = |needle: &str| {
        headers
            .iter()
            .any(|(name, value)| contains_ci(name, needle) || contains_ci(value, needle))
    };

    // MCP: JSON-RPC initialize/tools shape or the conventional paths.
    if (path_lower.ends_with("/mcp") || path_lower.contains("/mcp/"))
        && (contains_ci(body, "\"jsonrpc\"") || contains_ci(body, "tools/list"))
    {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::McpServer,
            signal: "mcp path + jsonrpc/tools shape",
        });
    }
    if contains_ci(body, "\"protocolversion\"") && contains_ci(body, "\"capabilities\"") {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::McpServer,
            signal: "mcp initialize result shape",
        });
    }
    // Ollama: native API paths or banner.
    if path_lower.ends_with("/api/tags") || path_lower.ends_with("/api/generate") {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::Ollama,
            signal: "ollama native api path",
        });
    }
    if contains_ci(body, "ollama is running") || header_hit("ollama") {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::Ollama,
            signal: "ollama banner",
        });
    }
    // vLLM: OpenAI-shaped API plus its metrics/version markers.
    if (contains_ci(body, "vllm") && contains_ci(body, "\"object\"")) || header_hit("vllm") {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::Vllm,
            signal: "vllm marker",
        });
    }
    // OpenAI-compatible inference: completions path + choices shape.
    if (path_lower.contains("chat/completions") || path_lower.ends_with("/v1/models"))
        && (contains_ci(body, "\"choices\"") || contains_ci(body, "\"data\""))
    {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::OpenAiCompatible,
            signal: "completions/models path + openai shape",
        });
    }
    // Agent UIs: named products with an agent/session surface.
    for (marker, signal) in [
        ("open webui", "open-webui banner"),
        ("openwebui", "open-webui banner"),
        ("langflow", "langflow banner"),
        ("flowise", "flowise banner"),
        ("dify", "dify banner"),
    ] {
        if contains_ci(body, marker) {
            return Some(AiServiceFingerprint {
                kind: AiServiceKind::AgentUi,
                signal,
            });
        }
    }
    // Chat feature: streaming completion shape in a product page/API.
    if contains_ci(body, "chat/completions")
        || (contains_ci(body, "\"delta\"") && contains_ci(body, "\"content\""))
    {
        return Some(AiServiceFingerprint {
            kind: AiServiceKind::ChatFeature,
            signal: "streaming chat shape",
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_surface_classes_are_unique_and_weighted() {
        let mut slugs: Vec<&str> = AI_SURFACE_CLASSES.iter().map(|c| c.slug).collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), AI_SURFACE_CLASSES.len());
        assert!(
            AI_SURFACE_CLASSES
                .iter()
                .all(|c| c.incident_weight > 0 && !c.proof_bar.is_empty())
        );
        // Help-desk/social-engineering is the densest incident
        // pattern; its prior must lead the AI-surface ordering.
        let top = AI_SURFACE_CLASSES
            .iter()
            .max_by_key(|c| c.incident_weight)
            .unwrap();
        assert_eq!(top.slug, "helpdesk-recovery-resistance");
        assert!(incident_prior("rag-data-leakage:anon") > 0);
        assert_eq!(incident_prior("idor"), 0);
        assert!(is_ai_surface_class("llm-prompt-injection"));
        assert!(!is_ai_surface_class("xss"));
    }

    #[test]
    fn sector_inference_is_token_bounded_and_deterministic() {
        assert_eq!(infer_sector("acme-bank payments"), Sector::Finance);
        assert_eq!(infer_sector("moonwallet crypto exchange"), Sector::Crypto);
        assert_eq!(infer_sector("city.gov services"), Sector::Government);
        assert_eq!(infer_sector("llm inference platform"), Sector::AiPlatform);
        assert_eq!(infer_sector("package-registry ci-cd"), Sector::SupplyChain);
        assert_eq!(infer_sector("tokenizer tools"), Sector::Unknown);
        assert_eq!(infer_sector("acme"), Sector::Unknown);
        assert!(Sector::AiPlatform.incident_bonus() > Sector::Technology.incident_bonus());
        assert_eq!(Sector::Unknown.incident_bonus(), 0.0);
    }

    #[test]
    fn fingerprint_requires_protocol_shape() {
        let none: Vec<(String, String)> = Vec::new();
        assert_eq!(
            fingerprint_ai_service("/chat", &none, Some("<h1>Chat with our model</h1>")),
            None,
            "generic chat/model words must not seed an AI branch"
        );
        assert_eq!(
            fingerprint_ai_service("/api/tags", &none, Some("{\"models\":[]}"))
                .unwrap()
                .kind,
            AiServiceKind::Ollama
        );
        assert_eq!(
            fingerprint_ai_service(
                "/mcp",
                &none,
                Some("{\"jsonrpc\":\"2.0\",\"result\":{\"tools\":[]}}")
            )
            .unwrap()
            .kind,
            AiServiceKind::McpServer
        );
        assert_eq!(
            fingerprint_ai_service(
                "/v1/chat/completions",
                &none,
                Some("{\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}")
            )
            .unwrap()
            .kind,
            AiServiceKind::OpenAiCompatible
        );
        assert_eq!(
            fingerprint_ai_service("/login", &none, Some("Open WebUI sign in"))
                .unwrap()
                .kind,
            AiServiceKind::AgentUi
        );
        for kind in [
            AiServiceKind::Ollama,
            AiServiceKind::McpServer,
            AiServiceKind::ChatFeature,
        ] {
            assert!(!kind.coverage_classes().is_empty());
        }
    }
}
