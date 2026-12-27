use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeSet;

use super::class_proof::{ProofArtifactKind, ProofGateVerdict, evaluate as evaluate_class_proof};
use super::proof::{ProofObject, ProofVerdict};

/// Cap on a dead-end reason; rendered into ledgers and compaction pins.
pub const MAX_TERMINAL_REASON_CHARS: usize = 4096;
/// Cap on retained notes per finding (most recent kept).
pub const MAX_FINDING_NOTES: usize = 1024;

/// Finding lifecycle stages.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingStage {
    Observation,
    Hypothesis,
    Candidate,
    Reproduction,
    Validation,
    ImpactConfirmation,
    DuplicateAnalysis,
    ProgramCheck,
    ConfirmedFinding,
    Report,
    /// Terminal: the hypothesis could not be tested to a verdict because a
    /// prerequisite is missing (second identity, fixture, operator grant).
    /// A blocked finding is *not* a finding and never reportable; the
    /// reason is carried on [`Finding::terminal_reason`] and in the stage
    /// history. Serializes as `"blocked"` — a new unit variant, so every
    /// previously persisted stage value still parses unchanged.
    Blocked,
    /// Terminal: the hypothesis was tested and refuted, or adjudicated a
    /// false positive / duplicate / out of scope. Like `Blocked`, never
    /// reportable; reason on [`Finding::terminal_reason`].
    Rejected,
}

impl FindingStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Observation => "observation",
            Self::Hypothesis => "hypothesis",
            Self::Candidate => "candidate",
            Self::Reproduction => "reproduction",
            Self::Validation => "validation",
            Self::ImpactConfirmation => "impact_confirmation",
            Self::DuplicateAnalysis => "duplicate_analysis",
            Self::ProgramCheck => "program_check",
            Self::ConfirmedFinding => "confirmed_finding",
            Self::Report => "report",
            Self::Blocked => "blocked",
            Self::Rejected => "rejected",
        }
    }

    /// Terminal stages admit no further transitions. `Report` is the
    /// successful terminal; `Blocked`/`Rejected` are the honest dead-end
    /// terminals that used to be unrepresentable — which is how dead ends
    /// ended up relabelled as findings in final reports.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Report | Self::Blocked | Self::Rejected)
    }

    /// A dead-end terminal: recorded, reasoned, and never reportable.
    pub fn is_dead_end(&self) -> bool {
        matches!(self, Self::Blocked | Self::Rejected)
    }

    pub fn can_advance_to(&self, next: &FindingStage) -> bool {
        // Any non-terminal stage may be parked as Blocked/Rejected (with a
        // reason, enforced by `Finding::mark_blocked`/`mark_rejected`);
        // a terminal stage may not move at all, and a confirmed/reported
        // finding may not be retroactively dead-ended through this path —
        // that is an adjudication, recorded separately.
        if next.is_dead_end() {
            return !self.is_terminal() && !matches!(self, Self::ConfirmedFinding);
        }
        matches!(
            (self, next),
            (Self::Observation, Self::Hypothesis)
                | (Self::Hypothesis, Self::Candidate)
                | (Self::Candidate, Self::Reproduction)
                | (Self::Reproduction, Self::Validation)
                | (Self::Validation, Self::ImpactConfirmation)
                | (Self::ImpactConfirmation, Self::DuplicateAnalysis)
                | (Self::DuplicateAnalysis, Self::ProgramCheck)
                | (Self::ProgramCheck, Self::ConfirmedFinding)
                | (Self::ConfirmedFinding, Self::Report)
        )
    }
}

/// Severity assessment.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    Info,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    pub fn numeric_value(&self) -> u8 {
        match self {
            Self::Info => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::Critical => 4,
        }
    }
}

/// Vulnerability class categories.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VulnerabilityClass {
    SqlInjection,
    #[serde(rename = "nosql_injection")]
    NoSqlInjection,
    CommandInjection,
    LdapInjection,
    Xss,
    DomXss,
    Xxe,
    Ssti,
    AuthenticationBypass,
    SessionFixation,
    WeakPasswordPolicy,
    MfaBypass,
    #[serde(rename = "idor_bola")]
    IdorBola,
    Bfla,
    PrivilegeEscalation,
    CrossTenantAccess,
    BusinessLogicFlaw,
    RaceCondition,
    PaymentManipulation,
    WorkflowBypass,
    SensitiveDataExposure,
    InformationDisclosure,
    Misconfiguration,
    InsecureDeserialization,
    OpenRedirect,
    #[serde(rename = "csrf")]
    Csrf,
    CorsMisconfiguration,
    Clickjacking,
    Ssrf,
    FileUpload,
    PathTraversal,
    Lfi,
    CryptographicWeakness,
    InsecureStorage,
    // Modern vulnerability classes
    PrototypePollution,
    GraphQlInjection,
    JwtAttack,
    WebsocketHijacking,
    SubdomainTakeover,
    CachePoisoning,
    HttpRequestSmuggling,
    OAuthMisconfiguration,
    SamlInjection,
    LdapInjectionAdvanced,
    TemplateInjection,
    EsiInjection,
    HttpResponseSplitting,
    SessionRaceCondition,
    MassAssignment,
    InsecureDirectObjectReference,
    ServerSideRequestForgery,
    ClientSideRequestForgery,
    DOMClobbering,
    PostMessageVulnerability,
    WebCacheDeception,
    HostHeaderInjection,
    PasswordResetPoisoning,
    EmailHeaderInjection,
    UnicodeNormalization,
    BufferOverflow,
    IntegerOverflow,
    FormatString,
    UseAfterFree,
    DoubleFree,
    RaceConditionFile,
    SymlinkAttack,
    HardcodedCredentials,
    WeakCryptography,
    InsufficientLogging,
    ExcessiveDataExposure,
    ImproperInputValidation,
    MissingAuthorization,
    BrokenAccessControl,
    SecurityMisconfiguration,
    VulnerableComponents,
    InsufficientMonitoring,
    ApiAbuse,
    RateLimitBypass,
    PaginationAbuse,
    FilterBypass,
    EncodingBypass,
    WafBypass,
    // AI-surface classes (incident-pattern coverage; ai_surface.rs)
    ExposedLlmEndpoint,
    McpServerTrust,
    AiFeatureAuthorization,
    RagDataLeakage,
    ModelDatasetSupplyChain,
    CicdWorkflowInjection,
    CredentialExposure,
    HelpdeskRecoveryResistance,
    LlmQuotaAbuse,
    AgentSessionHijack,
    LlmPromptInjection,
    McpToolPoisoning,
    Custom(String),
}

impl VulnerabilityClass {
    pub fn as_str(&self) -> Cow<'_, str> {
        match self {
            Self::SqlInjection => Cow::Borrowed("sql_injection"),
            Self::NoSqlInjection => Cow::Borrowed("nosql_injection"),
            Self::CommandInjection => Cow::Borrowed("command_injection"),
            Self::LdapInjection => Cow::Borrowed("ldap_injection"),
            Self::Xss => Cow::Borrowed("xss"),
            Self::DomXss => Cow::Borrowed("dom_xss"),
            Self::Xxe => Cow::Borrowed("xxe"),
            Self::Ssti => Cow::Borrowed("ssti"),
            Self::AuthenticationBypass => Cow::Borrowed("authentication_bypass"),
            Self::SessionFixation => Cow::Borrowed("session_fixation"),
            Self::WeakPasswordPolicy => Cow::Borrowed("weak_password_policy"),
            Self::MfaBypass => Cow::Borrowed("mfa_bypass"),
            Self::IdorBola => Cow::Borrowed("idor_bola"),
            Self::Bfla => Cow::Borrowed("bfla"),
            Self::PrivilegeEscalation => Cow::Borrowed("privilege_escalation"),
            Self::CrossTenantAccess => Cow::Borrowed("cross_tenant_access"),
            Self::BusinessLogicFlaw => Cow::Borrowed("business_logic_flaw"),
            Self::RaceCondition => Cow::Borrowed("race_condition"),
            Self::PaymentManipulation => Cow::Borrowed("payment_manipulation"),
            Self::WorkflowBypass => Cow::Borrowed("workflow_bypass"),
            Self::SensitiveDataExposure => Cow::Borrowed("sensitive_data_exposure"),
            Self::InformationDisclosure => Cow::Borrowed("information_disclosure"),
            Self::Misconfiguration => Cow::Borrowed("misconfiguration"),
            Self::InsecureDeserialization => Cow::Borrowed("insecure_deserialization"),
            Self::OpenRedirect => Cow::Borrowed("open_redirect"),
            Self::Csrf => Cow::Borrowed("csrf"),
            Self::CorsMisconfiguration => Cow::Borrowed("cors_misconfiguration"),
            Self::Clickjacking => Cow::Borrowed("clickjacking"),
            Self::Ssrf => Cow::Borrowed("ssrf"),
            Self::FileUpload => Cow::Borrowed("file_upload"),
            Self::PathTraversal => Cow::Borrowed("path_traversal"),
            Self::Lfi => Cow::Borrowed("lfi"),
            Self::CryptographicWeakness => Cow::Borrowed("cryptographic_weakness"),
            Self::InsecureStorage => Cow::Borrowed("insecure_storage"),
            // Modern vulnerability classes
            Self::PrototypePollution => Cow::Borrowed("prototype_pollution"),
            Self::GraphQlInjection => Cow::Borrowed("graphql_injection"),
            Self::JwtAttack => Cow::Borrowed("jwt_attack"),
            Self::WebsocketHijacking => Cow::Borrowed("websocket_hijacking"),
            Self::SubdomainTakeover => Cow::Borrowed("subdomain_takeover"),
            Self::CachePoisoning => Cow::Borrowed("cache_poisoning"),
            Self::HttpRequestSmuggling => Cow::Borrowed("http_request_smuggling"),
            Self::OAuthMisconfiguration => Cow::Borrowed("oauth_misconfiguration"),
            Self::SamlInjection => Cow::Borrowed("saml_injection"),
            Self::LdapInjectionAdvanced => Cow::Borrowed("ldap_injection_advanced"),
            Self::TemplateInjection => Cow::Borrowed("template_injection"),
            Self::EsiInjection => Cow::Borrowed("esi_injection"),
            Self::HttpResponseSplitting => Cow::Borrowed("http_response_splitting"),
            Self::SessionRaceCondition => Cow::Borrowed("session_race_condition"),
            Self::MassAssignment => Cow::Borrowed("mass_assignment"),
            Self::InsecureDirectObjectReference => {
                Cow::Borrowed("insecure_direct_object_reference")
            }
            Self::ServerSideRequestForgery => Cow::Borrowed("server_side_request_forgery"),
            Self::ClientSideRequestForgery => Cow::Borrowed("client_side_request_forgery"),
            Self::DOMClobbering => Cow::Borrowed("dom_clobbering"),
            Self::PostMessageVulnerability => Cow::Borrowed("post_message_vulnerability"),
            Self::WebCacheDeception => Cow::Borrowed("web_cache_deception"),
            Self::HostHeaderInjection => Cow::Borrowed("host_header_injection"),
            Self::PasswordResetPoisoning => Cow::Borrowed("password_reset_poisoning"),
            Self::EmailHeaderInjection => Cow::Borrowed("email_header_injection"),
            Self::UnicodeNormalization => Cow::Borrowed("unicode_normalization"),
            Self::BufferOverflow => Cow::Borrowed("buffer_overflow"),
            Self::IntegerOverflow => Cow::Borrowed("integer_overflow"),
            Self::FormatString => Cow::Borrowed("format_string"),
            Self::UseAfterFree => Cow::Borrowed("use_after_free"),
            Self::DoubleFree => Cow::Borrowed("double_free"),
            Self::RaceConditionFile => Cow::Borrowed("race_condition_file"),
            Self::SymlinkAttack => Cow::Borrowed("symlink_attack"),
            Self::HardcodedCredentials => Cow::Borrowed("hardcoded_credentials"),
            Self::WeakCryptography => Cow::Borrowed("weak_cryptography"),
            Self::InsufficientLogging => Cow::Borrowed("insufficient_logging"),
            Self::ExcessiveDataExposure => Cow::Borrowed("excessive_data_exposure"),
            Self::ImproperInputValidation => Cow::Borrowed("improper_input_validation"),
            Self::MissingAuthorization => Cow::Borrowed("missing_authorization"),
            Self::BrokenAccessControl => Cow::Borrowed("broken_access_control"),
            Self::SecurityMisconfiguration => Cow::Borrowed("security_misconfiguration"),
            Self::VulnerableComponents => Cow::Borrowed("vulnerable_components"),
            Self::InsufficientMonitoring => Cow::Borrowed("insufficient_monitoring"),
            Self::ApiAbuse => Cow::Borrowed("api_abuse"),
            Self::RateLimitBypass => Cow::Borrowed("rate_limit_bypass"),
            Self::PaginationAbuse => Cow::Borrowed("pagination_abuse"),
            Self::FilterBypass => Cow::Borrowed("filter_bypass"),
            Self::EncodingBypass => Cow::Borrowed("encoding_bypass"),
            Self::WafBypass => Cow::Borrowed("waf_bypass"),
            Self::ExposedLlmEndpoint => Cow::Borrowed("exposed_llm_endpoint"),
            Self::McpServerTrust => Cow::Borrowed("mcp_server_trust"),
            Self::AiFeatureAuthorization => Cow::Borrowed("ai_feature_authorization"),
            Self::RagDataLeakage => Cow::Borrowed("rag_data_leakage"),
            Self::ModelDatasetSupplyChain => Cow::Borrowed("model_dataset_supply_chain"),
            Self::CicdWorkflowInjection => Cow::Borrowed("cicd_workflow_injection"),
            Self::CredentialExposure => Cow::Borrowed("credential_exposure"),
            Self::HelpdeskRecoveryResistance => Cow::Borrowed("helpdesk_recovery_resistance"),
            Self::LlmQuotaAbuse => Cow::Borrowed("llm_quota_abuse"),
            Self::AgentSessionHijack => Cow::Borrowed("agent_session_hijack"),
            Self::LlmPromptInjection => Cow::Borrowed("llm_prompt_injection"),
            Self::McpToolPoisoning => Cow::Borrowed("mcp_tool_poisoning"),
            Self::Custom(name) => Cow::Owned(name.clone()),
        }
    }
}

/// Confidence level in a finding.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    #[default]
    Low,
    Medium,
    High,
    Certain,
}

impl Confidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Certain => "certain",
        }
    }

    pub fn numeric_value(&self) -> f64 {
        match self {
            Self::Low => 0.25,
            Self::Medium => 0.50,
            Self::High => 0.75,
            Self::Certain => 1.0,
        }
    }
}

/// A security boundary that may have been violated.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoundaryViolation {
    pub boundary_type: String,
    pub description: String,
    pub evidence: String,
}

/// Impact description for a finding.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImpactDescription {
    // Every dimension is independently optional: an impact that names only
    // confidentiality is complete, and serde must not demand the rest.
    #[serde(default)]
    pub confidentiality: Option<String>,
    #[serde(default)]
    pub integrity: Option<String>,
    #[serde(default)]
    pub availability: Option<String>,
    #[serde(default)]
    pub business_impact: Option<String>,
    #[serde(default)]
    pub affected_users: Option<String>,
    #[serde(default)]
    pub data_sensitivity: Option<String>,
}

/// Reproduction steps for a finding.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReproductionSteps {
    pub preconditions: Vec<String>,
    pub steps: Vec<String>,
    pub expected_behavior: String,
    pub actual_behavior: String,
    pub success_indicator: String,
}

/// A transition between finding stages.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StageTransition {
    pub from: Option<FindingStage>,
    pub to: FindingStage,
    pub timestamp: String,
    pub reason: String,
}

/// Duplicate analysis status.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DuplicateStatus {
    pub is_duplicate: bool,
    pub duplicate_of: Option<String>,
    pub confidence: f64,
    pub reasoning: String,
}

/// Scope check result for a finding.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScopeStatus {
    pub in_scope: bool,
    pub scope_reason: String,
    pub excluded_by_class: bool,
    pub requires_approval: bool,
}

/// The auth context recorded when a caller does not state one.
fn unknown_auth_context() -> String {
    "unknown".to_string()
}

/// A derived evidence artifact: a concrete record (HAR entry,
/// screenshot, OOB callback log, request/response pair file) whose
/// bytes were hashed at attach time. This is the only non-exchange
/// source the class-proof gate trusts — a `proof_artifact:<kind>`
/// tag or a self-declared kind is a claim, not evidence, and no
/// longer satisfies the gate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DerivedEvidenceArtifact {
    pub kind: ProofArtifactKind,
    /// Stable reference: HAR entry id, file path, or callback id.
    pub evidence_ref: String,
    /// SHA-256 (hex) of the artifact bytes at attach time.
    pub sha256: String,
    /// Tool that produced the artifact (oob, browser, har, httpflow).
    pub source_tool: String,
}

impl DerivedEvidenceArtifact {
    pub fn is_well_formed(&self) -> bool {
        !self.evidence_ref.trim().is_empty()
            && !self.source_tool.trim().is_empty()
            && self.sha256.len() == 64
            && self.sha256.chars().all(|c| c.is_ascii_hexdigit())
    }
}

/// A security finding with full lifecycle tracking.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub stage: FindingStage,
    pub title: String,
    pub vuln_class: VulnerabilityClass,
    pub target: String,
    #[serde(default)]
    pub method: Option<String>,
    /// The endpoint the finding is about. Optional at the serde layer so
    /// the error for a missing endpoint is the validation gate's explicit
    /// "finding endpoint required", not a bare "missing field" from a
    /// nested parse; `finalize_finding` also requires it to equal the
    /// proof-checked lead's asset.
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub parameter: Option<String>,
    #[serde(default)]
    pub severity: Severity,
    #[serde(default)]
    pub confidence: Confidence,
    #[serde(default = "unknown_auth_context")]
    pub auth_context: String,
    #[serde(default)]
    pub boundary_violations: Vec<BoundaryViolation>,
    #[serde(default)]
    pub impact: Option<ImpactDescription>,
    #[serde(default)]
    pub reproduction: Option<ReproductionSteps>,
    #[serde(default)]
    pub related_findings: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub discovered_by: Option<String>,
    #[serde(default)]
    pub stage_history: Vec<StageTransition>,
    #[serde(default)]
    pub duplicate_status: Option<DuplicateStatus>,
    #[serde(default)]
    pub scope_status: Option<ScopeStatus>,
    /// The structured proof backing this finding.
    ///
    /// Added after the fact with [`Finding::attach_proof`]. It is `None` for a
    /// fresh observation, and [`Finding::advance`] refuses to walk a finding
    /// from `ProgramCheck` into `ConfirmedFinding` without one that
    /// verifies — that transition is the point at which a finding starts being
    /// reported as real, so it is the point where the evidence gate belongs.
    #[serde(default)]
    pub proof: Option<ProofObject>,
    /// Why this finding reached a dead-end terminal stage (`Blocked` /
    /// `Rejected`). `None` for every live or confirmed finding. Defaults
    /// on deserialize so checkpoints written before these stages existed
    /// load unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_reason: Option<String>,
    /// Proof artifacts this finding presents for its claimed class, used by
    /// the class-proof gate (`class_proof::evaluate`) at confirmation time.
    /// Serialized as a set of snake_case slugs; defaults to empty for
    /// checkpoints written before the field existed, in which case artifacts
    /// are still derived from a recorded baseline and `proof_artifact:<kind>`
    /// tags/notes for backward compatibility.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub proof_artifacts: BTreeSet<ProofArtifactKind>,
    /// Derived evidence artifacts (hashed records) backing the
    /// class-proof gate. Defaults empty for older checkpoints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_artifacts: Vec<DerivedEvidenceArtifact>,
}

impl Finding {
    pub fn new(id: String, title: String, vuln_class: VulnerabilityClass, target: String) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id,
            stage: FindingStage::Observation,
            title,
            vuln_class,
            target,
            method: None,
            endpoint: None,
            parameter: None,
            severity: Severity::Info,
            confidence: Confidence::Low,
            auth_context: "unknown".to_string(),
            boundary_violations: Vec::new(),
            impact: None,
            reproduction: None,
            related_findings: Vec::new(),
            tags: Vec::new(),
            notes: Vec::new(),
            discovered_by: None,
            stage_history: vec![StageTransition {
                from: None,
                to: FindingStage::Observation,
                timestamp: now,
                reason: "Finding created".to_string(),
            }],
            duplicate_status: None,
            scope_status: None,
            proof: None,
            terminal_reason: None,
            proof_artifacts: BTreeSet::new(),
            evidence_artifacts: Vec::new(),
        }
    }

    /// Attach the structured proof backing this finding.
    pub fn attach_proof(&mut self, proof: ProofObject) {
        self.proof = Some(proof);
    }

    /// Record a *declared* proof artifact kind. Declaration alone
    /// no longer satisfies the class-proof gate (claimed-without-
    /// proof): the gate reads [`Finding::presented_proof_artifacts`],
    /// which derives artifacts from the recorded exchanges and from
    /// hashed [`DerivedEvidenceArtifact`]s only. Kept so older
    /// records and report rendering retain the declaration.
    pub fn record_proof_artifact(&mut self, kind: ProofArtifactKind) {
        self.proof_artifacts.insert(kind);
    }

    /// Attach a derived evidence artifact, hashing its bytes now so
    /// the gate trusts a record, not a claim. `evidence_ref` names
    /// the record (HAR entry id, screenshot path, callback id).
    pub fn attach_derived_evidence(
        &mut self,
        kind: ProofArtifactKind,
        evidence_ref: impl Into<String>,
        source_tool: impl Into<String>,
        bytes: &[u8],
    ) {
        use sha2::{Digest, Sha256};
        let sha256 = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let artifact = DerivedEvidenceArtifact {
            kind,
            evidence_ref: evidence_ref.into(),
            sha256,
            source_tool: source_tool.into(),
        };
        if artifact.is_well_formed() && !self.evidence_artifacts.contains(&artifact) {
            self.evidence_artifacts.push(artifact);
        }
    }

    /// Kinds the finding merely *declares* (field + tags/notes).
    /// Display/reporting only; never gate-satisfying.
    pub fn declared_proof_artifacts(&self) -> BTreeSet<ProofArtifactKind> {
        let mut declared = self.proof_artifacts.clone();
        for label in self.tags.iter().chain(self.notes.iter()) {
            if let Some(kind) = label.trim().strip_prefix("proof_artifact:")
                && let Ok(kind) = serde_json::from_value::<ProofArtifactKind>(
                    serde_json::Value::String(kind.trim().to_string()),
                )
            {
                declared.insert(kind);
            }
        }
        declared
    }

    /// The claim variant this finding declares (`proof_variant:<name>` in
    /// tags or notes), used to select the variant-specific class-proof row.
    pub fn declared_proof_variant(&self) -> Option<String> {
        const PREFIX: &str = "proof_variant:";
        self.tags.iter().chain(self.notes.iter()).find_map(|value| {
            value
                .trim()
                .strip_prefix(PREFIX)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(ToOwned::to_owned)
        })
    }

    /// Every proof artifact the finding *presents* to the
    /// class-proof gate, derived from evidence:
    ///
    /// * the recorded baseline/treatment pair and test exchange
    ///   (differential, bypass pair, cross-actor object, privileged
    ///   action, state change, extracted data, internal/callback,
    ///   execution, controlled redirect — each only when the
    ///   exchanges themselves show it), and
    /// * hashed derived evidence artifacts (HAR/screenshot/callback
    ///   records attached via [`Finding::attach_derived_evidence`]).
    ///
    /// Tags and self-declared kinds are ignored here by design:
    /// that was the claimed-without-proof mechanism.
    pub fn presented_proof_artifacts(&self) -> BTreeSet<ProofArtifactKind> {
        use ProofArtifactKind as P;
        let mut presented: BTreeSet<ProofArtifactKind> = self
            .evidence_artifacts
            .iter()
            .filter(|artifact| artifact.is_well_formed())
            .map(|artifact| artifact.kind)
            .collect();
        let Some(proof) = &self.proof else {
            return presented;
        };
        let success = |status: u16| (200..300).contains(&status);
        let blocked = |status: u16| matches!(status, 401 | 403 | 404 | 405 | 409 | 422);
        fn body<'a>(exchange: &'a super::proof::HttpExchange) -> &'a str {
            exchange.response_body.as_deref().unwrap_or_default()
        }
        if let Some(pair) = &proof.baseline {
            let (base, treat) = (&pair.baseline, &pair.treatment);
            let material = base.status != treat.status
                || (body(base).len() as i64 - body(treat).len() as i64).unsigned_abs() >= 64
                || body(base) != body(treat) && success(treat.status) && !body(treat).is_empty();
            if material {
                presented.insert(P::Differential);
            }
            if blocked(base.status) && success(treat.status) && !body(treat).trim().is_empty() {
                // Control denied, treatment retrieved the object:
                // the cross-actor / bypass shape, from the pair
                // itself rather than a tag asserting it.
                presented.insert(P::CrossActorObject);
                presented.insert(P::BypassPair);
                if !matches!(
                    treat.method.to_ascii_uppercase().as_str(),
                    "GET" | "HEAD" | "OPTIONS"
                ) {
                    presented.insert(P::PrivilegedActionByUnprivileged);
                    presented.insert(P::StateChangeInResponse);
                }
            }
            if proof.effect.is_some() && material && success(treat.status) {
                presented.insert(P::ExtractedData);
            }
        }
        if let Some(test) = &proof.test_exchange {
            let source = test.source_tool.to_ascii_lowercase();
            if source.starts_with("oob") {
                presented.insert(P::InternalResponseOrCallback);
                presented.insert(P::ExecutionArtifact);
            }
            if source.starts_with("browser") && success(test.status) {
                presented.insert(P::ExecutionContext);
            }
            // Internal-service response: private/loopback/link-local
            // host answering, or cloud-metadata markers in the body.
            let host = url::Url::parse(&test.url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_string))
                .unwrap_or_default();
            let internal_host = host == "localhost"
                || host.parse::<std::net::IpAddr>().is_ok_and(|ip| match ip {
                    std::net::IpAddr::V4(v4) => {
                        v4.is_private() || v4.is_loopback() || v4.is_link_local()
                    }
                    std::net::IpAddr::V6(v6) => v6.is_loopback(),
                });
            let metadata_marker = body(test).contains("169.254.169.254")
                || body(test).contains("metadata.google.internal")
                || body(test).contains("iam/security-credentials");
            if success(test.status) && (internal_host || metadata_marker) {
                presented.insert(P::InternalResponseOrCallback);
            }
            // Controlled redirect: the recorded exchange *landed* on
            // a different host than the finding target with content.
            let target_host = url::Url::parse(&self.target)
                .ok()
                .and_then(|url| url.host_str().map(str::to_string))
                .unwrap_or_default();
            if success(test.status)
                && !host.is_empty()
                && !target_host.is_empty()
                && host != target_host
                && !body(test).trim().is_empty()
            {
                presented.insert(P::ControlledRedirectTarget);
            }
            if !matches!(
                test.method.to_ascii_uppercase().as_str(),
                "GET" | "HEAD" | "OPTIONS"
            ) && success(test.status)
                && proof.baseline.is_some()
            {
                presented.insert(P::StateChangeInResponse);
            }
        }
        presented
    }

    /// The machine-parseable one-line form of this finding:
    /// `FINDING: <class> | <endpoint> | <parameter> | <payload> | <evidence>`.
    ///
    /// This is the default structured hunt output: tools and scorers
    /// that consume hunt results parse these lines, so every promoted
    /// finding is emitted in this shape alongside its human-readable
    /// report. The evidence field carries the proof artifact the class
    /// required (see `class_proof`): the proof's observed behaviour,
    /// never a bare assertion. Field values are flattened (pipes and
    /// newlines become spaces) so the line always has exactly five
    /// fields.
    pub fn structured_line(&self) -> String {
        fn flat(value: &str) -> String {
            value
                .chars()
                .map(|ch| {
                    if ch == '|' || ch == '\n' || ch == '\r' {
                        ' '
                    } else {
                        ch
                    }
                })
                .collect::<String>()
                .trim()
                .to_string()
        }
        let endpoint = self.endpoint.as_deref().unwrap_or(&self.target);
        let parameter = self.parameter.as_deref().unwrap_or("-");
        let (payload, evidence) = match &self.proof {
            Some(proof) => {
                let payload = proof
                    .reproduction
                    .first()
                    .map(|step| step.action.clone())
                    .unwrap_or_else(|| "-".to_string());
                let evidence = if !proof.observed_behavior.trim().is_empty() {
                    let observed: String = proof.observed_behavior.chars().take(120).collect();
                    observed
                } else if proof.effect.is_some() {
                    "distinguished effect recorded in proof".to_string()
                } else {
                    "proof attached without an observed effect".to_string()
                };
                (payload, evidence)
            }
            None => ("-".to_string(), "no proof attached".to_string()),
        };
        format!(
            "FINDING: {} | {} | {} | {} | {}",
            self.vuln_class.as_str(),
            flat(endpoint),
            flat(parameter),
            flat(&payload),
            flat(&evidence)
        )
    }

    /// Populate `auth_context` from the attached proof's test exchange,
    /// when it is still the uninitialised `"unknown"`.
    ///
    /// The validation engine's IDOR disproof branch reads this field, and
    /// for years nothing wrote it: the field was initialised to `"unknown"`
    /// and never assigned, so the branch could never fire and the IDOR case
    /// was effectively uncovered. The honest source is the observed
    /// exchange itself — the credential headers the tool actually sent (see
    /// [`ProofObject::observed_auth_context`]) — not a claim recorded
    /// alongside the finding. A context set by an authorization assessment
    /// ([`super::authz::apply_to_finding`]) is never overwritten: that
    /// value carries an identity this derivation cannot name.
    pub fn populate_auth_context_from_proof(&mut self) {
        if self.auth_context != "unknown" && !self.auth_context.is_empty() {
            return;
        }
        if let Some(proof) = &self.proof
            && let Some(context) = proof.observed_auth_context()
        {
            self.auth_context = context;
        }
    }

    /// Verify this finding's proof *on its own terms* — that the required
    /// evidence is present and internally consistent.
    ///
    /// This is the weaker check, suitable for gating a lifecycle transition
    /// where no session transcript is in scope. It does **not** confirm the
    /// request was ever sent; use [`Finding::is_reportable`] for that.
    pub fn verify_proof(&self) -> ProofVerdict {
        match self.proof.as_ref() {
            Some(proof) => proof.verify(),
            None => ProofVerdict {
                verified: false,
                defects: vec![super::proof::ProofDefect::MissingTestExchange],
                observations: vec!["no proof object was attached to this finding".to_string()],
            },
        }
    }

    /// Whether this finding may be treated as reportable, checked against the
    /// exchanges actually observed in the session.
    ///
    /// Fail-closed: unverified findings are never reportable, and a finding
    /// with no proof at all is not reportable.
    pub fn is_reportable(&self, observed: &[super::proof::HttpExchange]) -> bool {
        // A blocked/rejected hypothesis is a recorded dead end, not a
        // finding — no proof attached along the way changes that.
        if self.stage.is_dead_end() {
            return false;
        }
        match self.proof.as_ref() {
            Some(proof) => proof.verify_report_evidence(Some(observed)).verified,
            None => false,
        }
    }

    pub fn advance(&mut self, reason: String) -> Result<(), String> {
        let next_stage = match &self.stage {
            FindingStage::Observation => FindingStage::Hypothesis,
            FindingStage::Hypothesis => FindingStage::Candidate,
            FindingStage::Candidate => FindingStage::Reproduction,
            FindingStage::Reproduction => FindingStage::Validation,
            FindingStage::Validation => FindingStage::ImpactConfirmation,
            FindingStage::ImpactConfirmation => FindingStage::DuplicateAnalysis,
            FindingStage::DuplicateAnalysis => FindingStage::ProgramCheck,
            FindingStage::ProgramCheck => FindingStage::ConfirmedFinding,
            FindingStage::ConfirmedFinding => FindingStage::Report,
            FindingStage::Report => return Err("Already in final stage".to_string()),
            FindingStage::Blocked | FindingStage::Rejected => {
                return Err(format!(
                    "Finding '{}' is in terminal stage '{}'{}; record a new hypothesis instead of advancing a dead end",
                    self.id,
                    self.stage.as_str(),
                    self.terminal_reason
                        .as_deref()
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default()
                ));
            }
        };

        if !self.stage.can_advance_to(&next_stage) {
            return Err(format!(
                "Cannot advance from '{}' to '{}'",
                self.stage.as_str(),
                next_stage.as_str()
            ));
        }

        // The evidence gate. `ConfirmedFinding` is the stage at which a finding
        // stops being a hypothesis and starts being reported as real, so it is
        // the last point at which a missing proof can be caught. Requiring a
        // verified proof here is what stops "found SQLi in /search" from being
        // promoted on the strength of pattern-matching a single response.
        //
        // This checks the proof on its own terms; `advance` is synchronous and
        // has no access to the session. Callers confirm the request was really
        // sent via `is_reportable` at report time, which is the stricter,
        // history-backed check.
        if next_stage == FindingStage::ConfirmedFinding {
            let verdict = self.proof.as_ref().map_or_else(
                || self.verify_proof(),
                |proof| proof.verify_report_evidence(None),
            );
            if !verdict.verified {
                let reasons: Vec<&str> = verdict.defects.iter().map(|d| d.as_str()).collect();
                return Err(format!(
                    "Refusing to confirm finding '{}': proof did not verify ({})",
                    self.id,
                    reasons.join("; ")
                ));
            }
            // The class-proof gate: a verified proof of *something* is not a
            // verified proof of the claimed class. A finding missing its
            // class's required artifact is an observation, not a finding.
            let presented = self.presented_proof_artifacts();
            let variant = self.declared_proof_variant();
            if let ProofGateVerdict::Observation { missing } =
                evaluate_class_proof(&self.vuln_class, variant.as_deref(), &presented)
            {
                let reasons: Vec<String> = missing
                    .iter()
                    .map(|kind| kind.describe().to_string())
                    .collect();
                return Err(format!(
                    "Refusing to confirm finding '{}': class `{}` requires proof artifact(s) the \
                     record does not present ({})",
                    self.id,
                    self.vuln_class.as_str(),
                    reasons.join("; ")
                ));
            }
        }

        let now = chrono::Utc::now().to_rfc3339();
        self.stage_history.push(StageTransition {
            from: Some(self.stage.clone()),
            to: next_stage.clone(),
            timestamp: now,
            reason,
        });
        self.stage = next_stage;
        Ok(())
    }

    /// Park this finding as `Blocked`: untestable to a verdict until the
    /// named prerequisite exists. The reason is mandatory — an unexplained
    /// dead end is indistinguishable from an untested one, and resume
    /// after compaction must not re-probe it or forget why it stopped.
    pub fn mark_blocked(&mut self, reason: impl Into<String>) -> Result<(), String> {
        self.mark_dead_end(FindingStage::Blocked, reason.into())
    }

    /// Close this finding as `Rejected`: tested and refuted (or
    /// adjudicated false-positive/duplicate/out-of-scope), with reason.
    pub fn mark_rejected(&mut self, reason: impl Into<String>) -> Result<(), String> {
        self.mark_dead_end(FindingStage::Rejected, reason.into())
    }

    fn mark_dead_end(&mut self, stage: FindingStage, reason: String) -> Result<(), String> {
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            return Err(format!(
                "Refusing to mark finding '{}' {} without a reason",
                self.id,
                stage.as_str()
            ));
        }
        if !self.stage.can_advance_to(&stage) {
            return Err(format!(
                "Cannot mark finding '{}' {} from stage '{}'",
                self.id,
                stage.as_str(),
                self.stage.as_str()
            ));
        }
        // Bound the stored reason: it is rendered into ledgers, compaction
        // pins and reports, so one verbose dead end must not grow state
        // without limit over a long hunt.
        let reason: String = reason.chars().take(MAX_TERMINAL_REASON_CHARS).collect();
        self.stage_history.push(StageTransition {
            from: Some(self.stage.clone()),
            to: stage.clone(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            reason: reason.clone(),
        });
        self.stage = stage;
        self.terminal_reason = Some(reason);
        Ok(())
    }

    pub fn add_note(&mut self, note: String) {
        self.notes.push(note);
        // Bounded growth for long hunts: keep the most recent notes.
        // Stage history (the audit trail) is lifecycle-bounded already.
        if self.notes.len() > MAX_FINDING_NOTES {
            let excess = self.notes.len() - MAX_FINDING_NOTES;
            self.notes.drain(..excess);
        }
    }

    pub fn link_related(&mut self, finding_id: String) {
        if !self.related_findings.contains(&finding_id) {
            self.related_findings.push(finding_id);
        }
    }

    pub fn is_duplicate_of(&self, other: &Finding) -> bool {
        if self.endpoint.is_none() || other.endpoint.is_none() {
            return false;
        }
        self.vuln_class == other.vuln_class
            && self.endpoint == other.endpoint
            && self.method == other.method
            && self.parameter == other.parameter
            && self.target == other.target
    }

    pub fn priority_score(&self) -> f64 {
        let severity_weight = self.severity.numeric_value() as f64 / 4.0;
        let confidence_weight = self.confidence.numeric_value();
        let stage_weight = match self.stage {
            FindingStage::Observation => 0.1,
            FindingStage::Hypothesis => 0.2,
            FindingStage::Candidate => 0.35,
            FindingStage::Reproduction => 0.5,
            FindingStage::Validation => 0.65,
            FindingStage::ImpactConfirmation => 0.75,
            FindingStage::DuplicateAnalysis => 0.85,
            FindingStage::ProgramCheck => 0.9,
            FindingStage::ConfirmedFinding => 1.0,
            FindingStage::Report => 1.0,
            // Dead ends sink below every live hypothesis in ranked queues.
            FindingStage::Blocked => 0.05,
            FindingStage::Rejected => 0.0,
        };
        let chain_weight = if self.related_findings.is_empty() {
            0.5
        } else {
            0.8
        };

        (severity_weight * 0.35
            + confidence_weight * 0.25
            + stage_weight * 0.25
            + chain_weight * 0.15)
            * 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::super::proof::{BaselineComparison, ProofStep};
    use super::*;

    #[test]
    fn finding_lifecycle_progression() {
        let mut finding = Finding::new(
            "f1".to_string(),
            "Test XSS".to_string(),
            VulnerabilityClass::Xss,
            "https://example.com".to_string(),
        );
        assert_eq!(finding.stage, FindingStage::Observation);

        finding.advance("Looks like XSS".to_string()).unwrap();
        assert_eq!(finding.stage, FindingStage::Hypothesis);

        finding
            .advance("Confirmed reflected input".to_string())
            .unwrap();
        assert_eq!(finding.stage, FindingStage::Candidate);
    }

    #[test]
    fn finding_cannot_skip_stages() {
        // can_advance_to must reject non-adjacent transitions even though
        // advance() itself only ever steps to the immediate next stage.
        assert!(!FindingStage::Observation.can_advance_to(&FindingStage::Candidate));
        assert!(!FindingStage::Observation.can_advance_to(&FindingStage::Validation));
        assert!(FindingStage::Observation.can_advance_to(&FindingStage::Hypothesis));

        let mut finding = Finding::new(
            "f1".to_string(),
            "Test".to_string(),
            VulnerabilityClass::Xss,
            "target".to_string(),
        );
        // Valid single-step advance succeeds.
        assert!(finding.advance("to hypothesis".to_string()).is_ok());
        assert_eq!(finding.stage, FindingStage::Hypothesis);

        // Advancing past the terminal stage fails.
        finding.stage = FindingStage::Report;
        assert!(finding.advance("past end".to_string()).is_err());
    }

    #[test]
    fn finding_priority_score() {
        let mut finding = Finding::new(
            "f1".to_string(),
            "Critical SQLi".to_string(),
            VulnerabilityClass::SqlInjection,
            "target".to_string(),
        );
        finding.severity = Severity::Critical;
        finding.confidence = Confidence::High;
        finding.stage = FindingStage::ConfirmedFinding;
        let score = finding.priority_score();
        assert!(
            score > 70.0,
            "Critical confirmed finding should have high score: {score}"
        );
    }

    #[test]
    fn finding_is_duplicate_of() {
        let mut f1 = Finding::new(
            "f1".to_string(),
            "XSS in search".to_string(),
            VulnerabilityClass::Xss,
            "https://example.com".to_string(),
        );
        f1.endpoint = Some("/search".to_string());
        f1.parameter = Some("q".to_string());

        let mut f2 = Finding::new(
            "f2".to_string(),
            "Reflected XSS".to_string(),
            VulnerabilityClass::Xss,
            "https://example.com".to_string(),
        );
        f2.endpoint = Some("/search".to_string());
        f2.parameter = Some("q".to_string());

        assert!(f1.is_duplicate_of(&f2));
    }

    #[test]
    fn severity_ordering() {
        assert!(Severity::Info < Severity::Low);
        assert!(Severity::Low < Severity::Medium);
        assert!(Severity::Medium < Severity::High);
        assert!(Severity::High < Severity::Critical);
    }

    #[test]
    fn confidence_values() {
        assert!((Confidence::Low.numeric_value() - 0.25).abs() < f64::EPSILON);
        assert!((Confidence::Medium.numeric_value() - 0.50).abs() < f64::EPSILON);
        assert!((Confidence::High.numeric_value() - 0.75).abs() < f64::EPSILON);
        assert!((Confidence::Certain.numeric_value() - 1.0).abs() < f64::EPSILON);
    }

    // --- evidence gate -----------------------------------------------------

    fn exchange(
        method: &str,
        url: &str,
        status: u16,
        body: &str,
    ) -> super::super::proof::HttpExchange {
        super::super::proof::HttpExchange {
            method: method.to_string(),
            url: url.to_string(),
            request_body: None,
            status,
            response_headers: Vec::new(),
            response_body: Some(body.to_string()),
            request_header_names: Vec::new(),
            source_tool: "httpflow".to_string(),
        }
    }

    /// A finding with no proof attached must not be reportable, and must not
    /// be promotable to `ConfirmedFinding`.
    ///
    /// This is the transition that decides whether something gets reported as
    /// a real vulnerability, so it is where "no evidence" has to stop.
    #[test]
    fn a_finding_without_a_proof_cannot_be_confirmed() {
        let mut finding = Finding::new(
            "f1".to_string(),
            "SQL injection in /search".to_string(),
            VulnerabilityClass::SqlInjection,
            "https://example.com".to_string(),
        );

        let verdict = finding.verify_proof();
        assert!(!verdict.verified, "a finding with no proof must not verify");

        // Walk it up to the last stage that is still permitted.
        for _ in 0..7 {
            finding
                .advance("walked forward".to_string())
                .expect("allowed");
        }
        assert_eq!(finding.stage, FindingStage::ProgramCheck);

        let err = finding
            .advance("promote to a reportable finding".to_string())
            .expect_err("a finding with no proof must not be confirmed");
        assert!(err.contains("proof did not verify"), "{err}");
        assert_eq!(
            finding.stage,
            FindingStage::ProgramCheck,
            "the stage must not move when the gate refuses"
        );
        assert!(!finding.is_reportable(&[]));
    }

    #[test]
    fn structured_line_has_five_fields_and_carries_the_proof() {
        let mut finding = Finding::new(
            "f9".to_string(),
            "SQL injection in /search".to_string(),
            VulnerabilityClass::SqlInjection,
            "https://example.com".to_string(),
        );
        finding.endpoint = Some("/api/search".to_string());
        finding.parameter = Some("q".to_string());
        // No proof yet: the line still parses, with the gap stated.
        let line = finding.structured_line();
        assert!(line.starts_with("FINDING: sql_injection | /api/search | q | - |"));
        assert!(line.contains("no proof attached"));
        finding.attach_proof(ProofObject {
            finding_id: "f9".to_string(),
            test_exchange: None,
            reproduction: vec![ProofStep {
                action: "GET /api/search?q=' OR 1=1--".to_string(),
                expected_observation: "rows".to_string(),
                tool: None,
            }],
            expected_behavior: String::new(),
            observed_behavior: "extracted the users table schema".to_string(),
            baseline: None,
            effect: None,
        });
        let line = finding.structured_line();
        let fields: Vec<&str> = line.split(" | ").collect();
        assert_eq!(fields.len(), 5, "{line}");
        assert!(fields[3].contains("OR 1=1"));
        assert!(fields[4].contains("extracted the users table schema"));
    }

    /// A complete, verified proof must let the finding through — the gate has
    /// to be able to pass a real finding, not just block everything.
    #[test]
    fn a_finding_with_a_verified_proof_can_be_confirmed() {
        let baseline = exchange("GET", "https://example.com/api/search", 403, "forbidden");
        let treatment = exchange(
            "GET",
            "https://example.com/api/search?q=%27%20OR%201=1--",
            500,
            "SQL syntax error near 'OR'",
        );
        let mut finding = Finding::new(
            "f1".to_string(),
            "SQL injection in /search".to_string(),
            VulnerabilityClass::SqlInjection,
            "https://example.com".to_string(),
        );
        finding.attach_proof(ProofObject {
            finding_id: "f1".to_string(),
            test_exchange: Some(treatment.clone()),
            reproduction: vec![ProofStep {
                action: "GET /api/search?q=%27%20OR%201=1--".to_string(),
                expected_observation: "a SQL error or a result set".to_string(),
                tool: Some("httpflow".to_string()),
            }],
            expected_behavior: "the search rejects the malformed query with 400".to_string(),
            observed_behavior: "the server returned 500 with a SQL syntax error".to_string(),
            effect: Some(super::super::proof::ProofEffect::BodyMarker {
                marker: "SQL syntax error near 'OR'".into(),
            }),
            baseline: Some(BaselineComparison::new(
                "unauthenticated",
                baseline,
                treatment.clone(),
            )),
        });

        for _ in 0..7 {
            finding
                .advance("walked forward".to_string())
                .expect("allowed");
        }
        finding
            .advance("proof verified".to_string())
            .expect("a verified proof must be allowed through the gate");
        assert_eq!(finding.stage, FindingStage::ConfirmedFinding);

        // Reportable only against a history that actually contains the request.
        assert!(
            finding.is_reportable(&[
                treatment,
                finding
                    .proof
                    .as_ref()
                    .unwrap()
                    .baseline
                    .as_ref()
                    .unwrap()
                    .baseline
                    .clone(),
            ])
        );
        assert!(
            !finding.is_reportable(&[exchange("GET", "https://example.com/other", 500, "x")]),
            "a proof citing an unobserved request is not reportable"
        );
    }

    /// A proof that is internally complete but cites a request that was never
    /// sent must not be reportable.
    #[test]
    fn reportability_cross_checks_against_observed_activity() {
        let baseline = exchange("GET", "https://example.com/api/search", 403, "forbidden");
        let treatment = exchange(
            "GET",
            "https://example.com/api/search?q=1",
            500,
            "SQL error",
        );
        let mut finding = Finding::new(
            "f2".to_string(),
            "SQLi".to_string(),
            VulnerabilityClass::SqlInjection,
            "https://example.com".to_string(),
        );
        finding.attach_proof(ProofObject {
            finding_id: "f2".to_string(),
            test_exchange: Some(treatment),
            reproduction: vec![ProofStep {
                action: "GET /api/search?q=1".to_string(),
                expected_observation: "a SQL error".to_string(),
                tool: None,
            }],
            expected_behavior: "400".to_string(),
            observed_behavior: "500 with a SQL error".to_string(),
            effect: Some(super::super::proof::ProofEffect::BodyMarker {
                marker: "SQL error".into(),
            }),
            baseline: Some(BaselineComparison::new(
                "unauthenticated",
                baseline,
                exchange(
                    "GET",
                    "https://example.com/api/search?q=1",
                    500,
                    "SQL error",
                ),
            )),
        });

        assert!(
            !finding.is_reportable(&[]),
            "an empty history means the request cannot be confirmed as sent"
        );
    }
    #[test]
    fn blocked_and_rejected_are_terminal_dead_ends_with_reason() {
        let mut blocked = Finding::new(
            "f-blocked".to_string(),
            "Cross-actor object access".to_string(),
            VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        // A reason is mandatory.
        assert!(blocked.mark_blocked("  ").is_err());
        blocked
            .mark_blocked(
                "needs a second controlled identity; ownership of probed ids unestablished",
            )
            .unwrap();
        assert_eq!(blocked.stage, FindingStage::Blocked);
        assert!(blocked.stage.is_terminal() && blocked.stage.is_dead_end());
        assert!(
            blocked
                .terminal_reason
                .as_deref()
                .unwrap()
                .contains("second controlled identity")
        );
        assert!(!blocked.is_reportable(&[]), "a dead end is never a finding");
        assert!(blocked.advance("keep going".to_string()).is_err());
        assert!(blocked.mark_rejected("changed my mind").is_err());
        assert!(!FindingStage::Blocked.can_advance_to(&FindingStage::Hypothesis));

        let mut rejected = Finding::new(
            "f-rejected".to_string(),
            "Reflected XSS".to_string(),
            VulnerabilityClass::Xss,
            "https://example.com".to_string(),
        );
        rejected.advance("hypothesis".to_string()).unwrap();
        rejected
            .mark_rejected("payload reflected only HTML-encoded; control and treatment identical")
            .unwrap();
        assert_eq!(rejected.stage, FindingStage::Rejected);
        assert!(!rejected.is_reportable(&[]));

        // A confirmed finding cannot be retroactively dead-ended here.
        let mut confirmed = Finding::new(
            "f-confirmed".to_string(),
            "SQLi".to_string(),
            VulnerabilityClass::SqlInjection,
            "https://example.com".to_string(),
        );
        confirmed.stage = FindingStage::ConfirmedFinding;
        assert!(confirmed.mark_blocked("too late").is_err());
    }

    #[test]
    fn blocked_stage_round_trips_and_old_checkpoints_still_load() {
        let mut finding = Finding::new(
            "f1".to_string(),
            "Share-link disclosure".to_string(),
            VulnerabilityClass::SensitiveDataExposure,
            "https://example.com".to_string(),
        );
        finding
            .mark_blocked("no share link could be created with the single account")
            .unwrap();
        let json = serde_json::to_string(&finding).unwrap();
        assert!(
            json.contains("\"stage\":\"blocked\"") || json.contains("\"blocked\""),
            "{json}"
        );
        let back: Finding = serde_json::from_str(&json).unwrap();
        assert_eq!(back.stage, FindingStage::Blocked);
        assert_eq!(back.terminal_reason, finding.terminal_reason);

        // A checkpoint written before Blocked/Rejected existed: no
        // terminal_reason field, old stage spelling. Must load unchanged.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("terminal_reason");
        obj.insert("stage".to_string(), serde_json::json!("candidate"));
        let old: Finding = serde_json::from_value(value).unwrap();
        assert_eq!(old.stage, FindingStage::Candidate);
        assert_eq!(old.terminal_reason, None);
    }

    #[test]
    fn finding_notes_are_bounded_for_long_hunts() {
        let mut finding = Finding::new(
            "f1".to_string(),
            "t".to_string(),
            VulnerabilityClass::Xss,
            "target".to_string(),
        );
        for i in 0..(MAX_FINDING_NOTES + 10) {
            finding.add_note(format!("note {i}"));
        }
        assert_eq!(finding.notes.len(), MAX_FINDING_NOTES);
        assert_eq!(finding.notes[0], "note 10");
    }

    // --- class-proof gate --------------------------------------------------

    fn cross_actor_idor_proof() -> ProofObject {
        let baseline = exchange("GET", "https://example.com/api/user/43", 403, "forbidden");
        let treatment = exchange(
            "GET",
            "https://example.com/api/user/42",
            200,
            "{\"email\":\"victim-canary@example.test\"}",
        );
        ProofObject {
            finding_id: "f-idor".to_string(),
            test_exchange: Some(treatment.clone()),
            reproduction: vec![ProofStep {
                action: "GET /api/user/42 with account B's session".to_string(),
                expected_observation: "403 or the owner's data".to_string(),
                tool: Some("httpflow".to_string()),
            }],
            expected_behavior: "account B is denied access to account A's object".to_string(),
            observed_behavior: "account B received account A's email marker".to_string(),
            effect: Some(super::super::proof::ProofEffect::BodyMarker {
                marker: "victim-canary@example.test".into(),
            }),
            baseline: Some(BaselineComparison::new(
                "control object owned by account B",
                baseline,
                treatment,
            )),
        }
    }

    #[test]
    fn a_verified_proof_without_the_class_artifact_cannot_be_confirmed() {
        let mut finding = Finding::new(
            "f-idor".to_string(),
            "IDOR on /api/user/{id}".to_string(),
            VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        // Tag-only claim: proof stripped of its baseline/effect and
        // a self-declared artifact kind must NOT confirm. That was
        // the claimed-without-proof mechanism.
        let mut claimed = cross_actor_idor_proof();
        claimed.baseline = None;
        claimed.effect = None;
        finding.attach_proof(claimed);
        finding.tags = vec!["proof_artifact:cross_actor_object".to_string()];
        finding
            .record_proof_artifact(super::super::class_proof::ProofArtifactKind::CrossActorObject);
        for _ in 0..7 {
            finding
                .advance("walked forward".to_string())
                .expect("allowed");
        }
        let err = finding
            .advance("promote".to_string())
            .expect_err("tag-declared artifact must not confirm");
        assert!(err.contains("requires proof artifact"), "{err}");
        assert!(err.contains("another actor's object"), "{err}");
        assert_eq!(finding.stage, FindingStage::ProgramCheck);

        // The recorded baseline/treatment pair derives the artifact
        // with no tag at all.
        finding.tags.clear();
        finding.proof_artifacts.clear();
        finding.attach_proof(cross_actor_idor_proof());
        assert!(
            finding
                .presented_proof_artifacts()
                .contains(&super::super::class_proof::ProofArtifactKind::CrossActorObject)
        );
        finding
            .advance("derived cross-actor pair".to_string())
            .expect("derived artifact satisfies the gate");
        assert_eq!(finding.stage, FindingStage::ConfirmedFinding);
    }

    #[test]
    fn a_baseline_differential_satisfies_sqli_without_explicit_tags() {
        // Existing behavior must keep working: the recorded baseline is a
        // Differential artifact derived from the proof itself.
        let finding = Finding::new(
            "f-sqli".to_string(),
            "SQLi".to_string(),
            VulnerabilityClass::SqlInjection,
            "https://example.com".to_string(),
        );
        assert!(
            !finding
                .presented_proof_artifacts()
                .contains(&super::super::class_proof::ProofArtifactKind::Differential)
        );
        let mut with_baseline = finding;
        with_baseline.attach_proof(ProofObject {
            finding_id: "f-sqli".to_string(),
            test_exchange: None,
            reproduction: Vec::new(),
            expected_behavior: String::new(),
            observed_behavior: String::new(),
            baseline: Some(BaselineComparison::new(
                "control",
                exchange("GET", "https://example.com/api/search?q=1", 200, "no rows"),
                exchange(
                    "GET",
                    "https://example.com/api/search?q=1",
                    200,
                    "rows: admin, alice, bob, carol, dave, erin, frank, grace",
                ),
            )),
            effect: None,
        });
        assert!(
            with_baseline
                .presented_proof_artifacts()
                .contains(&super::super::class_proof::ProofArtifactKind::Differential)
        );
    }

    #[test]
    fn proof_artifacts_round_trip_and_old_checkpoints_default_empty() {
        let mut finding = Finding::new(
            "f-art".to_string(),
            "IDOR".to_string(),
            VulnerabilityClass::IdorBola,
            "https://example.com".to_string(),
        );
        finding
            .record_proof_artifact(super::super::class_proof::ProofArtifactKind::CrossActorObject);
        let json = serde_json::to_string(&finding).unwrap();
        assert!(json.contains("cross_actor_object"), "{json}");
        let back: Finding = serde_json::from_str(&json).unwrap();
        assert_eq!(back.proof_artifacts, finding.proof_artifacts);

        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("proof_artifacts");
        let old: Finding = serde_json::from_value(value).unwrap();
        assert!(old.proof_artifacts.is_empty());
    }
}
