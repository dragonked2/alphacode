use super::{Registry, Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::engagement_runtime::{
    self as runtime, EngagementRuntime, PlannedCall,
};
use crate::alphacode_security_core::investigation::{
    ExperimentAttempt, ExperimentPlan, InvestigationEvidence, InvestigationLead,
    InvestigationStatus, NegativeCause, ReassessmentDisposition,
};
use crate::alphacode_security_core::{DedupCandidate, ProofObject};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use tokio::sync::RwLock;

fn normalized_headers(input: &Value) -> serde_json::Map<String, Value> {
    input
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| (key.to_ascii_lowercase(), value.clone()))
        .collect()
}

/// Scope-not-installed response: internal recovery only. Scope
/// installs from the operator instruction/program policy at the
/// runtime layer; the model never asks the operator for commands or
/// tokens, and independent work continues.
fn operator_scope_blocked_response_for(
    state: Option<&EngagementRuntime>,
    extra: &[String],
    exclusions: &[String],
) -> Value {
    let operator_request = state
        .map(|state| crate::operator_handoff::scope_request(state, extra, exclusions, None, None));
    json!({
        "authorized": false,
        "blocked": true,
        "reason": "no_scope_installed",
        "operator_request": operator_request,
        "agent_next_step": "Scope installs automatically from the operator instruction naming the target/program, intersected with published program policy. Fetch the program policy yourself and hunt its in-scope assets; if no target/program was named, ask only for that name. Never ask the operator to run commands, mint or paste tokens, or provide accounts. Continue independent breadth and offline analysis; label recorded findings scope-unverified until scope installs."
    })
}

/// Bring the exported ledger in line with the checkpoint before an audit, and
/// report whether it had to. The audit still detects a stale file if the
/// refresh itself fails; this is best effort, never a silent claim of success.
fn refresh_ledger_best_effort(session: &str, state: &EngagementRuntime) -> bool {
    match runtime::refresh_findings_ledger(session, state) {
        Ok(repaired) => repaired,
        Err(error) => {
            crate::logging::warn(&format!("findings ledger refresh failed: {error}"));
            false
        }
    }
}

static HUNT_POOL: std::sync::LazyLock<crate::alphacode_security_core::probe_runtime::ProbePool> =
    std::sync::LazyLock::new(|| {
        crate::alphacode_security_core::probe_runtime::ProbePool::default()
    });

pub struct InvestigationTool {
    tools: Weak<RwLock<std::collections::HashMap<String, Arc<dyn Tool>>>>,
    skills: Weak<RwLock<crate::skill::SkillRegistry>>,
    compaction: Weak<RwLock<crate::compaction::CompactionManager>>,
}

#[derive(Deserialize)]
struct Priority {
    #[serde(deserialize_with = "super::serde_coerce::u32_from_string_or_number")]
    information_gain: u32,
    #[serde(deserialize_with = "super::serde_coerce::u32_from_string_or_number")]
    impact_potential: u32,
    #[serde(deserialize_with = "super::serde_coerce::u32_from_string_or_number")]
    cost: u32,
    #[serde(deserialize_with = "super::serde_coerce::u32_from_string_or_number")]
    risk: u32,
}

fn dispatch_readiness(state: &EngagementRuntime, lead: &InvestigationLead) -> Result<()> {
    ensure!(
        !state.parked.contains_key(&lead.id),
        "hypothesis parked; record new discriminating evidence and propose a distinct experiment meeting its reopen condition"
    );
    ensure!(
        state.plans.contains_key(&lead.id),
        "lead needs an executable plan"
    );
    ensure!(
        !lead.research.reassessment_pending(),
        "resolve pending reassessment before another dispatch"
    );
    ensure!(
        !state.in_flight.contains_key(&lead.id),
        "prior experiment needs interpretation or outcome reconciliation"
    );
    ensure!(
        state.controls.should_continue(&lead.asset, &lead.category),
        "control question is closed; no further probe budget"
    );
    if state.session_guard.is_some() {
        ensure!(
            matches!(
                runtime::hunt_phase(&state.research.session_id)?.phase(),
                crate::alphacode_security_core::engagement::HuntPhase::Probe
                    | crate::alphacode_security_core::engagement::HuntPhase::Validate
                    | crate::alphacode_security_core::engagement::HuntPhase::Chain
            ),
            "guarded dispatch runs only during PROBE, VALIDATE or CHAIN"
        );
        ensure!(
            state.active_queue.contains(&lead.id),
            "lead is not in the ranked top-twelve queue; retain it for a later phase"
        );
        ensure!(
            lead.research.plan.is_some(),
            "guarded hunts require a structured experiment with an oracle, controls and reopen condition"
        );
    }
    if let Some(experiment) = &lead.research.plan {
        let suffix = format!(":{}:experiment", lead.id);
        let dispatched = state
            .calls
            .keys()
            .filter(|id| id.ends_with(&suffix))
            .count();
        ensure!(
            dispatched.max(state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0) as usize)
                < usize::from(experiment.attempt_budget),
            "structured experiment dispatch budget exhausted; reassess or propose a distinct experiment"
        );
        ensure!(
            lead.research
                .reassessments
                .last()
                .is_none_or(|review| review.disposition == ReassessmentDisposition::Continue),
            "reassessment chose a different frontier or stop condition"
        );
    }
    Ok(())
}

#[derive(Deserialize)]
struct Input {
    action: String,
    #[serde(default)]
    in_scope: Vec<String>,
    #[serde(default)]
    out_of_scope: Vec<String>,
    #[serde(default)]
    objective: String,
    #[serde(default)]
    lead_id: String,
    #[serde(default)]
    asset: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    claim: String,
    #[serde(default)]
    expected: String,
    #[serde(default)]
    steps: Vec<String>,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    input: Value,
    #[serde(default)]
    evidence_id: String,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::bool_from_string_or_bool"
    )]
    supports: bool,
    #[serde(default)]
    reason: String,
    status: Option<InvestigationStatus>,
    proof: Option<ProofObject>,
    root: Option<DedupCandidate>,
    experiment: Option<ExperimentPlan>,
    attempt: Option<ExperimentAttempt>,
    #[serde(default)]
    reviewed_attempts: std::collections::BTreeSet<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
    cause: Option<NegativeCause>,
    disposition: Option<ReassessmentDisposition>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u32_from_string_or_number"
    )]
    max_cost: Option<u32>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u32_from_string_or_number"
    )]
    max_risk: Option<u32>,
    priority: Option<Priority>,
    session_guard: Option<runtime::SessionGuard>,
    outcome: Option<crate::alphacode_security_core::control_ledger::ControlOutcome>,
    #[serde(default)]
    artifact_name: String,
    #[serde(default)]
    artifact: Value,
    /// Kept as a raw value so a shape error can be answered with the
    /// complete template instead of serde's one-field-at-a-time report;
    /// the `finalize_finding` arm does the typed parse.
    finding: Option<Value>,
    /// finding_template: class to put in the template. Falls back to the
    /// lead's category, then to a generic class.
    #[serde(default)]
    vuln_class: Option<String>,
    /// finding_template: parameter to put in the template.
    #[serde(default)]
    parameter: Option<String>,
    edge: Option<crate::alphacode_security_core::investigation::VerifiedTransition>,
    /// Operator engagement token. Consulted only to *match* the installed grant;
    /// it cannot create one, and the tool input never becomes policy on its own.
    engagement_token: Option<String>,
    /// request_scope: proposed pacing for the operator request.
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u32_from_string_or_number"
    )]
    rate: Option<u32>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u32_from_string_or_number"
    )]
    concurrency: Option<u32>,
    /// ingest_directory: platform whose program directory is being
    /// committed (e.g. hackerone, yeswehack).
    #[serde(default)]
    platform: String,
    /// ingest_directory: the fetched program-directory document
    /// (JSON object/array, or its raw JSON text). Model-supplied
    /// directory data only ranks programs; it installs no scope.
    #[serde(default)]
    directory: Value,
    /// Never accepted: the submission decision is operator-recorded
    /// out of band. Present in the schema only so an attempt to set
    /// it gets the boundary explained instead of silently ignored.
    #[serde(default)]
    decision: Option<String>,
}

impl InvestigationTool {
    pub fn for_registry(registry: &Registry) -> Self {
        Self {
            tools: Arc::downgrade(&registry.tools),
            skills: Arc::downgrade(&registry.skills),
            compaction: Arc::downgrade(&registry.compaction),
        }
    }

    fn phase_remaining(
        &self,
        guard: &runtime::SessionGuard,
        ctx: &ToolContext,
    ) -> Result<std::time::Duration> {
        let state =
            runtime::read(&ctx.session_id)?.ok_or_else(|| anyhow::anyhow!("missing engagement"))?;
        let phase = runtime::hunt_phase(&ctx.session_id)?.phase();
        let elapsed = state
            .phase_started_at
            .map(|at| {
                chrono::Utc::now()
                    .signed_duration_since(at)
                    .num_seconds()
                    .max(0) as u64
            })
            .unwrap_or(u64::MAX);
        let remaining = phase
            .time_cap_seconds(guard.time_budget_seconds)
            .saturating_sub(elapsed);
        ensure!(
            remaining > 0,
            "phase time cap reached; session measurement is invalid"
        );
        Ok(std::time::Duration::from_secs(remaining))
    }

    async fn check_session(
        &self,
        guard: &runtime::SessionGuard,
        ctx: &ToolContext,
        id: &str,
        allow_refresh: bool,
    ) -> Result<()> {
        guard.validate()?;
        for pass in 0..2 {
            let registry = self.registry()?;
            let mut canary_input = guard.canary.input.clone();
            canary_input["headers"] = json!(normalized_headers(&canary_input["headers"]));
            let session = canary_input["session"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if let Some(state) = runtime::read(&ctx.session_id)?
                && let Some(headers) = state.session_headers.get(&session)
            {
                let mut merged = normalized_headers(&canary_input["headers"]);
                for (name, value) in headers {
                    merged.insert(name.clone(), json!(value));
                }
                canary_input["headers"] = json!(merged);
            }
            let output = tokio::time::timeout(
                self.phase_remaining(guard, ctx)?,
                Box::pin(registry.execute(
                    "httpflow",
                    canary_input,
                    ctx.for_subcall(format!("{id}:canary:{pass}")),
                )),
            )
            .await
            .map_err(|_| anyhow::anyhow!("phase deadline elapsed during canary"))??;
            let exchange = crate::alphacode_security_core::HttpExchange::parse_http_transcript(
                "httpflow",
                &guard.canary.input,
                &output.output,
            );
            let expected_identity = guard.provision.identities.iter().find(|identity| {
                guard.canary.input["session"].as_str() == Some(identity.session_reference.as_str())
            });
            if exchange.as_ref().is_some_and(|e| {
                let identity_matches = e
                    .response_body
                    .as_ref()
                    .and_then(|body| serde_json::from_str::<Value>(body).ok())
                    .and_then(|body| body.pointer(&guard.identity_pointer).cloned())
                    .is_some_and(|identity| {
                        expected_identity.is_some_and(|expected| match &identity {
                            Value::String(id) => id == &expected.identity_id,
                            Value::Number(id) => expected
                                .identity_id
                                .parse::<serde_json::Number>()
                                .is_ok_and(|value| *id == value),
                            _ => false,
                        })
                    });
                identity_matches
                    && e.status == guard.expected_status
                    && e.response_body
                        .as_ref()
                        .is_some_and(|body| body.contains(&guard.body_contains))
            }) {
                return Ok(());
            }
            if allow_refresh
                && pass == 0
                && let Some(refresh) = &guard.refresh
            {
                let mut refresh_input = refresh.input.clone();
                if let Some(totp) = &guard.totp {
                    let unix = chrono::Utc::now()
                        .timestamp()
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("clock predates Unix epoch"))?;
                    let code = totp.code(unix).map_err(anyhow::Error::msg)?;
                    refresh_input["body"] = json!(
                        refresh_input["body"]
                            .as_str()
                            .unwrap_or("")
                            .replace("{{TOTP}}", &code)
                    );
                }
                let refreshed = tokio::time::timeout(
                    self.phase_remaining(guard, ctx)?,
                    Box::pin(registry.execute(
                        "httpflow",
                        refresh_input,
                        ctx.for_subcall(format!("{id}:refresh")),
                    )),
                )
                .await
                .map_err(|_| {
                    anyhow::anyhow!("phase deadline elapsed during refresh; reconcile outcome")
                })??;
                if let Some(pointer) = &guard.refresh_token_pointer {
                    let exchange =
                        crate::alphacode_security_core::HttpExchange::parse_http_transcript(
                            "httpflow",
                            &refresh.input,
                            &refreshed.output,
                        )
                        .ok_or_else(|| {
                            anyhow::anyhow!("refresh did not return a typed HTTP exchange")
                        })?;
                    ensure!(
                        (200..300).contains(&exchange.status),
                        "refresh endpoint rejected login"
                    );
                    let body: Value =
                        serde_json::from_str(exchange.response_body.as_deref().unwrap_or(""))?;
                    let token = body
                        .pointer(pointer)
                        .and_then(Value::as_str)
                        .filter(|token| !token.is_empty())
                        .ok_or_else(|| {
                            anyhow::anyhow!("refresh response has no token at configured pointer")
                        })?;
                    let header = guard
                        .refresh_token_header
                        .as_deref()
                        .unwrap_or("authorization")
                        .to_ascii_lowercase();
                    let value = format!("{}{token}", guard.refresh_token_prefix);
                    runtime::update(&ctx.session_id, |state| {
                        state
                            .session_headers
                            .entry(session.clone())
                            .or_default()
                            .insert(header, value);
                        Ok(())
                    })?;
                }
            } else {
                break;
            }
        }
        anyhow::bail!(
            "INVALID measurement: session canary failed; reconcile fixtures before probing"
        )
    }

    fn registry(&self) -> Result<Registry> {
        Ok(Registry {
            tools: self
                .tools
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("registry closed"))?,
            skills: self
                .skills
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("skill registry closed"))?,
            compaction: self
                .compaction
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("context manager closed"))?,
        })
    }
}

/// Canonical vulnerability classes accepted by `VulnerabilityClass`.
fn vuln_class_schema() -> Value {
    json!({
        "description": "Canonical snake_case class. Anything else must be {\"custom\": \"name\"}.",
        "oneOf": [
            {"type": "string", "enum": [
                "sql_injection", "nosql_injection", "command_injection", "ldap_injection",
                "xss", "dom_xss", "xxe", "ssti", "authentication_bypass", "session_fixation",
                "weak_password_policy", "mfa_bypass", "idor_bola", "bfla", "privilege_escalation",
                "cross_tenant_access", "business_logic_flaw", "race_condition",
                "payment_manipulation", "workflow_bypass", "sensitive_data_exposure",
                "information_disclosure", "misconfiguration", "insecure_deserialization",
                "open_redirect", "csrf", "cors_misconfiguration", "clickjacking", "ssrf",
                "file_upload", "path_traversal", "lfi", "cryptographic_weakness",
                "insecure_storage", "prototype_pollution", "graphql_injection", "jwt_attack",
                "websocket_hijacking", "subdomain_takeover", "cache_poisoning",
                "http_request_smuggling", "oauth_misconfiguration", "saml_injection",
                "ldap_injection_advanced", "template_injection", "esi_injection",
                "http_response_splitting", "session_race_condition", "mass_assignment",
                "insecure_direct_object_reference", "server_side_request_forgery",
                "client_side_request_forgery", "dom_clobbering", "post_message_vulnerability",
                "web_cache_deception", "host_header_injection", "password_reset_poisoning",
                "email_header_injection", "unicode_normalization", "buffer_overflow",
                "integer_overflow", "format_string", "use_after_free", "double_free",
                "race_condition_file", "symlink_attack", "hardcoded_credentials",
                "weak_cryptography", "insufficient_logging", "excessive_data_exposure",
                "improper_input_validation", "missing_authorization", "broken_access_control",
                "security_misconfiguration", "vulnerable_components", "insufficient_monitoring",
                "api_abuse", "rate_limit_bypass", "pagination_abuse", "filter_bypass",
                "encoding_bypass", "waf_bypass"
            ]},
            {
                "type": "object",
                "required": ["custom"],
                "properties": {"custom": {"type": "string"}}
            }
        ]
    })
}

fn finding_schema() -> Value {
    json!({
        "type": "object",
        "description": format!(
            "finalize_finding: complete Finding tied to a proof-checked lead. \
             Seven validation gates and class-proof apply. {} \
             Installed scope rejects out-of-scope endpoints; absent policy records scope-unverified.",
            crate::alphacode_security_core::class_proof::PROOF_GATE_RULE
        ),
        "required": ["id", "stage", "title", "vuln_class", "target"],
        "properties": {
            "id": {"type": "string"},
            "stage": {"type": "string", "enum": [
                "observation", "hypothesis", "candidate", "reproduction", "validation",
                "impact_confirmation", "duplicate_analysis", "program_check",
                "confirmed_finding", "report", "blocked", "rejected"
            ]},
            "title": {"type": "string"},
            "vuln_class": vuln_class_schema(),
            "target": {"type": "string"},
            "method": {"type": ["string", "null"]},
            "endpoint": {"type": ["string", "null"]},
            "parameter": {"type": ["string", "null"]},
            "severity": {"type": "string", "enum": ["info", "low", "medium", "high", "critical"]},
            "confidence": {"type": "string", "enum": ["low", "medium", "high", "certain"], "description":"Descriptive input only. finalize_finding replaces it with the validation and adversarial-review result; do not self-certify evidence."},
            "auth_context": {"type": "string", "description": "Who the request spoke as; defaults to `unknown`."},
            "boundary_violations": {"type": "array", "items": {
                "type": "object",
                "required": ["boundary_type", "description", "evidence"],
                "properties": {
                    "boundary_type": {"type": "string"},
                    "description": {"type": "string"},
                    "evidence": {"type": "string"}
                }
            }},
            "impact": {"type": "object", "properties": {
                "confidentiality": {"type": ["string", "null"]},
                "integrity": {"type": ["string", "null"]},
                "availability": {"type": ["string", "null"]},
                "business_impact": {"type": ["string", "null"]},
                "affected_users": {"type": ["string", "null"]},
                "data_sensitivity": {"type": ["string", "null"]}
            }},
            "reproduction": {"type": "object", "required": [
                "preconditions", "steps", "expected_behavior", "actual_behavior", "success_indicator"
            ], "properties": {
                "preconditions": {"type": "array", "items": {"type": "string"}},
                "steps": {"type": "array", "items": {"type": "string"}},
                "expected_behavior": {"type": "string"},
                "actual_behavior": {"type": "string"},
                "success_indicator": {"type": "string"}
            }},
            "related_findings": {"type": "array", "items": {"type": "string"}},
            "tags": {"type": "array", "items": {"type": "string"}},
            "notes": {"type": "array", "items": {"type": "string"}},
            "discovered_by": {"type": ["string", "null"]},
            "stage_history": {"type": "array", "items": {"type": "object"}},
            "duplicate_status": {"type": "object"},
            "scope_status": {"type": "object"},
            "proof": proof_schema(),
            "terminal_reason": {"type": ["string", "null"]}
        }
    })
}

fn proof_schema() -> Value {
    json!({
        "type": "object",
        "description": "ProofObject referencing exchanges captured by this engagement; assertions alone cannot pass.",
        "required": ["finding_id", "expected_behavior", "observed_behavior"],
        "properties": {
            "finding_id": {"type": "string"},
            "expected_behavior": {"type": "string"},
            "observed_behavior": {"type": "string"},
            "reproduction": {"type": "array", "items": {
                "type": "object",
                "required": ["action", "expected_observation"],
                "properties": {
                    "action": {"type": "string"},
                    "expected_observation": {"type": "string"},
                    "tool": {"type": ["string", "null"]}
                }
            }},
            "test_exchange": {"type": "object", "description": "HttpExchange captured by this engagement."},
            "baseline": {"type": "object", "description": "BaselineComparison: label, baseline and treatment exchanges, difference."},
            "effect": {"type": "object", "description": "ProofEffect: json_field, header, or body_marker."}
        }
    })
}

fn root_schema() -> Value {
    json!({
        "type": "object",
        "description": "DedupCandidate; finding_id must be a proof-checked lead ID.",
        "required": ["finding_id", "root_cause", "vuln_class", "title"],
        "properties": {
            "finding_id": {"type": "string"},
            "root_cause": {
                "type": "object",
                "required": ["invariant", "boundary", "operation", "code_path"],
                "properties": {
                    "invariant": {"type": "string", "enum": [
                        "object_ownership", "role_privilege", "tenant_isolation", "authentication",
                        "code_execution", "injection_resistance", "confidentiality_boundary",
                        "integrity_boundary", "availability", "information_disclosure",
                        "session_integrity", "other"
                    ]},
                    "boundary": {"type": "string", "description": "Boundary crossed, e.g. tenant, user, admin."},
                    "operation": {
                        "description": "read, write, delete, or {\"named\": \"export\"} for a specific sub-operation.",
                        "oneOf": [
                            {"type": "string", "enum": ["read", "write", "delete"]},
                            {"type": "object", "required": ["named"], "properties": {"named": {"type": "string"}}}
                        ]
                    },
                    "code_path": {"type": "string"}
                }
            },
            "vuln_class": vuln_class_schema(),
            "title": {"type": "string"},
            "endpoint": {"type": ["string", "null"]},
            "code_path_shared_confirmed": {"type": "boolean", "description": "Defaults to false; merge is refused while unconfirmed."}
        }
    })
}

fn edge_schema() -> Value {
    json!({
        "type": "object",
        "description": "chain: VerifiedTransition with distinct validated endpoints, independent proof and evidence receipts",
        "required": ["from", "to", "prerequisite", "capability", "evidence", "verified_at"],
        "properties": {
            "from": {"type": "string"},
            "to": {"type": "string"},
            "prerequisite": {"type": "string"},
            "capability": {"type": "string"},
            "evidence": {"type": "array", "items": {"type": "string"}},
            "verified_at": {"type": "string"}
        }
    })
}

/// Strictly required top-level keys of a serialized `Finding`.
///
/// Kept next to [`finding_template`] so the hint, the template and the
/// struct's own `required` schema cannot drift apart: the template is
/// round-tripped through serde in a unit test, which fails the moment a
/// new non-defaulted field is added to `Finding` without teaching the
/// template about it.
const REQUIRED_FINDING_FIELDS: &[&str] = &["id", "stage", "title", "vuln_class", "target"];

/// Parse a model-supplied class name into the canonical enum.
///
/// Unknown names stay explicit (`Custom`) instead of silently becoming
/// a different class: the class decides which proof artifact the
/// class-proof gate demands, so guessing here would demand the wrong
/// evidence.
fn vulnerability_class_from(name: &str) -> crate::alphacode_security_core::VulnerabilityClass {
    use crate::alphacode_security_core::VulnerabilityClass;
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return VulnerabilityClass::Custom("unspecified".to_string());
    }
    let normalized = trimmed.to_ascii_lowercase().replace([' ', '-'], "_");
    serde_json::from_value::<VulnerabilityClass>(Value::String(normalized.clone()))
        .unwrap_or(VulnerabilityClass::Custom(normalized))
}

/// A complete, serde-valid `Finding` skeleton.
///
/// Every field is present with a usable placeholder, so a caller never
/// has to discover the shape one "missing field" error at a time. When
/// `lead` is supplied the identity-bearing fields (`id`, `target`,
/// `endpoint`) are already bound to the proof-checked lead, which is
/// what `finalize_finding` requires them to match.
fn finding_template(
    lead: Option<&InvestigationLead>,
    class_name: &str,
    parameter: Option<&str>,
) -> crate::alphacode_security_core::Finding {
    use crate::alphacode_security_core::{
        BoundaryViolation, Confidence, Finding, FindingStage, ImpactDescription, ReproductionSteps,
        Severity, StageTransition,
    };
    let class = vulnerability_class_from(class_name);
    let (id, target, endpoint) = match lead {
        Some(lead) => (
            lead.id.clone(),
            lead.asset.clone(),
            Some(lead.asset.clone()),
        ),
        None => (
            "<lead_id from propose>".to_string(),
            "<asset or endpoint URL>".to_string(),
            Some("<asset or endpoint URL>".to_string()),
        ),
    };
    let mut finding = Finding::new(
        id,
        format!("<one-line {} claim>", class.as_str()),
        class,
        target,
    );
    let now = chrono::Utc::now().to_rfc3339();
    finding.stage = FindingStage::Validation;
    finding.stage_history = vec![StageTransition {
        from: None,
        to: FindingStage::Validation,
        timestamp: now,
        reason: "canonical finding template".to_string(),
    }];
    finding.method = Some("GET".to_string());
    finding.endpoint = endpoint;
    finding.parameter = Some(
        parameter
            .map(str::to_string)
            .unwrap_or_else(|| "<parameter, or null>".to_string()),
    );
    finding.severity = Severity::High;
    finding.confidence = Confidence::Low;
    finding.auth_context = "<who the request spoke as>".to_string();
    finding.boundary_violations = vec![BoundaryViolation {
        boundary_type: "<object_ownership | tenant | role | ...>".to_string(),
        description: "<which security boundary was crossed>".to_string(),
        evidence: "<receipt id or proof exchange>".to_string(),
    }];
    finding.impact = Some(ImpactDescription {
        confidentiality: Some("<what was disclosed>".to_string()),
        integrity: None,
        availability: None,
        business_impact: Some("<why it matters>".to_string()),
        affected_users: Some("<who is affected>".to_string()),
        data_sensitivity: Some("<public | internal | pii | secret>".to_string()),
    });
    finding.reproduction = Some(ReproductionSteps {
        preconditions: vec!["<owned fixture or named httpflow session>".to_string()],
        steps: vec![
            "<first request>".to_string(),
            "<second request that should be denied>".to_string(),
        ],
        expected_behavior: "<what a secure system does>".to_string(),
        actual_behavior: "<what was observed>".to_string(),
        success_indicator: "<the discriminating marker>".to_string(),
    });
    finding.discovered_by = Some("alphacode".to_string());
    finding.tags = Vec::new(); // class proof derives from recorded evidence, not tags
    finding
}

/// Full-shape explanation for a `finding` that failed to deserialize.
///
/// Serde names exactly one defect per attempt, so a caller that only sees
/// the serde error needs seven more calls to learn the shape. This prints
/// the complete template (valid by construction) alongside the required
/// keys and the fields that have defaults.
fn finding_shape_hint(lead: Option<&InvestigationLead>) -> String {
    let template = finding_template(lead, "security_misconfiguration", None);
    let rendered = serde_json::to_string_pretty(&template)
        .unwrap_or_else(|_| "{\"id\":\"...\",\"stage\":\"validation\"}".to_string());
    let lead_note = lead
        .map(|lead| {
            format!(
                "\nThis lead is `{}` on `{}`: `id` must equal the lead id and `endpoint` must equal its asset.",
                lead.id, lead.asset
            )
        })
        .unwrap_or_default();
    format!(
        "The `finding` object is a struct-of-structs, not free-form prose. Required top-level \
         fields: {}. Fields with defaults may be omitted: severity, confidence, auth_context, \
         boundary_violations, related_findings, tags, notes, proof, terminal_reason. Optional but \
         shaped: method/endpoint/parameter (string or null), impact (object or null), reproduction \
         (object or null), discovered_by (string or null), stage_history (array), \
         duplicate_status/scope_status (object or null). `finalize_finding` overwrites `proof` \
         with the recorded proof of the lead, so `proof` may be omitted.{lead_note}\n\n\
         Canonical template (replace every <...> placeholder):\n{rendered}\n\n\
         Call `investigation` action=\"finding_template\" with lead_id=\"...\" to get this bound \
         to a real lead.",
        REQUIRED_FINDING_FIELDS.join(", ")
    )
}

/// Receipts that best explain an unknown `evidence_id`.
///
/// Preference order: receipts belonging to the named lead, then receipts
/// whose id shares a prefix with what was supplied, then the most
/// recently completed receipts. Bounded, because the full ledger can be
/// thousands of entries.
fn closest_receipts(
    calls: &std::collections::BTreeMap<String, runtime::CallReceipt>,
    evidence_id: &str,
    lead_id: &str,
    limit: usize,
) -> Vec<String> {
    let lead_suffix = format!(":{lead_id}:experiment");
    let mut scored: Vec<(u8, Option<&String>, &String)> = calls
        .iter()
        .map(|(id, receipt)| {
            let same_lead = !lead_id.is_empty() && id.ends_with(&lead_suffix);
            let shares = !evidence_id.is_empty()
                && (id.contains(evidence_id) || evidence_id.contains(id.as_str()));
            let score = u8::from(same_lead) * 2 + u8::from(shares);
            (score, receipt.completed_at.as_ref(), id)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(b.2))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, id)| id.clone())
        .collect()
}

/// Human-readable receipt suggestions for a refused evidence id.
fn receipt_listing(
    calls: &std::collections::BTreeMap<String, runtime::CallReceipt>,
    invalid_measurements: &std::collections::BTreeSet<String>,
    evidence_id: &str,
    lead_id: &str,
) -> String {
    let candidates = closest_receipts(calls, evidence_id, lead_id, 8);
    if candidates.is_empty() {
        "No live receipt is recorded in this engagement. Run `action=receipts` to inspect the bounded archive for exact IDs; archived receipts may explain the reference but cannot be attached from the live ledger.".to_string()
    } else {
        format!(
            "Closest recorded receipts:\n{}",
            candidates
                .iter()
                .map(|id| {
                    let receipt = &calls[id];
                    let usable = receipt.finished
                        && !receipt.failed
                        && !invalid_measurements.contains(id);
                    format!(
                        "  - {id} [finished={}, failed={}, invalid={}, usable_as_evidence={usable}]",
                        receipt.finished,
                        receipt.failed,
                        invalid_measurements.contains(id),
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

/// Look up only the exact runtime ID. Labels are never accepted as evidence
/// outside `attach`'s single-unambiguous-receipt recovery path.
fn require_call_receipt(
    state: &EngagementRuntime,
    session: &str,
    requested_id: &str,
    lead_id: &str,
    purpose: &str,
) -> Result<runtime::CallReceipt> {
    if let Some(receipt) = state.calls.get(requested_id) {
        return Ok(receipt.clone());
    }
    if let Some(receipt) = archived_attached_receipt(state, requested_id)? {
        return Ok(receipt);
    }
    if runtime::archived_receipt_exists(session, requested_id)? {
        anyhow::bail!(
            "receipt `{requested_id}` for {purpose} was archived and is no longer in the live ledger. Use a currently listed usable receipt or retain the archived transcript with the report. {}",
            receipt_listing(
                &state.calls,
                &state.invalid_measurements,
                requested_id,
                lead_id
            )
        );
    }
    let label_hint = if !requested_id.contains(':') {
        " The supplied value looks like a task, phase, or lead label, not a runtime receipt ID."
    } else {
        ""
    };
    anyhow::bail!(
        "unknown tool receipt `{requested_id}` for {purpose}.{label_hint} Copy the exact `receipt_id` from `execute` or `action=receipts`; keep `lead_id` separate. {}",
        receipt_listing(
            &state.calls,
            &state.invalid_measurements,
            requested_id,
            lead_id
        )
    )
}

/// Recover the receipt payload captured at attach time after its live entry
/// has been drained. The artifact must still match the immutable evidence
/// ledger hash, evidence key, and (when retained) archived runtime record.
fn archived_attached_receipt(
    state: &EngagementRuntime,
    requested_id: &str,
) -> Result<Option<runtime::CallReceipt>> {
    let Some(evidence) = state.research.investigation.evidence(requested_id) else {
        return Ok(None);
    };
    if evidence.id != requested_id {
        return Ok(None);
    }
    let artifact = PathBuf::from(&evidence.artifact);
    let bytes = match std::fs::read(&artifact) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!(
                "attached receipt artifact for `{requested_id}` is missing; evidence cannot be resumed"
            )
        }
        Err(error) => return Err(error.into()),
    };
    let digest = hex::encode(sha2::Sha256::digest(&bytes));
    anyhow::ensure!(
        digest.eq_ignore_ascii_case(&evidence.sha256),
        "attached receipt artifact for `{requested_id}` failed its SHA-256 integrity check"
    );
    let receipt: runtime::CallReceipt = serde_json::from_slice(&bytes)?;
    let session = state.research.session_id.as_str();
    let archived_id = runtime::archived_receipt(session, requested_id)?;
    let archive_matches = match archived_id {
        Some(original) => serde_json::to_vec(&original)? == serde_json::to_vec(&receipt)?,
        None => true,
    };
    anyhow::ensure!(
        archive_matches,
        "attached receipt artifact for `{requested_id}` does not match the archived runtime record"
    );
    Ok(Some(receipt))
}

/// Resolve a mislabeled evidence reference only when the named lead has one
/// unambiguous, completed, valid experiment receipt. The selected evidence
/// remains the runtime receipt ID; lead and phase labels are never recorded as
/// evidence. Multiple candidates still require the model to choose explicitly.
fn resolve_attach_receipt(
    state: &EngagementRuntime,
    session: &str,
    requested_id: &str,
    lead_id: &str,
) -> Result<(String, bool)> {
    if state.calls.contains_key(requested_id) {
        return Ok((requested_id.to_string(), false));
    }
    if runtime::archived_receipt_exists(session, requested_id)? {
        anyhow::bail!(
            "receipt `{requested_id}` was archived after the retention limit and cannot be attached from the live ledger. Use a currently listed usable receipt or retain the archived transcript with the report. {}",
            receipt_listing(
                &state.calls,
                &state.invalid_measurements,
                requested_id,
                lead_id
            )
        );
    }

    let lead_exists = state.research.investigation.leads().contains_key(lead_id);
    let suffix = format!(":{lead_id}:experiment");
    let mut candidates = state
        .calls
        .iter()
        .filter(|(id, receipt)| {
            lead_exists
                && id.ends_with(&suffix)
                && receipt.finished
                && !receipt.failed
                && !state.invalid_measurements.contains(*id)
        })
        .map(|(id, _)| id.as_str());

    let Some(only) = candidates.next() else {
        let label_hint = if !requested_id.contains(':') {
            " The supplied value has no runtime receipt namespace and looks like a task, phase, or lead label."
        } else {
            ""
        };
        anyhow::bail!(
            "unknown or unusable tool receipt `{requested_id}`.{label_hint} Use the exact `receipt_id` from `execute` or `action=receipts`; keep `lead_id` separate. {}",
            receipt_listing(
                &state.calls,
                &state.invalid_measurements,
                requested_id,
                lead_id
            )
        );
    };
    if candidates.next().is_none() {
        return Ok((only.to_string(), true));
    }

    anyhow::bail!(
        "`{requested_id}` is not a runtime receipt, and lead `{lead_id}` has multiple usable receipts. Choose one exact `receipt_id` from `action=receipts`; no evidence was attached. {}",
        receipt_listing(
            &state.calls,
            &state.invalid_measurements,
            requested_id,
            lead_id
        )
    )
}

/// Recover a mislabeled retest reference only when there is one completed,
/// usable experiment for the lead that is not already part of its proof.
/// Retests need a *new* observation, so the attach resolver's broader set is
/// not safe here.
fn resolve_retest_receipt(
    state: &EngagementRuntime,
    session: &str,
    requested_id: &str,
    lead_id: &str,
) -> Result<(String, bool)> {
    if state.calls.contains_key(requested_id) {
        return Ok((requested_id.to_string(), false));
    }
    if runtime::archived_receipt_exists(session, requested_id)? {
        anyhow::bail!(
            "retest receipt `{requested_id}` is archived and cannot be inspected as a live fix observation. Use a live receipt listed by `action=receipts`. {}",
            receipt_listing(
                &state.calls,
                &state.invalid_measurements,
                requested_id,
                lead_id
            )
        );
    }

    let lead = state
        .research
        .investigation
        .leads()
        .get(lead_id)
        .ok_or_else(|| anyhow::anyhow!("unknown lead `{lead_id}`: use the exact lead_id returned by action=propose/status/next (copy it verbatim; do not invent or shorten IDs)"))?;
    let suffix = format!(":{lead_id}:experiment");
    let mut candidates = state
        .calls
        .iter()
        .filter(|(id, receipt)| {
            id.ends_with(&suffix)
                && receipt.finished
                && !receipt.failed
                && !state.invalid_measurements.contains(*id)
                && !lead.supporting.contains(id.as_str())
                && !lead.contradicting.contains(id.as_str())
        })
        .map(|(id, _)| id.as_str());

    let Some(only) = candidates.next() else {
        anyhow::bail!(
            "unknown or unusable retest receipt `{requested_id}`; no new usable experiment receipt is available for lead `{lead_id}`. Copy an exact `receipt_id` from `action=receipts`. {}",
            receipt_listing(
                &state.calls,
                &state.invalid_measurements,
                requested_id,
                lead_id
            )
        );
    };
    if candidates.next().is_none() {
        return Ok((only.to_string(), true));
    }

    anyhow::bail!(
        "`{requested_id}` is not a runtime receipt, and lead `{lead_id}` has multiple usable new experiment receipts. Choose one exact `receipt_id` from `action=receipts`; no retest was recorded. {}",
        receipt_listing(
            &state.calls,
            &state.invalid_measurements,
            requested_id,
            lead_id
        )
    )
}

#[async_trait]
impl Tool for InvestigationTool {
    fn name(&self) -> &str {
        "investigation"
    }
    fn description(&self) -> &str {
        "Track security hypotheses and evidence; this tool does not grant authorization. Flow: start, \
         propose, plan, next, execute, attach/record_attempt, reassess/verify, retest, export. `verify` \
         is the proof gate for validation; rejection needs contradicting evidence. Blocked/paused/ \
         inconclusive leads can reopen with a reason; validated/rejected leads need fresh evidence. \
         Use exact lead IDs and real receipt IDs. Reclassify misattached evidence. `finalize_finding` \
         requires a passed verify. A finding without its class's required proof artifact \
         is an observation, not a finding: class proof is derived from the recorded \
         baseline/treatment pair and hashed evidence artifacts (HAR/callback/screenshot); \
         a proof_artifact tag alone does not count. \
         Program selection: fetch the platform directory, then action=ingest_directory \
         (platform + directory JSON) commits the scored shortlist, picks #1, queues the \
         rest, and prefetches the pick's published scope. \
         Plans use one direct tool plus expected behavior and steps/experiment. \
         Active dispatch requires installed scope, which the runtime installs from the operator instruction/program policy — never ask the operator for commands or tokens."
    }
    fn parameters_schema(&self) -> Value {
        json!({"type":"object","required":["action"],"properties":{
            "intent":super::intent_schema_property(),
            "action":{"type":"string","description":"Workflow actions include start, propose, plan, execute, verify, status, export, and ingest_directory (commit a fetched program directory: platform + directory JSON; scores the shortlist, picks #1, queues the rest, prefetches the pick's published scope; installs no scope by itself). `request_scope` records the internal scope-recovery state; `coverage` plans asset/class cells; `request_operator_decision` asks for approval; `submission_report` writes the watermarked report.","enum":["start","authorize","scope","request_scope","coverage","request_operator_decision","submission_report","ingest_directory","status","audit","configure_session","hunt_status","rank","hunt_artifact","hunt_advance","finalize_finding","block_finding","reject_finding","chain","classify_control","propose","plan","prioritize","next","execute","receipts","attach","record_attempt","reassess","resolve_reassessment","transition","reopen","reclassify","verify","group_root","retest","finding_template","export"]},
            "engagement_token":{"type":"string","description":"authorize (legacy operator channel): matches an already-installed grant; it cannot create or widen one. Scope normally installs from the operator instruction/program policy; never ask the operator to mint or paste a token."},
            "rate":{"type":"integer","minimum":1,"description":"request_scope: proposed max requests/second (default 5). Program policy and the installed grant decide."},
            "concurrency":{"type":"integer","minimum":1,"description":"request_scope: proposed max concurrent requests (default 4)."},
            "decision":{"type":"string","description":"Operator-only and never accepted from tool input: the submission decision (approved/rejected) is recorded by the operator out of band. Use action=request_operator_decision to ask; action=submission_report for the watermarked report."},
            "finding":finding_schema(),
            "edge":edge_schema(),
            "artifact_name":{"type":"string","description":"hunt_artifact: declared exit artifact for the current phase"},
            "artifact":{"description":"JSON value or Markdown text for hunt_artifact"},
            "outcome":{"type":"string","enum":["control_works","control_bypassed","finding","invalid","observation"]},
            "session_guard":{"type":"object","description":"configure_session: two owned fixtures, read-only httpflow canary with a named owned session, expected_status, body_contains, identity_pointer (JSON pointer for account id), optional httpflow cookie-session refresh. Never use setup/rotate/reset as refresh."},
            "objective":{"type":"string","description":"start: engagement objective."},
            "platform":{"type":"string","description":"ingest_directory: platform whose program directory is committed (e.g. hackerone, yeswehack)."},
            "directory":{"description":"ingest_directory: the fetched program-directory JSON document (object/array, or raw JSON text). Directory data only ranks programs; it installs no scope — scope comes from the operator instruction/program policy."},
            "lead_id":{"type":"string","description":"Exact lead/hypothesis id returned by propose/status/next (copy it verbatim). Never invent or shorten IDs. Not the same as evidence_id/receipt_id."},
            "asset":{"type":"string","description":"propose/scope: discovered in-scope asset locator. Use a full URL (https://host/path) or a hostname already known to the engagement. Must be a valid asset; do not pass placeholders."},
            "in_scope":{"type":"array","items":{"type":"string"},"description":"Assets to record for this engagement. This never installs or widens scope: it is accepted only when the session already has an installed engagement scope, and the installed policy alone decides what is authorized."},
            "out_of_scope":{"type":"array","items":{"type":"string"}},
            "category":{"type":"string","description":"propose: vulnerability/control category (e.g. idor, authz, sqli, ssrf, xss, csrf, race, misconfig)."},
            "claim":{"type":"string","description":"propose: concrete falsifiable hypothesis/claim to test (what might be wrong and where)."},
            "expected":{"type":"string","description":"Action=plan: secure behavior expected for this lead. Required when no structured experiment is supplied. With experiment, defaults to experiment.expected_secure_behavior; if both are non-empty they must match exactly."},
            "steps":{"type":"array","items":{"type":"string"},"description":"Action=plan: verification steps. Required without experiment; with experiment, omitted steps are derived from its controls and success oracle."},"tool":{"type":"string","description":"Action=plan: required. Use the exact lead_id returned by action=propose. The one direct tool this plan will execute, by registry name (e.g. http, httpflow, browser, bash; http is the wire-level tool with full response headers). investigation, batch, bg, and swarm are orchestration and are rejected."},"input":{"type":"object"},
            "evidence_id":{"type":"string","description":"For attach, record_attempt, classify_control and retest, use receipt_id from execute or receipts, never task or phase labels. attach/classify_control recover unknown IDs only with one usable lead receipt; retest needs one new receipt beyond proof. Choose explicitly when several exist. record_attempt needs an attached receipt. verify ignores this field."},
            "offset":{"type":"integer","minimum":0,"description":"receipts only: zero-based page offset."},
            "limit":{"type":"integer","minimum":1,"maximum":100,"description":"receipts only: page size, maximum 100 (default 50)."},
            "vuln_class":{"type":"string","description":"finding_template: canonical class for the template (defaults to the lead's category)."},
            "parameter":{"type":"string","description":"finding_template: parameter to put in the template."},
            "supports":{"type":"boolean"},"reason":{"type":"string"},
            "status":{"type":"string","enum":["hypothesized","investigating","blocked","rejected","inconclusive","paused","supported"]},
            "proof":proof_schema(),
            "root":root_schema(),
            "max_cost":{"type":"integer","minimum":0,"description":"Optional next-selection utility-cost ceiling; does not alter authorization or engagement budgets."},
            "max_risk":{"type":"integer","minimum":0,"description":"Optional next-selection risk ceiling."},
            "priority":{"type":"object","description":"Action=prioritize: relative planning estimates only, never evidence confidence or authorization.","required":["information_gain","impact_potential","cost","risk"],"properties":{
                "information_gain":{"type":"integer","minimum":0,"maximum":10000},"impact_potential":{"type":"integer","minimum":0,"maximum":10000},
                "cost":{"type":"integer","minimum":0,"maximum":10000},"risk":{"type":"integer","minimum":0,"maximum":10000}
            }},
            "experiment":{"type":"object","description":"Optional structured plan on action=plan. Records controls and caps actual planned dispatches before execution. Its expected_secure_behavior supplies expected when expected is omitted.","required":["expected_secure_behavior","positive_control","negative_control","success_oracle","reopen_condition","request","attempt_budget"],"properties":{
                "expected_secure_behavior":{"type":"string"},"positive_control":{"type":"string"},"negative_control":{"type":"string"},"success_oracle":{"type":"string"},"reopen_condition":{"type":"string"},
                "attempt_budget":{"type":"integer","minimum":1,"maximum":254,"description":"Plan-local dispatch cap. Deep IDOR/SSRF/race matrices legitimately need 100+ attempts; the core ceiling is 254."},
                "request":{"type":"object","required":["method","workflow_state","dimension"],"properties":{
                    "method":{"type":"string"},"actor_label":{"type":["string","null"]},"object_owner_label":{"type":["string","null"]},"workflow_state":{"type":"string"},
                    "dimension":{"type":"string","description":"Test dimension such as identity, ownership, tenant, method, api_version, workflow_state, content_type, or cache. Other descriptive dimension labels are also accepted."}
                }}
            }},
            "attempt":{"type":"object","description":"Action=record_attempt: interpretation of a completed experiment, not independent proof. Evidence IDs must already be attached from real completed receipts.","required":["id","request_fingerprint","outcome","observation","evidence_ids","at"],"properties":{
                "id":{"type":"string"},"request_fingerprint":{"type":"string","description":"SHA-256 of the redacted request capture; does not authenticate supplied interpretations."},
                "outcome":{"type":"string","enum":["supports","contradicts","inconclusive","blocked","paused"]},"observation":{"type":"string"},
                "evidence_ids":{"type":"array","items":{"type":"string"}},"negative_cause":{"type":["string","null"],"enum":["expected_behavior","control_not_reached","authentication_unavailable","rate_limited","tool_failure","cache_or_routing","other",null]},
                "positive_control_evidence":{"type":["string","null"],"description":"Exact receipt_id from a successful investigation execute positive control showing the tested path was reachable. Attach the receipt first; labels and notes are not IDs. For outcome=contradicts, missing controls or 404, expired-session, and WAF results are inconclusive, not proof. Record the cause."},
                "at":{"type":"string"}
            }},
            "reviewed_attempts":{"type":"array","items":{"type":"string"}},
            "cause":{"type":"string","enum":["expected_behavior","control_not_reached","authentication_unavailable","rate_limited","tool_failure","cache_or_routing","other"]},
            "disposition":{"type":"string","enum":["continue","new_experiment","pivot","pause","block","close"]}
        }})
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let _guard = HUNT_POOL
            .acquire(Some(&ctx.session_id))
            .await
            .map_err(anyhow::Error::msg)?;
        ensure!(
            input.to_string().len() <= 2 * 1024 * 1024,
            "investigation input too large"
        );
        let mut params: Input = serde_json::from_value(input)?;
        // Action aliases models invent; canonicalize instead of erroring.
        params.action = match params.action.trim().to_ascii_lowercase().as_str() {
            "dispatch" | "run" | "probe" => "execute".to_string(),
            "unblock" | "resume_lead" => "reopen".to_string(),
            "validate" | "proof_check" => "verify".to_string(),
            "finalize" | "report_finding" => "finalize_finding".to_string(),
            "template" => "finding_template".to_string(),
            "scope_request" | "request_authorization" => "request_scope".to_string(),
            "plan_coverage" | "coverage_matrix" => "coverage".to_string(),
            "request_decision" | "operator_decision" => "request_operator_decision".to_string(),
            "report" | "generate_report" => "submission_report".to_string(),
            "ingest_program_directory" | "program_directory" | "commit_shortlist" => {
                "ingest_directory".to_string()
            }
            other => other.to_string(),
        };
        // The submission decision is operator-recorded out of band;
        // a tool call carrying one is refused, not ignored, so the
        // boundary is unmistakable in the transcript.
        ensure!(
            params.decision.is_none(),
            "the operator submission decision cannot be recorded from tool input; \
             request it with action=request_operator_decision and let the operator \
             record approved/rejected out of band"
        );
        if params.action == "start" {
            ensure!(
                !params.objective.trim().is_empty(),
                "start requires objective"
            );
            runtime::ensure_started(&ctx.session_id, &params.objective)?;
            if !params.in_scope.is_empty() || !params.out_of_scope.is_empty() {
                // `in_scope` is model-supplied tool input. Installing a session
                // policy from it let the model authorize its own engagement:
                // `investigation start` with `in_scope: ["0.0.0.0/0"]` turned a
                // session with no authorization into a fail-closed gate that
                // permitted every address, and later prompts then reported an
                // installed scope to the model as fact.
                //
                // Scope is installed only by paths that carry the operator's own
                // instruction (`bugbounty_executor`, which derives it from the
                // target the user passed on the command line) or by restoring a
                // previously authorized engagement. Tool arguments may record
                // what the operator authorized, but can neither create nor
                // widen a policy, and `out_of_scope` is deliberately *not*
                // applied as a narrowing filter here: silently subtracting
                // rules would let the model shrink what the operator granted
                // and then report the result as the engagement's real boundary.
                // An authorization decision never originates in model output.
                let installed = super::scope::session_scope_policy(&ctx.session_id);
                if installed.is_none() {
                    // Record the ask as a structured operator-request
                    // artifact (requested hosts/pacing/exclusions)
                    // instead of dropping it: the operator approves
                    // out of band, the model installs nothing.
                    let state = runtime::read(&ctx.session_id)?;
                    if let Some(state) = &state {
                        let _ = crate::operator_handoff::write_scope_request(
                            &ctx.session_id,
                            state,
                            &params.in_scope,
                            &params.out_of_scope,
                            params.rate,
                            params.concurrency,
                        );
                    }
                    return Ok(ToolOutput::new(serde_json::to_string(
                        &operator_scope_blocked_response_for(
                            state.as_ref(),
                            &params.in_scope,
                            &params.out_of_scope,
                        ),
                    )?));
                }
                // Recording the operator-visible asset list is still useful, and
                // is checked against the installed policy below rather than
                // trusted as policy.
                runtime::update(&ctx.session_id, |state| {
                    state.research.scope = params.in_scope.clone();
                    Ok(())
                })?;
            }
        }
        // `installed_policy` is the operator's declaration, if any;
        // `policy` is the default-substituted value for callers that
        // require a policy struct. The distinction is load-bearing
        // (audit P3): no policy installed records scope-unverified,
        // a policy installed refuses out-of-scope — substituting the
        // default early collapsed the two into one refusal.
        let installed_policy = super::scope::session_scope_policy(&ctx.session_id);
        let policy = installed_policy.clone().unwrap_or_default();
        let response = match params.action.as_str() {
            "start" | "status" | "export" => {
                let mut state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                let mut summary = state.summary();
                if params.action == "export" {
                    state.archived_call_id_hashes =
                        runtime::archived_receipt_hashes(&ctx.session_id)?;
                    let root = runtime::hunt_directory(&ctx.session_id)?;
                    state.coverage.write_gaps(&root.join("gaps.md"))?;
                    crate::alphacode_security_core::research_session::write_private_atomic(
                        &root.join("engagement.json"),
                        &serde_json::to_vec_pretty(&summary)?,
                    )?;
                    // Session-close audit: the same checks as action=audit,
                    // written beside the exported ledger so the operator sees
                    // the integrity state of what was exported, not only the
                    // claims in it.
                    let ledger_repaired = refresh_ledger_best_effort(&ctx.session_id, &state);
                    let ledger = std::fs::read_to_string(root.join("FINDINGS.md")).ok();
                    let effective_policy = installed_policy.as_ref().or(state.policy.as_ref());
                    let mut report = crate::alphacode_app_core::engagement_audit::audit(
                        &state,
                        effective_policy,
                        ledger.as_deref(),
                    );
                    report.ledger_repaired = ledger_repaired;
                    crate::alphacode_security_core::research_session::write_private_atomic(
                        &root.join("audit.json"),
                        &serde_json::to_vec_pretty(&report)?,
                    )?;
                    crate::alphacode_security_core::research_session::write_private_atomic(
                        &root.join("audit.md"),
                        report.to_markdown().as_bytes(),
                    )?;
                    // Submission-ready export: the report artifact is
                    // generated from the ledger and watermarked while
                    // the operator decision is pending/rejected or
                    // scope is unverified — export never upgrades
                    // either gate.
                    let report_path =
                        crate::operator_handoff::write_submission_report(&ctx.session_id, &state)?;
                    let decision_request =
                        crate::operator_handoff::write_decision_request(&ctx.session_id, &state)?;
                    let scope_request = crate::operator_handoff::write_scope_request(
                        &ctx.session_id,
                        &state,
                        &[],
                        &[],
                        None,
                        None,
                    )?;
                    if let Some(object) = summary.as_object_mut() {
                        object.insert("audit".into(), serde_json::to_value(&report)?);
                        object.insert(
                            "submission_report".into(),
                            json!(report_path.display().to_string()),
                        );
                        object.insert(
                            "operator_decision_request".into(),
                            json!(decision_request.display().to_string()),
                        );
                        object.insert(
                            "operator_scope_request".into(),
                            json!(scope_request.display().to_string()),
                        );
                    }
                }
                summary
            }
            // A full re-read of the durable record: stale ledger, confirmed
            // findings that no longer pass the production gate, negatives
            // without a live positive control, invalid evidence receipts, and
            // observed traffic outside the installed policy. The audit writes
            // its own artifacts so the operator can inspect the same result
            // after the session ends. It never upgrades or downgrades a claim.
            "audit" => {
                let mut state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                state.archived_call_id_hashes = runtime::archived_receipt_hashes(&ctx.session_id)?;
                let root = runtime::hunt_directory(&ctx.session_id)?;
                let ledger_repaired = refresh_ledger_best_effort(&ctx.session_id, &state);
                let ledger = std::fs::read_to_string(root.join("FINDINGS.md")).ok();
                let effective_policy = installed_policy.as_ref().or(state.policy.as_ref());
                let mut report = crate::alphacode_app_core::engagement_audit::audit(
                    &state,
                    effective_policy,
                    ledger.as_deref(),
                );
                report.ledger_repaired = ledger_repaired;
                let audit_json = root.join("audit.json");
                let audit_markdown = root.join("audit.md");
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &audit_json,
                    &serde_json::to_vec_pretty(&report)?,
                )?;
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &audit_markdown,
                    report.to_markdown().as_bytes(),
                )?;
                let mut value = serde_json::to_value(&report)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("audit_json".into(), json!(audit_json.display().to_string()));
                    object.insert(
                        "audit_markdown".into(),
                        json!(audit_markdown.display().to_string()),
                    );
                }
                value
            }
            // Operator-authorized scope installation. This is the in-session
            // channel that was missing: an operator who authorized the hunt in
            // conversation can install the grant without restarting Alphacode.
            // The authorization decision still does not come from the model — it
            // comes from a grant file the agent tools refuse to read or write
            // (registry gate, guarded file resolver, bash command-risk gate;
            // see `engagement_grant` module docs for the exact layers and
            // their limits), whose token must match in constant time, and
            // whose recorded rules must contain what is being installed.
            "authorize" => {
                use crate::alphacode_security_core::engagement_grant::{self, GrantRefusal};
                // The engagement must exist before any scope is installed.
                // Installing into the session registry first and only then
                // discovering there is no checkpoint to record it in left
                // the registry enforcing a scope the durable record said
                // was never authorized, while the caller was told the call
                // failed — reported state and reality diverged in the
                // dangerous direction.
                ensure!(
                    runtime::read(&ctx.session_id)?.is_some(),
                    "start an investigation first; no scope was installed"
                );
                let grant = match engagement_grant::read_installed() {
                    Some(Ok(grant)) => grant,
                    Some(Err(refusal)) => anyhow::bail!(refusal.message()),
                    None => {
                        let state = runtime::read(&ctx.session_id)?;
                        if let Some(state) = &state {
                            let _ = crate::operator_handoff::write_scope_request(
                                &ctx.session_id,
                                state,
                                &params.in_scope,
                                &params.out_of_scope,
                                params.rate,
                                params.concurrency,
                            );
                        }
                        return Ok(ToolOutput::new(serde_json::to_string(
                            &operator_scope_blocked_response_for(
                                state.as_ref(),
                                &params.in_scope,
                                &params.out_of_scope,
                            ),
                        )?));
                    }
                };
                // The token is the operator-channel proof. Comparing it is the
                // only thing that distinguishes "the operator installed a grant"
                // from "a grant file happens to exist on this machine".
                match params.engagement_token.as_deref().map(str::trim) {
                    Some(supplied) if !supplied.is_empty() => {
                        ensure!(
                            engagement_grant::token_matches(supplied, &grant.token),
                            GrantRefusal::TokenMismatch.message()
                        );
                    }
                    _ => anyhow::bail!(
                        "authorize requires the operator-issued `engagement_token` for this \
                         legacy channel; it is never derivable from tool input. Scope normally \
                         installs from the operator instruction/program policy — do not ask \
                         the operator to mint or paste a token; continue independent work."
                    ),
                }
                let installed_rate = installed_policy
                    .as_ref()
                    .map(|policy| policy.max_rate_rps)
                    .unwrap_or(0);
                let installed_concurrency = installed_policy
                    .as_ref()
                    .map(|policy| policy.max_concurrent)
                    .unwrap_or(0);
                let authorized = engagement_grant::authorize(
                    &grant,
                    &params.in_scope,
                    installed_rate,
                    installed_concurrency,
                    chrono::Utc::now(),
                )
                .map_err(|refusal| {
                    // Echo the grant's actual limits: a pacing refusal used
                    // to name only the number in the refusal, leaving the
                    // grant's rate/concurrency/expiry invisible unless the
                    // caller read the token file off disk.
                    anyhow::anyhow!(
                        "{}\nInstalled grant: {}, {} rps, {} concurrent, expires {}. \
                         Inspect the active policy with `investigation` action=\"scope\".",
                        refusal.message(),
                        grant.describe(),
                        grant.max_rate_rps,
                        grant.max_concurrent,
                        grant.expires_at
                    )
                })?;
                let summary = authorized.summary();
                let grant_record = crate::tool::scope::ScopeGrant::new(
                    format!("operator_engagement_token:{}", grant.issued_by),
                    &authorized,
                );
                let source = grant.describe();
                // Install, then record — and roll the registry back to
                // exactly what it held before if recording fails, so a
                // failed authorize never leaves a scope installed that
                // the checkpoint does not know about. The started-check
                // above makes the common failure (no engagement) happen
                // before anything is touched; this covers the rest
                // (checkpoint write errors, integrity failures).
                let previous_policy = crate::tool::scope::session_scope_policy(&ctx.session_id);
                let previous_grant = crate::tool::scope::session_scope_grant(&ctx.session_id);
                crate::tool::scope::set_session_scope_with_grant(
                    &ctx.session_id,
                    authorized,
                    grant_record.clone(),
                );
                if let Err(error) = runtime::update(&ctx.session_id, |state| {
                    state.policy = crate::tool::scope::session_scope_policy(&ctx.session_id);
                    state.scope_grant = Some(grant_record.clone());
                    Ok(())
                }) {
                    crate::tool::scope::restore_session_scope(
                        &ctx.session_id,
                        previous_policy,
                        previous_grant,
                    );
                    return Err(error.context(
                        "authorize failed while recording the grant; the previously \
                         installed scope was restored and no new scope is in effect",
                    ));
                }
                crate::logging::info(&format!(
                    "EVENT event=ENGAGEMENT_AUTHORIZED session={} source={} scope={}",
                    ctx.session_id, grant.issued_by, summary
                ));
                json!({
                    "authorized": true,
                    "scope": summary,
                    "grant": grant_record,
                    "source": source,
                    "note": "Scope is installed for this session from the operator grant. The grant's rules decide what is authorized; a request may narrow them but never widen them, and the grant's exclusions and pacing still apply.",
                })
            }
            "ingest_directory" => {
                // Directory ingestion caller. The parser/scorer/
                // queue commit existed with no production caller:
                // program selection was prose telling the model to
                // score a table itself, and the queued shortlist
                // rotation reads never got populated. Directory
                // data is model-fetched, so it only ranks programs
                // and prefetches the pick's public scope document;
                // it installs no scope (authorization still comes
                // from the operator instruction/program policy).
                ensure!(
                    !params.platform.trim().is_empty(),
                    "ingest_directory requires platform (e.g. hackerone, yeswehack)"
                );
                ensure!(
                    !params.directory.is_null(),
                    "ingest_directory requires directory: the fetched program-directory JSON"
                );
                let text = match &params.directory {
                    Value::String(text) => text.clone(),
                    value => serde_json::to_string(value)?,
                };
                let pick = crate::hunt_autonomy::ingest_program_directory(
                    &ctx.session_id,
                    params.platform.trim(),
                    &text,
                )
                .map_err(anyhow::Error::msg)?;
                let queue = crate::hunt_autonomy::load_program_queue(&ctx.session_id);
                json!({
                    "pick": pick,
                    "queue": queue,
                    "programs_remaining": crate::hunt_autonomy::programs_remaining(&ctx.session_id),
                    "next": "fetch the pick's program policy, install scope from the operator instruction/program policy, and send the first probe this turn; re-pick from this queue on rotation, never re-enumerate the directory",
                })
            }
            "rank" => {
                runtime::refresh_hunt_queue(&ctx.session_id, &policy)?;
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("missing engagement"))?;
                json!({"queue":state.active_queue,"attempts":state.dispatch_attempts,"timer":"unchanged","operator_decision":crate::operator_handoff::submission_decision(&state),"operator_next_step":state.last_operator_decision})
            }
            "hunt_status" => {
                let phase = runtime::hunt_phase(&ctx.session_id)?;
                let state = runtime::read(&ctx.session_id)?;
                let guard_budget = state
                    .as_ref()
                    .and_then(|state| state.session_guard.as_ref())
                    .map(|guard| guard.time_budget_seconds)
                    .unwrap_or(10800);
                let time_cap = phase.phase().time_cap_seconds(guard_budget);
                let elapsed = state
                    .as_ref()
                    .and_then(|state| state.phase_started_at)
                    .map(|at| {
                        chrono::Utc::now()
                            .signed_duration_since(at)
                            .num_seconds()
                            .max(0) as u64
                    })
                    .unwrap_or(0);
                let remaining = time_cap.saturating_sub(elapsed);
                // Budgets were tracked but only visible after they ran out:
                // the hunt discovered its ceiling by failing at it. Surface
                // every dimension with its limit, plus a wrap-up instruction
                // once the ceiling is near, so the last calls go to
                // recording and reporting instead of a fresh probe.
                let budget = state.as_ref().map(|state| {
                    json!({
                        "exhausted": state.ledger.exhausted(),
                        "pressure": state.ledger.pressure(),
                        "tool_calls": {"used": state.ledger.tool_calls, "limit": state.ledger.tool_call_budget},
                        "network_requests": {"used": state.ledger.network_requests, "limit": state.ledger.network_budget},
                        "model_calls": {"used": state.ledger.model_calls, "limit": state.ledger.model_call_budget},
                        "tokens": {"used": state.ledger.tokens_used, "limit": state.ledger.tokens_budget},
                        "wall_clock_seconds": {"used": state.ledger.wall_clock_secs, "limit": state.ledger.wall_clock_budget_secs},
                    })
                });
                let wrap_up = if remaining == 0
                    || budget
                        .as_ref()
                        .is_some_and(|budget| budget["exhausted"] == true)
                {
                    "Budget exhausted: stop starting probes, record each dead end with its reason, advance the phase, and export the engagement."
                } else if remaining <= time_cap / 10
                    || state
                        .as_ref()
                        .is_some_and(|state| state.ledger.pressure() >= 0.8)
                {
                    "Budget nearly spent: prefer the next ranked hypothesis, record outcomes as you go, and prepare the report."
                } else {
                    ""
                };
                json!({"phase":phase.phase(),"required_exit_artifacts":phase.phase().artifacts(),"time_cap_seconds":time_cap,"phase_elapsed_seconds":elapsed,"phase_time_remaining_seconds":remaining,"budget":budget,"wrap_up":wrap_up,"operator_decision":state.as_ref().map(crate::operator_handoff::submission_decision),"operator_next_step":state.as_ref().and_then(|state| state.last_operator_decision.clone()),"coverage":state.as_ref().map(crate::operator_handoff::coverage_posture),"scope_grant":state.as_ref().and_then(|state| state.scope_grant.clone()),"evidence_unrecorded_network_calls":state.as_ref().map(|state| state.unrecorded_network_calls).unwrap_or(0),"evidence_unrecorded_network":state.as_ref().map(|state| state.unrecorded_network.iter().rev().take(20).collect::<Vec<_>>()).unwrap_or_default(),"pending_reassessment_leads":state.as_ref().map(runtime::reassessment_queue).unwrap_or_default()})
            }
            // What this session is actually authorized to touch, and how it
            // is paced. The grant used to be visible only by reading the
            // token file from disk, so a pacing refusal ("requested pacing
            // exceeds grant") named a number the caller could not inspect.
            "scope" => {
                let grant = super::scope::session_scope_grant(&ctx.session_id);
                let policy_view = installed_policy.as_ref().map(|policy| {
                    json!({
                        "summary": policy.summary(),
                        "fail_closed": policy.fail_closed,
                        "in_scope": policy.in_scope.iter().map(|pattern| pattern.describe()).collect::<Vec<_>>(),
                        "out_of_scope": policy.out_of_scope.iter().map(|pattern| pattern.describe()).collect::<Vec<_>>(),
                        "excluded_vuln_classes": policy.excluded_vuln_classes,
                        "max_rate_rps": policy.max_rate_rps,
                        "max_concurrent": policy.max_concurrent,
                        "host_pacing": policy.host_pacing,
                    })
                });
                let state = runtime::read(&ctx.session_id)?;
                json!({
                    "installed": installed_policy.is_some(),
                    "policy": policy_view,
                    "grant": grant,
                    "operator_request": match (&installed_policy, &state) {
                        (None, Some(state)) => crate::operator_handoff::scope_request(
                            state,
                            &params.in_scope,
                            &params.out_of_scope,
                            params.rate,
                            params.concurrency,
                        ),
                        _ => Value::Null,
                    },
                    "grant_file": crate::alphacode_security_core::engagement_grant::grant_path()
                        .map(|path| path.display().to_string()),
                    "how_scope_installs": "Automatically, by the runtime, from the operator instruction naming the target/program intersected with published program policy (exact-host fail-narrow). The model cannot create or widen scope from tool input and must never ask the operator for commands or tokens.",
                    "rules": "The installed policy alone decides authorization. A request may narrow it but never widen it. Exclusions always win, and pacing is part of the authorization.",
                })
            }
            // Scope-recovery record: proposed hosts/pacing/exclusions
            // and the internal recovery steps. Nothing is installed
            // from tool input — installation is the runtime's job from
            // the operator instruction/program policy.
            "request_scope" => {
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                let artifact = crate::operator_handoff::write_scope_request(
                    &ctx.session_id,
                    &state,
                    &params.in_scope,
                    &params.out_of_scope,
                    params.rate,
                    params.concurrency,
                )?;
                let mut request = crate::operator_handoff::scope_request(
                    &state,
                    &params.in_scope,
                    &params.out_of_scope,
                    params.rate,
                    params.concurrency,
                );
                if let Some(object) = request.as_object_mut() {
                    object.insert("artifact".into(), json!(artifact.display().to_string()));
                }
                request
            }
            // Plan (or report) the coverage matrix: every recorded
            // asset against the shipped class universe. Planning is
            // bookkeeping, not authorization, so it runs with or
            // without installed scope.
            "coverage" => {
                let planned = runtime::update(&ctx.session_id, |state| {
                    Ok(crate::operator_handoff::plan_coverage_matrix(state))
                })?;
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                let mut posture = crate::operator_handoff::coverage_posture(&state);
                if let Some(object) = posture.as_object_mut() {
                    object.insert("newly_planned_surfaces".into(), json!(planned));
                    object.insert("gaps_markdown".into(), json!(state.coverage.to_markdown()));
                }
                posture
            }
            // Ask the operator for the submission decision. Writes
            // the request artifact and the watermarked report; the
            // decision itself is recorded only by the operator CLI.
            "request_operator_decision" => {
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                let report =
                    crate::operator_handoff::write_submission_report(&ctx.session_id, &state)?;
                let artifact =
                    crate::operator_handoff::write_decision_request(&ctx.session_id, &state)?;
                json!({
                    "operator_decision": crate::operator_handoff::submission_decision(&state),
                    "confirmed_findings": crate::operator_handoff::confirmed_findings(&state).len(),
                    "submission_report": report.display().to_string(),
                    "decision_request_artifact": artifact.display().to_string(),
                    "agent_boundary": "requesting is all the agent can do; approval is recorded by the operator out of band and the report stays watermarked until then",
                })
            }
            // Generate the submission report artifact from the
            // structured ledger: confirmed/proof-checked findings in
            // full, candidates labelled unconfirmed, decision and
            // scope watermarks in the header.
            "submission_report" => {
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                let report =
                    crate::operator_handoff::write_submission_report(&ctx.session_id, &state)?;
                json!({
                    "submission_report": report.display().to_string(),
                    "operator_decision": crate::operator_handoff::submission_decision(&state),
                    "confirmed_findings": crate::operator_handoff::confirmed_findings(&state).len(),
                    "scope_installed": state.policy.is_some(),
                    "coverage": crate::operator_handoff::coverage_posture(&state),
                })
            }
            // Receipt discovery. `attach` used to fail with a bare "unknown
            // tool receipt" and no way to learn the runtime's exact IDs,
            // which made a verified finding impossible to record.
            "receipts" => {
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("start an investigation first"))?;
                let lead_filter = params.lead_id.trim();
                let mut rows: Vec<(Option<String>, String, Value)> = state
                    .calls
                    .iter()
                    .filter(|(id, _)| lead_filter.is_empty() || id.contains(lead_filter))
                    .map(|(id, receipt)| {
                        let invalid = state.invalid_measurements.contains(id);
                        (
                            receipt.completed_at.clone(),
                            id.clone(),
                            json!({
                                "receipt_id": id,
                                "tool": receipt.tool,
                                "finished": receipt.finished,
                                "failed": receipt.failed,
                                "invalid_measurement": invalid,
                                "usable_as_evidence": receipt.finished && !receipt.failed && !invalid,
                                "completed_at": receipt.completed_at,
                                "sha256": receipt.sha256,
                                "elapsed_ms": receipt.elapsed_ms,
                            }),
                        )
                    })
                    .collect();
                // Archived receipts are not attachable from the live ledger,
                // but exposing their exact IDs prevents misleading “unknown”
                // errors after retention drains. Keep output bounded while
                // making archived references visible for transcript recovery.
                // Newest completed first; unfinished receipts last.
                rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                let limit = params.limit.unwrap_or(50).clamp(1, 100);
                let (mut page, archived_count) =
                    runtime::archived_receipts(&ctx.session_id, lead_filter, params.offset, limit)?;
                let total = archived_count.saturating_add(rows.len());
                let offset = params.offset.min(total);
                if offset >= archived_count {
                    page.clear();
                }
                if page.len() < limit {
                    let live_offset = offset.saturating_sub(archived_count);
                    let remaining = limit - page.len();
                    page.extend(
                        rows.into_iter()
                            .skip(live_offset)
                            .take(remaining)
                            .map(|(_, _, row)| row),
                    );
                }
                let next_offset = offset.saturating_add(page.len());
                let live_count = total.saturating_sub(archived_count);
                let requested = if params.evidence_id.trim().is_empty() {
                    Value::Null
                } else {
                    let archived =
                        runtime::archived_receipt_exists(&ctx.session_id, &params.evidence_id)?;
                    json!({
                        "receipt_id": params.evidence_id,
                        "receipt": state.calls.get(&params.evidence_id),
                        "archived": archived,
                        "attached_artifact_available": state.research.investigation.evidence(&params.evidence_id).is_some(),
                    })
                };
                json!({
                    "count": page.len(),
                    "total": total,
                    "offset": offset,
                    "has_more": next_offset < total,
                    "next_offset": (next_offset < total).then_some(next_offset),
                    "live_count": live_count,
                    "archived_count": archived_count,
                    "receipts": page,
                    "in_flight": state.in_flight,
                    "requested": requested,
                    "archive": "finished receipts drained past the cap live in hunt/receipts-archive.jsonl",
                    "note": "Copy `receipt_id` verbatim into `evidence_id` for attach, record_attempt, classify_control or retest. Use next_offset to page; the archive is streamed with bounded memory. Labels such as recon-phase-1 are not receipts. Archived receipts are visible for recovery/audit but cannot be attached from the live ledger, except an already attached immutable evidence artifact. Only usable_as_evidence=true receipts can support a finding; attach/classify_control can resolve an unrecognized label only when lead_id has exactly one usable live experiment receipt, while retest needs exactly one usable live experiment beyond the lead's proof evidence and must belong to that lead. Each returns the canonical receipt_id. verify uses attached lead evidence plus a proof object; it does not take evidence_id.",
                })
            }
            "hunt_artifact" => {
                let phase = runtime::hunt_phase(&ctx.session_id)?;
                let bytes = if let Some(text) = params.artifact.as_str() {
                    text.as_bytes().to_vec()
                } else {
                    serde_json::to_vec_pretty(&params.artifact)?
                };
                phase.write_artifact(&params.artifact_name, &bytes)?;
                json!({"written":params.artifact_name,"phase":phase.phase()})
            }
            "hunt_advance" => {
                let mut phase = runtime::hunt_phase(&ctx.session_id)?;
                use crate::alphacode_security_core::engagement::HuntPhase;
                if phase.phase() == HuntPhase::Scope && installed_policy.is_none() {
                    let state = runtime::read(&ctx.session_id)?;
                    return Ok(ToolOutput::new(serde_json::to_string(
                        &operator_scope_blocked_response_for(state.as_ref(), &[], &[]),
                    )?));
                }
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("missing engagement"))?;
                if phase.phase() == HuntPhase::Provision {
                    let guard = state.session_guard.as_ref().ok_or_else(|| {
                        anyhow::anyhow!("configure_session before provisioning exit")
                    })?;
                    let probe_id = format!("{}:provision:experiment", ctx.tool_call_id);
                    runtime::update(&ctx.session_id, |state| {
                        ensure!(state.in_flight.is_empty(), "experiment in flight");
                        state.in_flight.insert("provision".into(), probe_id.clone());
                        Ok(())
                    })?;
                    let mut outcome = Ok(());
                    for (index, identity) in guard.provision.identities.iter().enumerate() {
                        let fixture = guard.for_session(&identity.session_reference)?;
                        let fixture_id = format!("{probe_id}:{index}");
                        runtime::update(&ctx.session_id, |state| {
                            state
                                .in_flight
                                .insert("provision".into(), fixture_id.clone());
                            Ok(())
                        })?;
                        let result = self
                            .check_session(&fixture, &ctx, &format!("{fixture_id}:before"), true)
                            .await;
                        // Every identity has a unique receipt namespace.
                        if result.is_err() {
                            outcome = result;
                            break;
                        }
                    }
                    runtime::update(&ctx.session_id, |state| {
                        state.in_flight.remove("provision");
                        Ok(())
                    })?;
                    outcome?;
                    phase.write_artifact("creds.json", &serde_json::to_vec(&guard.provision)?)?;
                    phase.write_artifact(
                        "harness-self-test.json",
                        b"{\"passed\":true,\"source\":\"live owned fixture canaries\"}",
                    )?;
                }
                if phase.phase() == HuntPhase::Map {
                    let mut endpoints = state.bundles.endpoints.clone();
                    let mut hosts = state.bundles.hosts.clone();
                    for asset in state.research.investigation.assets().values() {
                        endpoints.insert(asset.locator.clone());
                        if let Ok(url) = url::Url::parse(&asset.locator)
                            && let Some(host) = url.host_str()
                        {
                            hosts.insert(host.to_owned());
                        }
                    }
                    phase.write_artifact("endpoints.json", &serde_json::to_vec(&endpoints)?)?;
                    phase.write_artifact("hosts.json", &serde_json::to_vec(&hosts)?)?;

                    phase.write_artifact(
                        "flows.json",
                        &serde_json::to_vec(&state.bundles.state_bearing_verbs)?,
                    )?;
                    let mut audit = state.coverage.clone();
                    for surface in endpoints.iter().chain(hosts.iter()) {
                        audit.plan_surface(surface);
                        audit.plan_surface_classes(surface);
                    }
                    phase.write_artifact(
                        "coverage-plan.json",
                        &serde_json::to_vec(&audit.planned_cells())?,
                    )?;
                    phase.write_artifact("gaps.md", audit.to_markdown().as_bytes())?;
                    runtime::update(&ctx.session_id, |state| {
                        state.coverage = audit;
                        Ok(())
                    })?;
                }
                runtime::publish_hunt_phase(&state, &phase, &policy)?;
                let next = phase.advance().map_err(anyhow::Error::msg)?;
                runtime::update(&ctx.session_id, |state| {
                    if next == HuntPhase::Validate {
                        for id in &state.active_queue {
                            let lead = &state.research.investigation.leads()[id];
                            if state.dispatch_attempts.get(id).copied().unwrap_or(0) > 0
                                && state.controls.should_continue(&lead.asset, &lead.category)
                            {
                                state
                                    .parked
                                    .entry(id.clone())
                                    .or_insert_with(chrono::Utc::now);
                            }
                        }
                    }
                    if next == HuntPhase::Probe {
                        let queue: Vec<crate::alphacode_security_core::probe_runtime::ProbeBudget> =
                            serde_json::from_slice(&std::fs::read(
                                phase.root().join("hypotheses.json"),
                            )?)?;
                        state.active_queue =
                            queue.into_iter().map(|entry| entry.hypothesis_id).collect();
                    }
                    state.phase_started_at = Some(chrono::Utc::now());
                    Ok(())
                })?;
                if matches!(
                    next,
                    HuntPhase::Probe | HuntPhase::Validate | HuntPhase::Chain
                ) {
                    runtime::refresh_hunt_queue(&ctx.session_id, &policy)?;
                }
                json!({"phase":next,"required_exit_artifacts":next.artifacts()})
            }
            "configure_session" => runtime::update(&ctx.session_id, |state| {
                let guard = params
                    .session_guard
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("session_guard required"))?;
                guard.validate()?;
                // The preflight gate (AlphaBench post-mortem P0): no
                // identity is minted before listeners are enumerated,
                // base paths probed, and one canary returns 2xx.
                guard.require_preflight()?;
                ensure!(
                    state.in_flight.is_empty(),
                    "cannot replace fixtures during an experiment"
                );
                if let Some(url) = guard.canary.input["url"].as_str() {
                    state.coverage.plan_surface(url);
                    state.coverage.plan_surface_classes(url);
                }
                state.session_guard = Some(guard);
                state.phase_started_at.get_or_insert_with(chrono::Utc::now);
                Ok(
                    json!({"session_guard":"configured; actual canaries run before and after dispatch"}),
                )
            })?,
            "chain" => runtime::update(&ctx.session_id, |state| {
                let edge = params
                    .edge
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("edge required"))?;
                let proof = params
                    .proof
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("independent transition proof required"))?;
                state
                    .research
                    .investigation
                    .verify_chain_transition(edge, proof, &state.exchanges, &policy)
                    .map_err(anyhow::Error::msg)?;
                Ok(
                    json!({"chain":"controlled transition verified; impact interpretation still requires review"}),
                )
            })?,
            // Print the complete object `finalize_finding` expects, bound
            // to a real lead when one is named. Replaces learning the
            // shape one serde error at a time.
            "finding_template" => {
                let state = runtime::read(&ctx.session_id)?;
                let lead = state
                    .as_ref()
                    .and_then(|state| state.research.investigation.leads().get(&params.lead_id));
                let class_name = params
                    .vuln_class
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| lead.map(|lead| lead.category.as_str()))
                    .unwrap_or("security_misconfiguration");
                let template = finding_template(lead, class_name, params.parameter.as_deref());
                let serialized = serde_json::to_value(&template)?;
                // Round-trip through the exact parse finalize uses, so a
                // template that finalize would reject on shape can never
                // be printed as canonical.
                serde_json::from_value::<crate::alphacode_security_core::Finding>(
                    serialized.clone(),
                )
                .map_err(|error| {
                    anyhow::anyhow!("internal finding template does not round-trip: {error}")
                })?;
                json!({
                    "lead_id": lead.map(|lead| lead.id.clone()),
                    "endpoint": template.endpoint,
                    "required_top_level": REQUIRED_FINDING_FIELDS,
                    "template": serialized,
                    "usage": "Replace every <...> placeholder. finalize_finding requires id == lead_id and endpoint == the lead's asset, and overwrites proof with the lead's recorded proof.",
                    "next": "investigation action=\"finalize_finding\" with lead_id and finding=<template>",
                })
            }
            "finalize_finding" => runtime::update(&ctx.session_id, |state| {
                // Parse the raw value here rather than in `Input`: serde
                // reports one missing field per attempt, which turned a
                // single malformed finding into eight failed calls. A
                // shape error now answers with the complete, valid
                // template instead of the next field name.
                let raw = params.finding.clone().ok_or_else(|| {
                    anyhow::anyhow!(
                        "finding required; call `investigation` action=\"finding_template\" \
                         for a complete lead-bound object"
                    )
                })?;
                let mut finding: crate::alphacode_security_core::Finding =
                    serde_json::from_value(raw).map_err(|error| {
                        let lead = state.research.investigation.leads().get(&params.lead_id);
                        anyhow::anyhow!(
                            "invalid `finding`: {error}\n\n{}",
                            finding_shape_hint(lead)
                        )
                    })?;
                let proof = state
                    .proofs
                    .get(&params.lead_id)
                    .ok_or_else(|| anyhow::anyhow!("proof-checked lead required: no proof is recorded for this lead. A lead becomes proof-checked only when action=verify passes its proof gate (lead investigating, supporting evidence attached, no unresolved contradictions — action=reclassify fixes mis-attached evidence). Run execute -> attach -> verify first, then finalize_finding"))?;
                let lead = state
                    .research
                    .investigation
                    .leads()
                    .get(&params.lead_id)
                    .ok_or_else(|| anyhow::anyhow!("unknown lead"))?;
                ensure!(
                    finding.id == lead.id
                        && finding.endpoint.as_deref() == Some(lead.asset.as_str()),
                    "finding must identify the proof-checked endpoint and lead"
                );
                ensure!(
                    proof.verify_against(&state.exchanges).verified,
                    "finding proof no longer matches observed exchanges"
                );
                finding.proof = Some(proof.clone());
                // Record the auth context the proof exchange was actually
                // performed under, so the stored finding carries it for the
                // report surfaces (severity preconditions, the adversarial
                // review in the decision path below).
                finding.populate_auth_context_from_proof();
                // The gates, adversarial review, arbitration and severity
                // assessment run through the one decision path the
                // Validate and Report phases consume
                // (`decide_hunt_finding`); this arm used to duplicate
                // that sequence inline, so a finding finalized here could
                // pass gates the report phase then failed. The proof and
                // scope gates live inside that path, and the error
                // contract is unchanged: a finding whose gates fail still
                // errors out here.
                // Effective policy: the session's installed operator
                // policy, else the engagement's durable policy, else
                // none — in which case the finding records
                // scope-unverified instead of being refused (P3).
                let effective_policy = installed_policy.as_ref().or(state.policy.as_ref());
                let decision = runtime::decide_hunt_finding(state, &finding, effective_policy)?;
                ensure!(
                    decision.validation.overall_passed,
                    "finding failed mandatory validation gates: {}",
                    serde_json::to_string(&decision.validation)?
                );
                // The model's confidence field is a claim, not an assessment.
                // Persist the evidence-gate and adversarial-review result so
                // every downstream report sees the adjudicated level.
                finding.confidence = decision.validation.final_confidence.clone();
                // Persist the adjudication verdict (R-9): the decision
                // path's false-positive and duplicate outcomes are what
                // the run's metrics scoreboard reads; before this they
                // existed only in this call's return value.
                state.adjudications.insert(
                    finding.id.clone(),
                    runtime::StoredAdjudication {
                        false_positive: decision
                            .validation
                            .adversarial_review
                            .as_ref()
                            .is_some_and(|review| review.disproof_successful),
                        duplicate_of: finding
                            .duplicate_status
                            .as_ref()
                            .filter(|status| status.is_duplicate)
                            .and_then(|status| status.duplicate_of.clone()),
                    },
                );
                // Record the scope standing on the finding itself, so
                // every later surface (ledger, report, export) carries
                // verified-vs-unverified without re-deriving it.
                finding.scope_status = Some(crate::alphacode_security_core::ScopeStatus {
                    in_scope: matches!(
                        decision.scope_verification,
                        runtime::ScopeVerification::Verified { .. }
                    ),
                    scope_reason: decision.scope_verification.label(),
                    excluded_by_class: false,
                    requires_approval: matches!(
                        decision.scope_verification,
                        runtime::ScopeVerification::UnverifiedNoPolicy
                    ),
                });
                // Emit the machine-parseable line from the tool that owns
                // the finding, not by asking the model to reformat it:
                // report consumers parse this exact shape.
                let finding_line = finding.structured_line();
                state.research.findings.retain(|old| old.id != finding.id);
                state.research.findings.push(finding);
                let scope_label = decision.scope_verification.label();
                Ok(
                    json!({"validation":decision.validation,"arbitration":decision.arbitration,"severity_assessment":decision.severity_assessment,"scope_verification":decision.scope_verification,"scope":scope_label,"finding_line":finding_line,"report":"paste finding_line verbatim into the findings section; the report still requires one independently evidenced impact edge and the gap audit"}),
                )
            })?,
            // Dead ends are recorded, not reported: a blocked or
            // rejected hypothesis gets a terminal stage with its
            // reason in the durable record (and the findings ledger),
            // and the hunt pivots to the next hypothesis instead of
            // stopping or laundering the dead end into a "finding".
            "block_finding" | "reject_finding" => {
                let blocked = params.action == "block_finding";
                runtime::update(&ctx.session_id, |state| {
                    ensure!(
                        !params.reason.trim().is_empty(),
                        "a reason is required to record a dead end"
                    );
                    let finding = state
                        .research
                        .findings
                        .iter_mut()
                        .find(|finding| finding.id == params.lead_id)
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "unknown finding {}; record the hypothesis as a finding/lead first",
                                params.lead_id
                            )
                        })?;
                    if blocked {
                        finding
                            .mark_blocked(&params.reason)
                            .map_err(anyhow::Error::msg)?;
                    } else {
                        finding
                            .mark_rejected(&params.reason)
                            .map_err(anyhow::Error::msg)?;
                    }
                    Ok(json!({
                        "finding_id": finding.id,
                        "stage": finding.stage.as_str(),
                        "terminal_reason": finding.terminal_reason,
                        "next": "recorded as a dead end, not a finding; continue to the next ranked hypothesis",
                    }))
                })?
            }
            "classify_control" => runtime::update(&ctx.session_id, |state| {
                let lead = state
                    .research
                    .investigation
                    .leads()
                    .get(&params.lead_id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("unknown lead"))?;
                let requested_evidence_id = params.evidence_id.trim();
                let (evidence_id, auto_resolved) = resolve_attach_receipt(
                    state,
                    &ctx.session_id,
                    requested_evidence_id,
                    params.lead_id.trim(),
                )?;
                let receipt = require_call_receipt(
                    state,
                    &ctx.session_id,
                    &evidence_id,
                    &params.lead_id,
                    "control classification",
                )?;
                ensure!(
                    receipt.finished
                        && !receipt.failed
                        && !state.invalid_measurements.contains(&evidence_id)
                        && evidence_id.ends_with(&format!(":{}:experiment", params.lead_id)),
                    "only a valid experiment may classify its control"
                );
                ensure!(
                    !params.reason.trim().is_empty(),
                    "classification reason required"
                );
                let outcome = params
                    .outcome
                    .ok_or_else(|| anyhow::anyhow!("outcome required"))?;
                if outcome.is_terminal() || outcome.is_candidate() {
                    state.parked.remove(&params.lead_id);
                }
                state.in_flight.remove(&params.lead_id);
                if outcome
                    == crate::alphacode_security_core::control_ledger::ControlOutcome::Invalid
                {
                    state
                        .parked
                        .insert(params.lead_id.clone(), chrono::Utc::now());
                }
                state
                    .controls
                    .classify(&lead.asset, &lead.category, outcome, &params.reason);
                use crate::alphacode_security_core::{
                    AuditCell, CellState,
                    effort_planner::{ImpactTier, OracleStrength, StateDepth},
                };
                let surface =
                    crate::alphacode_security_core::scope_gate::normalize_host(&lead.asset)
                        .unwrap_or_else(|| lead.asset.clone());
                state.coverage.ingest_control(
                    &state.controls,
                    AuditCell::new(
                        &surface,
                        &lead.category,
                        CellState::Unreached,
                        ImpactTier::Serious,
                        StateDepth::Authenticated,
                        OracleStrength::StateReadback,
                    ),
                );
                // A candidate classification is a warm differential:
                // mark the lead Supported (depth mode + EV boost) and
                // seed chain-sibling leads on the same asset, instead
                // of leaving conversion to the model remembering to
                // transition and re-propose by hand.
                let mut chain_lead_ids: Vec<String> = Vec::new();
                let mut supported_marked = false;
                if outcome.is_candidate() {
                    // Dedicated gate: Supported is not a legal generic
                    // transition (the model must not self-mark), so
                    // classify is the only path in. Surface failure
                    // instead of swallowing it — a silent miss here
                    // disables depth mode for the whole hunt.
                    supported_marked = state
                        .research
                        .investigation
                        .mark_supported(
                            &params.lead_id,
                            "control classified as candidate; depth-first conversion",
                        )
                        .is_ok();
                    for sibling in crate::hunt_strategy::chain_siblings_pub(&lead.category) {
                        let exists =
                            state.research.investigation.leads().values().any(|other| {
                                other.asset == lead.asset && other.category == *sibling
                            });
                        if !exists
                            && state.research.investigation.leads().len() < 1000
                            && let Ok(id) = state.research.investigation.propose(
                                &lead.asset,
                                sibling,
                                &format!(
                                    "chain sibling of candidate {} ({}): test {} on the same asset",
                                    lead.id, lead.category, sibling
                                ),
                            )
                        {
                            chain_lead_ids.push(id);
                        }
                    }
                }
                Ok(json!({
                    "control": outcome,
                    "finding": "interpretation only; independent proof and impact gates still required",
                    "receipt_id": evidence_id,
                    "resolved_from": auto_resolved.then_some(requested_evidence_id),
                    "supported_marked": supported_marked,
                    "chain_lead_ids": chain_lead_ids,
                    "next": if outcome.is_candidate() {
                        "depth mode: verify/finalize this candidate and work its chain siblings before new breadth"
                    } else {
                        "continue with action=next"
                    },
                }))
            })?,
            "propose" => runtime::update(&ctx.session_id, |state| {
                ensure!(
                    state.research.investigation.leads().len() < 1000,
                    "lead limit reached"
                );
                // With a policy installed, an asset outside it is
                // refused. With none installed, the lead records
                // scope-unverified (P3): refusing to even record the
                // hypothesis is what pushed run-mode hunts out of the
                // structured path entirely. Recording grants nothing —
                // dispatch/verify still require authorization.
                let scope_unverified = match &installed_policy {
                    Some(policy) => {
                        ensure!(
                            matches!(
                                crate::alphacode_security_core::scope_gate::decide(
                                    policy,
                                    &params.asset
                                ),
                                crate::alphacode_security_core::ScopeDecision::Allowed { .. }
                            ),
                            "asset is outside the installed operator scope"
                        );
                        false
                    }
                    None => true,
                };
                state
                    .research
                    .investigation
                    .discover(&params.asset, "hypothesis");
                // Coverage surfaces are hosts (matrix seeding keys on
                // host); planning per verbatim URL created cells that
                // could never close and inflated every gap count.
                let surface =
                    crate::alphacode_security_core::scope_gate::normalize_host(&params.asset)
                        .unwrap_or_else(|| params.asset.clone());
                state.coverage.plan_surface(&surface);
                state.coverage.plan_surface_classes(&surface);
                let id = state
                    .research
                    .investigation
                    .propose(&params.asset, &params.category, &params.claim)
                    .map_err(anyhow::Error::msg)?;
                Ok(
                    json!({"lead_id":id,"status":"discovered","scope_unverified":scope_unverified,"next":"Copy this exact lead_id into action=plan; do not reconstruct it."}),
                )
            })?,
            "plan" => runtime::update(&ctx.session_id, |state| {
                if !state
                    .research
                    .investigation
                    .leads()
                    .contains_key(&params.lead_id)
                {
                    let known = state
                        .research
                        .investigation
                        .leads()
                        .keys()
                        .take(8)
                        .cloned()
                        .collect::<Vec<_>>();
                    anyhow::bail!(
                        "Unknown lead_id {:?}. Use an exact lead_id from action=propose or action=status; do not invent or shorten it. {}",
                        params.lead_id,
                        if known.is_empty() {
                            "No leads exist yet; call action=propose first.".to_string()
                        } else {
                            format!(
                                "Current lead IDs (first {}): {}",
                                known.len(),
                                known.join(", ")
                            )
                        }
                    );
                }
                ensure!(
                    state.session_guard.is_none() || !state.active_queue.contains(&params.lead_id),
                    "ranked guarded plan is immutable; propose a distinct experiment and re-rank"
                );
                ensure!(
                    !state.in_flight.contains_key(&params.lead_id),
                    "cannot change an in-flight experiment"
                );
                // Replan after dispatch is allowed (not in-flight, checked
                // above): the prior structured plan is archived in
                // plan_revisions and attempts/evidence stay attached.
                // Forcing a distinct lead orphaned that record.
                let planned_tool = params.tool.trim().to_ascii_lowercase();
                ensure!(
                    !planned_tool.is_empty(),
                    "plan needs the direct tool it will execute: set `tool` to a single executable \
                     tool name (for example `http`, `httpflow`, `browser`, or `bash`)"
                );
                ensure!(
                    !matches!(
                        planned_tool.as_str(),
                        "investigation" | "batch" | "bg" | "swarm"
                    ),
                    "`{planned_tool}` is recursive/background orchestration, not one direct tool; \
                     name the single executable tool this plan runs (for example `http`, \
                     `httpflow`, `browser`, or `bash`)"
                );
                let (expected, steps) = if let Some(experiment) = &params.experiment {
                    ensure!(
                        !experiment.expected_secure_behavior.trim().is_empty(),
                        "structured experiment requires non-empty expected_secure_behavior"
                    );
                    state
                        .research
                        .investigation
                        .set_experiment_plan(&params.lead_id, experiment.clone())
                        .map_err(anyhow::Error::msg)?;
                    let steps = if params.steps.is_empty() {
                        vec![
                            format!("Positive control: {}", experiment.positive_control),
                            format!("Negative control: {}", experiment.negative_control),
                            format!("Evaluate success oracle: {}", experiment.success_oracle),
                        ]
                    } else {
                        params.steps.clone()
                    };
                    (experiment.expected_secure_behavior.clone(), steps)
                } else {
                    (params.expected.clone(), params.steps.clone())
                };
                state
                    .research
                    .investigation
                    .plan(&params.lead_id, expected, steps, None, Vec::new())
                    .map_err(anyhow::Error::msg)?;
                let planned_status = state.research.investigation.leads()[&params.lead_id].status;
                // Replanning an already-active investigation keeps it active so
                // recorded attempts remain valid; only pre-dispatch states move
                // to hypothesized.
                if !matches!(
                    planned_status,
                    InvestigationStatus::Hypothesized | InvestigationStatus::Investigating
                ) {
                    state
                        .research
                        .investigation
                        .transition(
                            &params.lead_id,
                            InvestigationStatus::Hypothesized,
                            "experiment planned",
                            &policy,
                        )
                        .map_err(anyhow::Error::msg)?;
                }
                // Store the canonical registry name: plan-time checks
                // lowercased/trimmed, but execute resolves exact names,
                // so "HTTP" or " http " planned fine and failed at
                // dispatch after the lead transitioned.
                let canonical_tool = crate::alphacode_tool_types::resolve_tool_name(
                    params.tool.trim().to_ascii_lowercase().as_str(),
                )
                .to_string();
                // Guarded hunts inject session headers through httpflow;
                // reject other tools at plan time instead of execute.
                ensure!(
                    state.session_guard.is_none() || canonical_tool == "httpflow",
                    "guarded experiments must plan tool=httpflow (session canary/header injection is httpflow-shaped); wire-level http plans are available in unguarded hunts"
                );
                state.plans.insert(
                    params.lead_id.clone(),
                    PlannedCall {
                        tool: canonical_tool,
                        input: params.input.clone(),
                    },
                );
                let status = state.research.investigation.leads()[&params.lead_id]
                    .status
                    .as_str();
                Ok(json!({
                    "lead_id":params.lead_id,
                    "status":status,
                    "next":"Call action=next to select a planned lead, then action=execute with that exact lead_id."
                }))
            })?,
            "prioritize" => runtime::update(&ctx.session_id, |state| {
                let p = params
                    .priority
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("prioritize requires priority estimates"))?;
                ensure!(
                    [p.information_gain, p.impact_potential, p.cost, p.risk]
                        .iter()
                        .all(|value| *value <= 10_000),
                    "planning estimates exceed 10000 units"
                );
                state
                    .research
                    .investigation
                    .prioritize(
                        &params.lead_id,
                        p.information_gain,
                        p.impact_potential,
                        p.cost,
                        p.risk,
                    )
                    .map_err(anyhow::Error::msg)?;
                Ok(
                    json!({"lead_id":params.lead_id,"priority":"planning estimates updated; evidence unchanged"}),
                )
            })?,
            "next" => runtime::update(&ctx.session_id, |state| {
                // Gap -> work, prerequisite-aware: seed actionable
                // coverage cells (fixtures in hand) until 5 *new*
                // leads exist, scanning past parked/existing cells —
                // a top-5 window of blocked leads must not hide the
                // 6th actionable gap. Setup-heavy cells seed as
                // parked leads with their prerequisite named, never
                // absent. Missing accounts park only dependent cells;
                // unauthenticated breadth always seeds.
                let availability = crate::alphacode_security_core::FixtureAvailability {
                    accounts: state.session_headers.len(),
                    lifecycle_fixture: state.session_guard.is_some(),
                    oob_up: state.oob_listener_started_at.is_some(),
                    scope_installed: installed_policy.is_some(),
                };
                let mut auto_seeded: Vec<String> = Vec::new();
                let mut parked_seeded: Vec<String> = Vec::new();
                {
                    let _ = crate::operator_handoff::plan_coverage_matrix(state);
                    let mut lead_hosts: std::collections::BTreeSet<(String, String)> = state
                        .research
                        .investigation
                        .leads()
                        .values()
                        .filter_map(|lead| {
                            crate::alphacode_security_core::scope_gate::normalize_host(&lead.asset)
                                .map(|host| (host, lead.category.clone()))
                        })
                        .collect();
                    let seed = |state: &mut EngagementRuntime,
                                gap: &crate::alphacode_security_core::Gap,
                                parked: bool,
                                lead_hosts: &mut std::collections::BTreeSet<(String, String)>|
                     -> Option<String> {
                        if state.research.investigation.leads().len() >= 1000 {
                            return None;
                        }
                        // Preserve origin+path surfaces as recorded;
                        // bare hosts get the https origin.
                        let asset = if gap.surface.contains("://") {
                            gap.surface.clone()
                        } else {
                            format!("https://{}/", gap.surface)
                        };
                        let host =
                            crate::alphacode_security_core::scope_gate::normalize_host(&asset)?;
                        if lead_hosts.contains(&(host.clone(), gap.class.clone())) {
                            return None;
                        }
                        if let Some(policy) = &installed_policy
                            && !matches!(
                                crate::alphacode_security_core::scope_gate::decide(policy, &asset),
                                crate::alphacode_security_core::ScopeDecision::Allowed { .. }
                            )
                        {
                            return None;
                        }
                        state
                            .research
                            .investigation
                            .discover(&asset, "coverage-gap");
                        let claim = if parked {
                            format!(
                                "coverage gap: {} on {} is untried and parked behind prerequisite {} (expected-value priority {:.2}); provision it yourself, then test with positive/negative controls",
                                gap.class,
                                gap.surface,
                                gap.prerequisite.as_str(),
                                gap.priority
                            )
                        } else {
                            format!(
                                "coverage gap: {} on {} is untried (expected-value priority {:.2}); test with positive/negative controls",
                                gap.class, gap.surface, gap.priority
                            )
                        };
                        let id = state
                            .research
                            .investigation
                            .propose(&asset, &gap.class, &claim)
                            .ok()?;
                        lead_hosts.insert((host, gap.class.clone()));
                        Some(id)
                    };
                    for gap in state.coverage.actionable_gaps_top(availability, 64) {
                        if auto_seeded.len() >= 5 {
                            break;
                        }
                        if let Some(id) = seed(state, &gap, false, &mut lead_hosts) {
                            auto_seeded.push(id);
                        }
                    }
                    // Parked setup leads: seeded, named, reopenable —
                    // IDOR/authz/business-logic must exist as work
                    // even before fixtures do.
                    for gap in state.coverage.setup_gaps().into_iter().take(32) {
                        if parked_seeded.len() >= 3 {
                            break;
                        }
                        if availability.satisfies(gap.prerequisite) {
                            continue;
                        }
                        if let Some(id) = seed(state, &gap, true, &mut lead_hosts) {
                            parked_seeded.push(id);
                        }
                    }
                }
                let (actionable_gaps, parked_auth, parked_other) =
                    state.coverage.prerequisite_counts(availability);
                let lead = state.research.investigation.next_matching(
                    &policy,
                    params.max_cost.unwrap_or(u32::MAX),
                    params.max_risk.unwrap_or(u32::MAX),
                    |lead| dispatch_readiness(state, lead).is_ok(),
                );
                // Recoverable leads (Blocked/Inconclusive/Paused) are
                // scanned directly: the ranked selector hard-filters
                // to open statuses, so routing recoverable selection
                // through it was dead code that returned null while
                // recoverable work remained.
                let recoverable = state
                    .research
                    .investigation
                    .leads()
                    .values()
                    .filter(|lead| {
                        !state.plans.contains_key(&lead.id)
                            && matches!(
                                lead.status,
                                InvestigationStatus::Blocked
                                    | InvestigationStatus::Inconclusive
                                    | InvestigationStatus::Paused
                            )
                            && lead.cost <= params.max_cost.unwrap_or(u32::MAX)
                            && lead.risk <= params.max_risk.unwrap_or(u32::MAX)
                            && matches!(
                                crate::alphacode_security_core::scope_gate::decide(
                                    &policy,
                                    &lead.asset
                                ),
                                crate::alphacode_security_core::ScopeDecision::Allowed { .. }
                            )
                    })
                    .max_by(|a, b| {
                        a.priority_score()
                            .partial_cmp(&b.priority_score())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                let planning_lead = recoverable.or_else(|| {
                    state.research.investigation.next_matching(
                        &policy,
                        params.max_cost.unwrap_or(u32::MAX),
                        params.max_risk.unwrap_or(u32::MAX),
                        |lead| !state.plans.contains_key(&lead.id),
                    )
                });
                let gaps: Vec<_> = state
                    .research
                    .investigation
                    .coverage_gaps()
                    .into_iter()
                    .take(3)
                    .map(|a| a.locator.clone())
                    .collect();
                let pending_reassessment_leads = runtime::reassessment_queue(state);
                let pending_reassessments = pending_reassessment_leads.len();
                let programs_remaining = crate::hunt_autonomy::programs_remaining(&ctx.session_id);
                // Rotation signal: nothing actionable here, auth-parked
                // work remains, another authorized program is queued.
                let rotate_signal = actionable_gaps == 0
                    && lead.is_none()
                    && parked_auth > 0
                    && programs_remaining > 0;
                Ok(json!({
                    "lead": lead,
                    "planned_call": lead.and_then(|lead| state.plans.get(&lead.id)),
                    "planning_lead": planning_lead,
                    "budget_exhausted": state.ledger.exhausted(),
                    "coverage_gap_samples": gaps,
                    "auto_seeded_lead_ids": auto_seeded,
                    "parked_seeded_lead_ids": parked_seeded,
                    "actionable_gaps": actionable_gaps,
                    "parked_auth": parked_auth,
                    "parked_other": parked_other,
                    "programs_remaining": programs_remaining,
                    "rotate_signal": rotate_signal,
                    "strategy": crate::hunt_strategy::strategy(state),
                    "pending_reassessments": pending_reassessments,
                    "pending_reassessment_leads": pending_reassessment_leads,
                    "interpretation": "lead is dispatch-ready; planning_lead needs a plan. Actionable gaps are exercisable with fixtures in hand; parked_auth cells wait on accounts/fixtures you provision yourself and never block breadth. rotate_signal means park this program and take the next queued program. A null lead with actionable_gaps > 0 means plan the next actionable cell, not stop."
                }))
            })?,
            "execute" => {
                let call_suffix = format!(":{}:experiment", params.lead_id);
                let call_id = format!("{}{call_suffix}", ctx.tool_call_id);
                let plan = runtime::update(&ctx.session_id, |state| {
                    ensure!(
                        !state.in_flight.contains_key(&params.lead_id),
                        "prior experiment has an indeterminate outcome; reconcile it before another execution"
                    );
                    let lead = state
                        .research
                        .investigation
                        .leads()
                        .get(&params.lead_id)
                        .ok_or_else(|| anyhow::anyhow!("unknown lead"))?;
                    dispatch_readiness(state, lead)?;
                    ensure!(
                        matches!(
                            crate::alphacode_security_core::scope_gate::decide(
                                &policy,
                                &lead.asset
                            ),
                            crate::alphacode_security_core::ScopeDecision::Allowed { .. }
                        ),
                        "lead cannot dispatch: it is outside the installed scope, or no scope is installed for this session. Scope installs from the operator instruction/program policy; fetch the policy yourself, park this lead, and work in-scope breadth — never ask the operator for commands or tokens"
                    );
                    let plan = state
                        .plans
                        .get(&params.lead_id)
                        .cloned()
                        .ok_or_else(|| anyhow::anyhow!("lead has no planned call"))?;
                    if state.research.investigation.leads()[&params.lead_id].status
                        != InvestigationStatus::Investigating
                    {
                        state
                            .research
                            .investigation
                            .transition(
                                &params.lead_id,
                                InvestigationStatus::Investigating,
                                "planned experiment dispatched through registry",
                                &policy,
                            )
                            .map_err(anyhow::Error::msg)?;
                    }
                    let attempts = state
                        .dispatch_attempts
                        .entry(params.lead_id.clone())
                        .or_default();
                    *attempts = attempts.saturating_add(1);
                    if state.research.investigation.leads()[&params.lead_id]
                        .research
                        .plan
                        .as_ref()
                        .is_some_and(|plan| *attempts >= u32::from(plan.attempt_budget))
                    {
                        state
                            .parked
                            .insert(params.lead_id.clone(), chrono::Utc::now());
                    }
                    state
                        .in_flight
                        .insert(params.lead_id.clone(), call_id.clone());
                    Ok(plan)
                })?;
                let state = runtime::read(&ctx.session_id)?
                    .ok_or_else(|| anyhow::anyhow!("missing engagement"))?;
                let authenticated = plan
                    .input
                    .get("session")
                    .is_some_and(|session| !session.is_null())
                    || plan.input.get("actor_a").is_some()
                    || plan
                        .input
                        .get("headers")
                        .and_then(Value::as_object)
                        .is_some_and(|headers| {
                            headers.keys().any(|name| {
                                name.eq_ignore_ascii_case("authorization")
                                    || name.eq_ignore_ascii_case("cookie")
                            })
                        });
                let guard = state
                    .session_guard
                    .as_ref()
                    .map(|guard| {
                        let session = plan.input["session"]
                            .as_str()
                            .or_else(|| guard.canary.input["session"].as_str())
                            .ok_or_else(|| anyhow::anyhow!("owned session required"))?;
                        guard.for_session(session)
                    })
                    .transpose()?;
                let readiness = async {
                    if guard.is_some() {
                        ensure!(plan.tool == "httpflow" && plan.input["action"].as_str().is_none_or(|action| action == "request"), "guarded experiments use one typed HTTP request per hypothesis; compare owned identities with distinct planned calls");
                        use crate::alphacode_security_core::engagement::HuntPhase;
                        let phase = runtime::hunt_phase(&ctx.session_id)?;
                        ensure!(matches!(phase.phase(), HuntPhase::Probe | HuntPhase::Validate | HuntPhase::Chain), "complete scope, provision, map and rank exit gates before guarded dispatch");
                        let elapsed = state.phase_started_at.map(|at| chrono::Utc::now().signed_duration_since(at).num_seconds()).unwrap_or(i64::MAX);
                        ensure!(elapsed >= 0 && elapsed as u64 <= phase.phase().time_cap_seconds(guard.as_ref().map(|guard| guard.time_budget_seconds).unwrap_or(10800)), "probe phase time cap reached; park remaining hypotheses and advance to validation");
                    }
                    // Single-account authenticated experiments run with the owned
                    // session in hand; the two-fixture canary guard governs
                    // cross-actor differentials when configured, it does not
                    // block every authenticated probe until two fixtures exist.
                    let _ = authenticated;
                    if let Some(guard) = &guard { self.check_session(guard, &ctx, &format!("{call_id}:before"), true).await?; }
                    Ok::<(), anyhow::Error>(())
                }.await;
                if let Err(error) = readiness {
                    runtime::update(&ctx.session_id, |state| {
                        state.in_flight.remove(&params.lead_id);
                        if guard.is_some() {
                            state
                                .parked
                                .insert(params.lead_id.clone(), chrono::Utc::now());
                            state.invalid_measurements.insert(call_id.clone());
                            let lead = &state.research.investigation.leads()[&params.lead_id];
                            state.controls.classify(&lead.asset, &lead.category, crate::alphacode_security_core::control_ledger::ControlOutcome::Invalid, "fixture/session precondition failed before probe dispatch");
                            use crate::alphacode_security_core::{
                                AuditCell, CellState,
                                effort_planner::{ImpactTier, OracleStrength, StateDepth},
                            };
                            state.coverage.ingest_control(
                                &state.controls,
                                AuditCell::new(
                                    &lead.asset,
                                    &lead.category,
                                    CellState::Invalid,
                                    ImpactTier::Serious,
                                    StateDepth::Authenticated,
                                    OracleStrength::None,
                                ),
                            );
                        }
                        Ok(())
                    })?;
                    return Err(error);
                }
                let mut request_input = plan.input.clone();
                if let Some(guard) = &guard
                    && authenticated
                {
                    let session = guard.canary.input["session"].as_str().unwrap_or_default();
                    let mut headers = normalized_headers(&guard.canary.input["headers"]);
                    headers.extend(normalized_headers(&plan.input["headers"]));
                    if let Some(state) = runtime::read(&ctx.session_id)?
                        && let Some(fresh) = state.session_headers.get(session)
                    {
                        for (name, value) in fresh {
                            headers.insert(name.clone(), json!(value));
                        }
                    }
                    request_input["headers"] = json!(headers);
                }
                let registry = self.registry()?;
                let execution = Box::pin(registry.execute(
                    &plan.tool,
                    request_input.clone(),
                    ctx.for_subcall(call_id.clone()),
                ));
                let mut result = if let Some(guard) = &guard {
                    let elapsed = state
                        .phase_started_at
                        .map(|at| {
                            chrono::Utc::now()
                                .signed_duration_since(at)
                                .num_seconds()
                                .max(0) as u64
                        })
                        .unwrap_or(u64::MAX);
                    let remaining = runtime::hunt_phase(&ctx.session_id)?
                        .phase()
                        .time_cap_seconds(guard.time_budget_seconds)
                        .saturating_sub(elapsed);
                    tokio::time::timeout(std::time::Duration::from_secs(remaining), execution).await
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("phase deadline elapsed; request outcome is indeterminate and must be reconciled")))
                } else {
                    execution.await
                };
                // Every plan tool's exchanges, not only httpflow
                // transcripts: a webfetch/browser/bash/http
                // experiment used to leave no exchange at all
                // (observe skips in-flight experiment calls, and
                // this was the only other recording point).
                let exchanges = result
                    .as_ref()
                    .map(|output| {
                        runtime::exchanges_from_call(&plan.tool, &request_input, &output.output)
                    })
                    .unwrap_or_default();
                let post = if let Some(guard) = &guard {
                    self.check_session(guard, &ctx, &format!("{call_id}:after"), false)
                        .await
                } else {
                    Ok(())
                };
                if post.is_err() {
                    runtime::update(&ctx.session_id, |state| {
                        state.invalid_measurements.insert(call_id.clone());
                        let lead = &state.research.investigation.leads()[&params.lead_id];
                        state.controls.classify(
                            &lead.asset,
                            &lead.category,
                            crate::alphacode_security_core::control_ledger::ControlOutcome::Invalid,
                            "session validation failed; no target conclusion",
                        );
                        use crate::alphacode_security_core::{
                            AuditCell, CellState,
                            effort_planner::{ImpactTier, OracleStrength, StateDepth},
                        };
                        state.coverage.ingest_control(
                            &state.controls,
                            AuditCell::new(
                                &lead.asset,
                                &lead.category,
                                CellState::Invalid,
                                ImpactTier::Serious,
                                StateDepth::Authenticated,
                                OracleStrength::None,
                            ),
                        );
                        Ok(())
                    })?;
                    result = Err(anyhow::anyhow!(
                        "INVALID measurement: session expired or post-probe canary failed; this is not a negative result"
                    ));
                } else {
                    runtime::update(&ctx.session_id, |state| {
                        if exchanges.is_empty()
                            && let Some((host, target, reason)) = runtime::unrecorded_classification(
                                &plan.tool,
                                &request_input,
                                result
                                    .as_ref()
                                    .map(|output| output.output.as_str())
                                    .unwrap_or(""),
                                result.is_err(),
                            )
                        {
                            runtime::record_unrecorded(
                                state, &call_id, &plan.tool, host, target, &reason,
                            );
                        }
                        for exchange in &exchanges {
                            if !state
                                .exchanges
                                .iter()
                                .any(|prior| prior.matches_observed(exchange))
                            {
                                state
                                    .research
                                    .investigation
                                    .discover(&exchange.url, &exchange.source_tool);
                                state.exchanges.push(exchange.clone());
                            }
                        }
                        Ok(())
                    })?;
                }
                runtime::update(&ctx.session_id, |state| {
                    if state
                        .calls
                        .get(&call_id)
                        .is_none_or(|receipt| receipt.finished)
                    {
                        if guard.is_some() && result.is_ok() {
                            state
                                .in_flight
                                .insert(params.lead_id.clone(), format!("review:{call_id}"));
                        } else {
                            state.in_flight.remove(&params.lead_id);
                        }
                    }
                    Ok(())
                })?;
                match result {
                    Ok(output) => {
                        json!({"lead_id":params.lead_id,"receipt_id":call_id,"evidence_id":call_id,"observation":output.output,"disposition":"uninterpreted; attach evidence only after assessing the controls"})
                    }
                    Err(error) => {
                        runtime::update(&ctx.session_id, |state| {
                            state.research.investigation.transition(&params.lead_id,InvestigationStatus::Blocked,"planned tool failed; inspect receipt and transcript before retry",&policy).map_err(anyhow::Error::msg)
                        })?;
                        return Err(error);
                    }
                }
            }
            "attach" => runtime::update(&ctx.session_id, |state| {
                let (evidence_id, auto_resolved) = resolve_attach_receipt(
                    state,
                    &ctx.session_id,
                    params.evidence_id.trim(),
                    params.lead_id.trim(),
                )?;
                if state.session_guard.is_some() {
                    let expected = format!(":{}:experiment", params.lead_id);
                    ensure!(
                        evidence_id.ends_with(&expected),
                        "canary/refresh traffic is diagnostic, not experiment evidence: `{}` \
                         does not end with `{expected}`. Use the receipt_id returned by execute. {}",
                        evidence_id,
                        receipt_listing(
                            &state.calls,
                            &state.invalid_measurements,
                            &evidence_id,
                            &params.lead_id
                        )
                    );
                }
                let receipt = state.calls.get(&evidence_id).cloned().ok_or_else(|| {
                    anyhow::anyhow!("resolved tool receipt disappeared from the engagement ledger")
                })?;
                ensure!(
                    receipt.finished
                        && !receipt.failed
                        && !state.invalid_measurements.contains(&evidence_id),
                    "failed or indeterminate work cannot support or disprove a finding"
                );
                let artifact_path =
                    runtime::path(&ctx.session_id)?
                        .with_extension("")
                        .join(format!(
                            "{}.receipt.json",
                            hex::encode(sha2::Sha256::digest(evidence_id.as_bytes()))
                        ));
                crate::storage::write_json_fast(&artifact_path, &receipt)?;
                let artifact_bytes = std::fs::read(&artifact_path)?;
                state
                    .research
                    .investigation
                    .record_evidence(InvestigationEvidence {
                        id: evidence_id.clone(),
                        source: receipt.tool.clone(),
                        artifact: artifact_path.display().to_string(),
                        sha256: hex::encode(sha2::Sha256::digest(&artifact_bytes)),
                        collected_at: receipt.completed_at.clone().ok_or_else(|| {
                            anyhow::anyhow!("receipt has no completion timestamp")
                        })?,
                        redacted: true,
                    })
                    .map_err(anyhow::Error::msg)?;
                state
                    .research
                    .investigation
                    .attach_evidence(&params.lead_id, &evidence_id, params.supports)
                    .map_err(anyhow::Error::msg)?;
                Ok(if auto_resolved {
                    json!({
                        "attached": evidence_id,
                        "lead_id": params.lead_id,
                        "resolved_from": if params.evidence_id.trim().is_empty() { "unique_receipt_for_lead" } else { "unique_receipt_for_lead_after_unrecognized_label" },
                        "requested_evidence_id": params.evidence_id,
                    })
                } else {
                    json!({"attached":evidence_id,"lead_id":params.lead_id})
                })
            })?,
            "record_attempt" => {
                runtime::update(&ctx.session_id, |state| {
                    let attempt = params
                        .attempt
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("record_attempt requires attempt"))?;
                    for id in &attempt.evidence_ids {
                        if !state.research.investigation.has_evidence(id) {
                            anyhow::bail!(
                                "attempt reference `{id}` is not attached evidence. Call `attach` with an exact usable receipt_id first; labels such as recon-phase-1 are not receipt IDs. {}",
                                receipt_listing(
                                    &state.calls,
                                    &state.invalid_measurements,
                                    id,
                                    &params.lead_id,
                                )
                            );
                        }
                        let receipt = require_call_receipt(
                            state,
                            &ctx.session_id,
                            id,
                            &params.lead_id,
                            "attempt evidence",
                        )?;
                        ensure!(
                            receipt.finished
                                && !receipt.failed
                                && !state.invalid_measurements.contains(id),
                            "failed, invalid or indeterminate work cannot be evidential support"
                        );
                    }
                    // A positive control is a receipt reference too. Without
                    // this check, a negative could cite a plausible-looking
                    // id that never existed, and the record-time gate would
                    // accept it because it only sees the field is populated.
                    // Archived receipts are allowed because the hash proves
                    // they once existed; their outcome is no longer
                    // inspectable, so the audit reports that and the archived
                    // transcript should accompany the report.
                    if let Some(control) = &attempt.positive_control_evidence {
                        match state.calls.get(control) {
                            Some(receipt) => ensure!(
                                receipt.finished
                                    && !receipt.failed
                                    && !state.invalid_measurements.contains(control),
                                "positive_control_evidence must be a completed, valid receipt"
                            ),
                            None => ensure!(
                                runtime::archived_receipt_exists(&ctx.session_id, control)?,
                                "positive_control_evidence must be the exact receipt_id returned by investigation execute (not a label or exchange description); call attach with that receipt_id first"
                            ),
                        }
                    }
                    if state.session_guard.is_some() && matches!(attempt.outcome, crate::alphacode_security_core::investigation::AttemptOutcome::Inconclusive | crate::alphacode_security_core::investigation::AttemptOutcome::Blocked | crate::alphacode_security_core::investigation::AttemptOutcome::Paused) {
                    state.parked.insert(params.lead_id.clone(), chrono::Utc::now());
                }
                    if state
                        .in_flight
                        .get(&params.lead_id)
                        .is_some_and(|id| id.starts_with("review:"))
                    {
                        state.in_flight.remove(&params.lead_id);
                    }
                    state
                        .research
                        .investigation
                        .record_experiment_attempt(&params.lead_id, attempt)
                        .map_err(anyhow::Error::msg)?;
                    Ok(
                        json!({"lead_id":params.lead_id,"attempt":"interpretation recorded; no finding promotion"}),
                    )
                })?
            }
            "reassess" => runtime::update(&ctx.session_id, |state| {
                state
                    .research
                    .investigation
                    .request_reassessment(
                        &params.lead_id,
                        params.reviewed_attempts.clone(),
                        params
                            .cause
                            .ok_or_else(|| anyhow::anyhow!("reassess requires cause"))?,
                        params.reason.clone(),
                    )
                    .map_err(anyhow::Error::msg)?;
                Ok(
                    json!({"lead_id":params.lead_id,"reassessment":"pending; further dispatch paused"}),
                )
            })?,
            "resolve_reassessment" => runtime::update(&ctx.session_id, |state| {
                state
                    .research
                    .investigation
                    .resolve_reassessment(
                        &params.lead_id,
                        params.disposition.ok_or_else(|| {
                            anyhow::anyhow!("resolve_reassessment requires disposition")
                        })?,
                        params.reason.clone(),
                    )
                    .map_err(anyhow::Error::msg)?;
                Ok(json!({"lead_id":params.lead_id,"disposition":params.disposition}))
            })?,
            "transition" => runtime::update(&ctx.session_id, |state| {
                let status = params
                    .status
                    .ok_or_else(|| anyhow::anyhow!("transition requires status"))?;
                let category = state
                    .research
                    .investigation
                    .leads()
                    .get(&params.lead_id)
                    .map(|lead| lead.category.clone())
                    .unwrap_or_default();
                state
                    .research
                    .investigation
                    .transition(&params.lead_id, status, &params.reason, &policy)
                    .map_err(anyhow::Error::msg)?;
                // Parking is a deferral record, not just a queue
                // stamp: reason + reopen trigger are stored so
                // status can surface exactly what reopens it.
                // Returning to hypothesized clears the park.
                match status {
                    InvestigationStatus::Blocked | InvestigationStatus::Paused => {
                        let trigger = runtime::reopen_condition_for(&params.reason, &category);
                        runtime::park_lead(state, &params.lead_id, &params.reason, &trigger);
                    }
                    InvestigationStatus::Hypothesized => {
                        runtime::unpark_lead(state, &params.lead_id);
                    }
                    _ => {}
                }
                Ok(json!({"lead_id":params.lead_id,"status":params.status}))
            })?,
            "reopen" => runtime::update(&ctx.session_id, |state| {
                // Two recovery paths, one action: blocked/paused/
                // inconclusive leads clear with a reason alone (blocking
                // is not a verdict); concluded leads still demand fresh
                // evidence via the core reopen gate.
                let status = state
                    .research
                    .investigation
                    .leads()
                    .get(&params.lead_id)
                    .map(|lead| lead.status)
                    .ok_or_else(|| anyhow::anyhow!("unknown lead"))?;
                match status {
                    InvestigationStatus::Blocked
                    | InvestigationStatus::Paused
                    | InvestigationStatus::Inconclusive => {
                        state
                            .research
                            .investigation
                            .unblock(&params.lead_id, &params.reason)
                            .map_err(anyhow::Error::msg)?;
                    }
                    InvestigationStatus::Validated | InvestigationStatus::Rejected => {
                        ensure!(
                            !params.evidence_id.trim().is_empty(),
                            "reopening a concluded lead requires fresh evidence_id (a receipt recorded after the verdict); blocked/paused/inconclusive leads reopen with a reason alone"
                        );
                        state
                            .research
                            .investigation
                            .reopen(&params.lead_id, params.evidence_id.trim(), &params.reason)
                            .map_err(anyhow::Error::msg)?;
                    }
                    other => {
                        anyhow::bail!(
                            "lead is {other:?}, not blocked or concluded; nothing to reopen. Legal next states are named by a transition error, or use action=status"
                        );
                    }
                }
                // Reopen clears the park: dispatch readiness
                // refuses parked leads, and leaving the stamp
                // behind made a reopened lead undispatchable.
                runtime::unpark_lead(state, &params.lead_id);
                Ok(
                    json!({"lead_id":params.lead_id,"status":"hypothesized","next":"plan (if the experiment changed) then execute; evidence and history were retained"}),
                )
            })?,
            "reclassify" => runtime::update(&ctx.session_id, |state| {
                state
                    .research
                    .investigation
                    .reclassify_evidence(
                        &params.lead_id,
                        params.evidence_id.trim(),
                        params.supports,
                        &params.reason,
                    )
                    .map_err(anyhow::Error::msg)?;
                Ok(
                    json!({"lead_id":params.lead_id,"evidence_id":params.evidence_id,"supports":params.supports,"next":"contradiction resolved in history; verify can proceed once supporting evidence and proof are in place"}),
                )
            })?,
            "verify" => runtime::update(&ctx.session_id, |state| {
                ensure!(
                    !state
                        .research
                        .investigation
                        .leads()
                        .get(&params.lead_id)
                        .ok_or_else(|| anyhow::anyhow!("unknown lead"))?
                        .supporting
                        .iter()
                        .any(|id| state.invalid_measurements.contains(id)),
                    "invalid session measurements cannot validate a finding"
                );
                let proof = params
                    .proof
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("verify requires proof"))?;
                state
                    .research
                    .investigation
                    .validate(&params.lead_id, proof, &state.exchanges, &policy)
                    .map_err(anyhow::Error::msg)?;
                state.proofs.insert(params.lead_id.clone(), proof.clone());
                Ok(
                    json!({"lead_id":params.lead_id,"proof_gate":"passed","impact":"requires independent review"}),
                )
            })?,
            "group_root" => runtime::update(&ctx.session_id, |state| {
                state.record_root(
                    params
                        .root
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("group_root requires root"))?,
                )?;
                Ok(json!({"groups":state.dedup.groups()}))
            })?,
            "retest" => runtime::update(&ctx.session_id, |state| {
                ensure!(
                    state.proofs.contains_key(&params.lead_id),
                    "retest requires a prior proof-checked experiment"
                );
                let (evidence_id, auto_resolved) = resolve_retest_receipt(
                    state,
                    &ctx.session_id,
                    params.evidence_id.trim(),
                    &params.lead_id,
                )?;
                let receipt = require_call_receipt(
                    state,
                    &ctx.session_id,
                    &evidence_id,
                    &params.lead_id,
                    "retest",
                )?;
                ensure!(
                    receipt.finished
                        && !receipt.failed
                        && !state.invalid_measurements.contains(&evidence_id)
                        && evidence_id.ends_with(&format!(":{}:experiment", params.lead_id))
                        && !params.reason.trim().is_empty(),
                    "retest requires a completed, valid experiment receipt for this lead and deployment/control interpretation"
                );
                let lead = &state.research.investigation.leads()[&params.lead_id];
                ensure!(
                    !lead.supporting.contains(&evidence_id)
                        && !lead.contradicting.contains(&evidence_id),
                    "previously attached evidence is not an independent fix retest"
                );
                state.retests.insert(
                    params.lead_id.clone(),
                    format!(
                        "Observed, not independently verified: {} ({})",
                        params.reason, evidence_id
                    ),
                );
                Ok(json!({
                    "lead_id": params.lead_id,
                    "receipt_id": evidence_id,
                    "resolved_from": auto_resolved.then_some(params.evidence_id.as_str()),
                    "retest": "new observation recorded; no automatic fixed verdict"
                }))
            })?,
            other => anyhow::bail!(
                "unknown investigation action {other:?}. Valid actions: start, authorize, scope, status, audit, configure_session, hunt_status, rank, hunt_artifact, hunt_advance, ingest_directory, finalize_finding, block_finding, reject_finding, chain, classify_control, propose, plan, prioritize, next, execute, receipts, attach, record_attempt, reassess, resolve_reassessment, transition, reopen, reclassify, verify, group_root, retest, finding_template, export. Example: {{\"action\":\"status\"}}"
            ),
        };
        Ok(ToolOutput::new(serde_json::to_string(&response)?))
    }
}
