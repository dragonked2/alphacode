//! One durable authority for the live agent's security investigations.
//! Tool execution remains behind Registry; this store never grants scope.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::alphacode_security_core::{
    DedupCandidate, Deduplicator, HttpExchange, ProofObject, ResearchSession, ResourceLedger,
};

static TRANSACTION: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallReceipt {
    pub tool: String,
    pub finished: bool,
    pub failed: bool,
    pub sha256: Option<String>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlannedCall {
    pub tool: String,
    pub input: Value,
}

fn default_hunt_budget() -> u64 {
    10800
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionGuard {
    pub provision: crate::alphacode_security_core::engagement::ProvisionRecord,
    pub canary: PlannedCall,
    pub expected_status: u16,
    pub body_contains: String,
    #[serde(default)]
    pub identity_pointer: String,
    #[serde(default)]
    pub totp: Option<crate::alphacode_security_core::totp::TotpRefresh>,
    #[serde(default)]
    pub identity_headers: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub identity_refreshes: BTreeMap<String, PlannedCall>,
    #[serde(default)]
    pub identity_totp: BTreeMap<String, crate::alphacode_security_core::totp::TotpRefresh>,
    #[serde(default)]
    pub refresh_token_pointer: Option<String>,
    #[serde(default)]
    pub refresh_token_header: Option<String>,
    #[serde(default)]
    pub refresh_token_prefix: String,
    pub refresh: Option<PlannedCall>,
    #[serde(default = "default_hunt_budget")]
    pub time_budget_seconds: u64,
}
impl SessionGuard {
    pub fn for_session(&self, session: &str) -> Result<Self> {
        let identity = self
            .provision
            .identities
            .iter()
            .find(|identity| identity.session_reference == session)
            .ok_or_else(|| anyhow::anyhow!("request must use an owned named session"))?;
        let mut guard = self.clone();
        guard.canary.input["session"] = json!(session);
        if let Some(headers) = self.identity_headers.get(&identity.identity_id) {
            guard.canary.input["headers"] = serde_json::to_value(headers)?;
        }
        if let Some(refresh) = self.identity_refreshes.get(&identity.identity_id) {
            guard.refresh = Some(refresh.clone());
        }
        if let Some(refresh) = &mut guard.refresh {
            refresh.input["session"] = json!(session);
        }
        if let Some(totp) = self.identity_totp.get(&identity.identity_id) {
            guard.totp = Some(totp.clone());
        }
        Ok(guard)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.time_budget_seconds > 0 && self.time_budget_seconds <= 86400,
            "hunt time budget must be 1..86400 seconds"
        );
        ensure!(
            self.provision.identities.len() == 2,
            "guarded harness requires exactly two owned fixture sessions"
        );
        ensure!(
            self.identity_pointer.starts_with('/'),
            "canary identity_pointer must identify the authenticated account in its JSON response"
        );
        ensure!(
            self.canary.input["session"]
                .as_str()
                .is_some_and(|session| self
                    .provision
                    .identities
                    .iter()
                    .any(|identity| identity.session_reference == session)),
            "canary must use one of the two owned named sessions"
        );
        ensure!(
            self.provision.validate(),
            "two distinct owned identities and passing fixture self-test required"
        );
        ensure!(
            self.canary.input["action"]
                .as_str()
                .is_none_or(|action| action == "request")
                && self.canary.tool == "httpflow"
                && matches!(
                    self.canary.input["method"].as_str().unwrap_or("GET"),
                    "GET" | "HEAD"
                ),
            "canary must be a read-only httpflow request"
        );
        ensure!(
            (200..300).contains(&self.expected_status) && !self.body_contains.trim().is_empty(),
            "canary requires a success status and discriminating response marker"
        );
        ensure!(
            self.refresh
                .as_ref()
                .is_none_or(|call| call.tool == "httpflow"),
            "refresh must use the scoped HTTP client"
        );
        if let Some(pointer) = &self.refresh_token_pointer {
            ensure!(
                pointer.starts_with('/'),
                "refresh token pointer must be a JSON pointer"
            );
            ensure!(
                self.refresh.is_some() || !self.identity_refreshes.is_empty(),
                "token binding requires a refresh call"
            );
        }
        if let Some(totp) = &self.totp {
            totp.code(0).map_err(anyhow::Error::msg)?;
            ensure!(
                self.refresh
                    .as_ref()
                    .and_then(|call| call.input["body"].as_str())
                    .is_some_and(|body| body.contains("{{TOTP}}")),
                "TOTP requires a refresh body with a {{TOTP}} placeholder"
            );
        }
        if let Some(refresh) = &self.refresh {
            let url = refresh.input["url"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("refresh URL required"))?;
            let url = url::Url::parse(url)?;
            ensure!(
                !url.path()
                    .split('/')
                    .any(|part| ["setup", "rotate", "reset"]
                        .contains(&part.to_ascii_lowercase().as_str())),
                "one-shot setup/rotation/reset cannot be a refresh endpoint"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EngagementRuntime {
    pub version: u32,
    #[serde(default)]
    pub policy: Option<crate::alphacode_security_core::ScopePolicy>,
    pub research: ResearchSession,
    pub ledger: ResourceLedger,
    pub calls: BTreeMap<String, CallReceipt>,
    pub exchanges: Vec<HttpExchange>,
    pub plans: BTreeMap<String, PlannedCall>,
    #[serde(default)]
    pub in_flight: BTreeMap<String, String>,
    pub proofs: BTreeMap<String, ProofObject>,
    #[serde(skip)]
    pub dedup: Deduplicator,
    #[serde(default)]
    pub root_candidates: Vec<DedupCandidate>,
    /// Retests are new observations, never inferred from a patch or timeout.
    pub retests: BTreeMap<String, String>,
    #[serde(default)]
    pub session_guard: Option<SessionGuard>,
    #[serde(default)]
    pub controls: crate::alphacode_security_core::control_ledger::ControlLedger,
    #[serde(default)]
    pub coverage: crate::alphacode_security_core::gap_audit::GapAudit,
    #[serde(default)]
    pub invalid_measurements: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub phase_started_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    pub dispatch_attempts: BTreeMap<String, u32>,
    #[serde(default)]
    pub bundles: crate::alphacode_security_core::js_mine::BundleInventory,
    #[serde(default)]
    pub dns: Vec<crate::alphacode_security_core::dns_watch::DnsObservation>,
    #[serde(default)]
    pub active_queue: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub setup_intents: BTreeMap<String, String>,
    #[serde(default)]
    pub parked: BTreeMap<String, chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    pub session_headers: BTreeMap<String, BTreeMap<String, String>>,
}

pub fn path(session: &str) -> Result<PathBuf> {
    Ok(crate::storage::alphacode_dir()?
        .join("engagements")
        .join(format!("{:x}.json", Sha256::digest(session.as_bytes()))))
}

pub fn read(session: &str) -> Result<Option<EngagementRuntime>> {
    let path = path(session)?;
    if !path.exists() {
        return Ok(None);
    }
    let mut state: EngagementRuntime = crate::storage::read_json(&path)?;
    ensure!(
        state.version == 1 && state.research.session_id == session,
        "engagement checkpoint version or session mismatch"
    );
    state
        .research
        .investigation
        .check_integrity()
        .map_err(anyhow::Error::msg)?;
    for candidate in &state.root_candidates {
        state.dedup.submit(candidate.clone());
    }
    Ok(Some(state))
}

pub fn update<T>(session: &str, f: impl FnOnce(&mut EngagementRuntime) -> Result<T>) -> Result<T> {
    let _guard = TRANSACTION
        .lock()
        .map_err(|_| anyhow::anyhow!("engagement transaction poisoned"))?;
    let mut state = read(session)?
        .ok_or_else(|| anyhow::anyhow!("no engagement; start investigation first"))?;
    let value = f(&mut state)?;
    state
        .research
        .investigation
        .check_integrity()
        .map_err(anyhow::Error::msg)?;
    crate::storage::write_json_fast(&path(session)?, &state)?;
    Ok(value)
}

pub fn ensure_started(session: &str, objective: &str) -> Result<()> {
    let _guard = TRANSACTION
        .lock()
        .map_err(|_| anyhow::anyhow!("engagement transaction poisoned"))?;
    if read(session)?.is_some() {
        return Ok(());
    }
    let state = EngagementRuntime {
        version: 1,
        policy: None,
        research: ResearchSession::new(session, objective),
        ledger: ResourceLedger::default(),
        calls: BTreeMap::new(),
        exchanges: Vec::new(),
        plans: BTreeMap::new(),
        in_flight: BTreeMap::new(),
        proofs: BTreeMap::new(),
        dedup: Deduplicator::new(),
        root_candidates: Vec::new(),
        retests: BTreeMap::new(),
        session_guard: None,
        controls: Default::default(),
        coverage: Default::default(),
        invalid_measurements: Default::default(),
        phase_started_at: None,
        dispatch_attempts: Default::default(),
        bundles: Default::default(),
        dns: Default::default(),
        active_queue: Default::default(),
        setup_intents: Default::default(),
        parked: Default::default(),
        session_headers: Default::default(),
    };
    crate::storage::write_json_fast(&path(session)?, &state)
}

pub fn hunt_directory(session: &str) -> Result<PathBuf> {
    Ok(path(session)?.with_extension("").join("hunt"))
}
pub fn hunt_phase(session: &str) -> Result<crate::alphacode_security_core::engagement::Engagement> {
    let root = hunt_directory(session)?;
    if root.join("phase.json").exists() {
        crate::alphacode_security_core::engagement::Engagement::resume(root)
            .map_err(anyhow::Error::msg)
    } else {
        Ok(crate::alphacode_security_core::engagement::Engagement::new(
            root,
        ))
    }
}

fn validate_hunt_finding(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<crate::alphacode_security_core::validation::ValidationResult> {
    use crate::alphacode_security_core::{
        EngagementMode, LiveScope, ScopeDecision, SecurityContext, ValidationEngine,
    };
    ensure!(
        state.proofs.contains_key(&finding.id) && finding.is_reportable(&state.exchanges),
        "finding needs independently recorded proof"
    );
    ensure!(
        !policy
            .excluded_vuln_classes
            .iter()
            .any(|class| class == finding.vuln_class.as_str().as_ref()),
        "finding class is excluded by the installed policy"
    );
    let endpoint = finding
        .endpoint
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("finding endpoint required"))?;
    ensure!(
        matches!(
            crate::alphacode_security_core::decide(policy, endpoint),
            ScopeDecision::Allowed { .. }
        ),
        "finding endpoint outside installed scope"
    );
    let context = SecurityContext::new(
        state.research.session_id.clone(),
        state.research.objective.clone(),
        LiveScope::new(EngagementMode::BugBounty, endpoint.into()),
    );
    Ok(ValidationEngine::validate(finding, &context))
}

pub fn ranked_hunt_queue(
    state: &EngagementRuntime,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Vec<crate::alphacode_security_core::probe_runtime::ProbeBudget> {
    use crate::alphacode_security_core::probe_runtime::ProbeBudget;
    let mut selected = std::collections::BTreeSet::new();
    let mut queue = Vec::new();
    while queue.len() < 12 {
        let next = state
            .research
            .investigation
            .next_matching(policy, u32::MAX, u32::MAX, |lead| {
                lead.research.plan.as_ref().is_some_and(|plan| {
                    state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0)
                        < u32::from(plan.attempt_budget)
                }) && !state.parked.contains_key(&lead.id)
                    && !state.in_flight.contains_key(&lead.id)
                    && !selected.contains(&lead.id)
                    && state.plans.contains_key(&lead.id)
                    && state.controls.should_continue(&lead.asset, &lead.category)
            });
        let Some(lead) = next else {
            break;
        };
        let experiment = lead.research.plan.as_ref().expect("structured plan");
        selected.insert(lead.id.clone());
        queue.push(ProbeBudget {
            hypothesis_id: lead.id.clone(),
            oracle: experiment.success_oracle.clone(),
            counter_hypothesis: experiment.expected_secure_behavior.clone(),
            reopen_condition: experiment.reopen_condition.clone(),
            attempts_max: u32::from(experiment.attempt_budget),
            attempts: state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0),
            parked: false,
        });
    }
    queue
}

pub fn refresh_hunt_queue(
    session: &str,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<()> {
    update(session, |state| {
        let queue = ranked_hunt_queue(state, policy);
        let scored: Vec<_> = queue
            .iter()
            .map(|entry| {
                let mut value = serde_json::to_value(entry).expect("serializable budget");
                value["score"] = json!(
                    state.research.investigation.leads()[&entry.hypothesis_id].priority_score()
                );
                value
            })
            .collect();
        crate::alphacode_security_core::research_session::write_private_atomic(
            &hunt_directory(session)?.join("hypotheses.json"),
            &serde_json::to_vec_pretty(&scored)?,
        )?;
        state.active_queue = queue.into_iter().map(|entry| entry.hypothesis_id).collect();
        Ok(())
    })
}

/// Build phase exits from the authoritative runtime, never supplied pass flags.
pub fn publish_hunt_phase(
    state: &EngagementRuntime,
    phase: &crate::alphacode_security_core::engagement::Engagement,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<()> {
    use crate::alphacode_security_core::{
        engagement::{DemonstratedEdge, FindingValidation, HuntPhase},
        gap_audit::{CellState, CoverageRow},
    };
    match phase.phase() {
        HuntPhase::Scope => {
            ensure!(
                !policy.in_scope.is_empty(),
                "operator-installed scope required"
            );
            phase.write_artifact("scope.json", &serde_json::to_vec_pretty(&json!({
                "assets":policy.in_scope.iter().map(|rule| serde_json::to_string(rule).expect("serializable pattern")).collect::<Vec<_>>(),
                "exclusions":policy.out_of_scope.iter().map(|rule| serde_json::to_string(rule).expect("serializable pattern")).collect::<Vec<_>>(),
                "methods":["tool-specific authorization gates"],
                "limits":{"requests_per_second":policy.max_rate_rps,"concurrency":policy.max_concurrent},
                "policy_hash":format!("{:x}", Sha256::digest(serde_json::to_vec(policy)?)), "policy":policy
            }))?)?;
        }
        HuntPhase::Rank => {
            let queue = ranked_hunt_queue(state, policy);
            let scored: Vec<_> = queue
                .iter()
                .map(|entry| {
                    let mut value = serde_json::to_value(entry).expect("serializable budget");
                    value["score"] = json!(
                        state.research.investigation.leads()[&entry.hypothesis_id].priority_score()
                    );
                    value
                })
                .collect();
            phase.write_artifact("hypotheses.json", &serde_json::to_vec_pretty(&scored)?)?;
            crate::alphacode_security_core::research_session::write_private_atomic(
                &phase.root().join("hypotheses-all.json"),
                &serde_json::to_vec_pretty(state.research.investigation.leads())?,
            )?;
        }
        HuntPhase::Probe => {
            let mut lines = String::new();
            for cell in state.coverage.planned_cells() {
                if !matches!(
                    cell.state,
                    CellState::TestedHolds | CellState::TestedFails | CellState::Invalid
                ) {
                    continue;
                }
                if let Some(lead) = state
                    .research
                    .investigation
                    .leads()
                    .values()
                    .find(|lead| lead.asset == cell.surface && lead.category == cell.class)
                {
                    let valid = cell.state != CellState::Invalid;
                    let row = CoverageRow {
                        hypothesis_id: lead.id.clone(),
                        cell,
                        canary_before: valid,
                        canary_after: valid,
                    };
                    lines.push_str(&serde_json::to_string(&row)?);
                    lines.push('\n');
                }
            }
            if lines.is_empty() {
                lines.push('\n');
            }
            phase.write_artifact("coverage.jsonl", lines.as_bytes())?;
            let parked: Vec<_> = state.active_queue.iter().filter_map(|id| {
                let lead = &state.research.investigation.leads()[id];
                let plan = lead.research.plan.as_ref()?;
                state.controls.should_continue(&lead.asset, &lead.category).then(|| json!({"hypothesis_id":id,"parked":true,"attempts":state.dispatch_attempts.get(id).copied().unwrap_or(0),"attempts_max":plan.attempt_budget,"oracle":plan.success_oracle,"reopen_condition":plan.reopen_condition}))
            }).collect();
            crate::alphacode_security_core::research_session::write_private_atomic(
                &phase.root().join("parked.json"),
                &serde_json::to_vec_pretty(&parked)?,
            )?;
        }
        HuntPhase::Validate => {
            let mut results = Vec::new();
            for finding in &state.research.findings {
                let validation = validate_hunt_finding(state, finding, policy)?;
                let gates: [bool; 7] = validation
                    .gates
                    .iter()
                    .map(|gate| gate.passed)
                    .collect::<Vec<_>>()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("validation engine must produce seven gates"))?;
                results.push(FindingValidation {
                    finding_id: finding.id.clone(),
                    gates,
                });
            }
            phase.write_artifact("validation.json", &serde_json::to_vec_pretty(&results)?)?;
        }
        HuntPhase::Chain => {
            let mut records = Vec::new();
            for finding in &state.research.findings {
                let edges: Vec<_> = state
                    .research
                    .investigation
                    .chain_transitions()
                    .iter()
                    .filter(|edge| edge.from == finding.id)
                    .collect();
                ensure!(
                    edges.len() == 1,
                    "finding {} requires exactly one independent impact edge",
                    finding.id
                );
                records.push(DemonstratedEdge {
                    finding_id: finding.id.clone(),
                    evidence_reference: edges[0]
                        .evidence
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(","),
                    demonstrated: true,
                });
            }
            phase.write_artifact("chains.json", &serde_json::to_vec_pretty(&records)?)?;
        }
        HuntPhase::Report => {
            let gaps = std::fs::read_to_string(phase.root().join("gaps.md"))?;
            let mut report = format!("# Engagement report\n\n{}\n\n", state.research.objective);
            for finding in &state.research.findings {
                ensure!(
                    validate_hunt_finding(state, finding, policy)?.overall_passed,
                    "finding validation failed"
                );
                ensure!(
                    finding.is_reportable(&state.exchanges),
                    "finding {} is not reportable against captured exchanges",
                    finding.id
                );
                report.push_str(&format!(
                    "## {} ({})\n\nEndpoint: {}\n\n",
                    finding.title,
                    finding.severity.as_str(),
                    finding.endpoint.as_deref().unwrap_or("unknown")
                ));
                report.push_str(&serde_json::to_string_pretty(finding)?);
                report.push_str("\n\n");
                let id = format!("{:x}", Sha256::digest(finding.id.as_bytes()));
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase.root().join("findings").join(id).join("report.md"),
                    serde_json::to_string_pretty(finding)?.as_bytes(),
                )?;
            }
            report.push_str(&gaps);
            phase.write_artifact("report.md", report.as_bytes())?;
        }
        _ => {}
    }
    Ok(())
}

/// Reserve named one-shot setup operations durably before dispatch. A failed
/// request remains uncertain; it is never silently retried after resume.
pub fn reserve_setup(session: &str, call: &str, input: &Value) -> Result<()> {
    let Some(mut url) = input["url"]
        .as_str()
        .and_then(|url| url::Url::parse(url).ok())
    else {
        return Ok(());
    };
    if matches!(
        input["method"].as_str().unwrap_or("GET"),
        "GET" | "HEAD" | "OPTIONS"
    ) || !url
        .path()
        .split('/')
        .any(|part| ["setup", "rotate", "reset"].contains(&part.to_ascii_lowercase().as_str()))
    {
        return Ok(());
    }
    if read(session)?.is_none_or(|state| state.session_guard.is_none()) {
        return Ok(());
    }
    url.set_query(None);
    url.set_fragment(None);
    let key = format!(
        "{:x}",
        Sha256::digest(format!(
            "{}:{}:{}",
            input["session"],
            input["method"]
                .as_str()
                .unwrap_or("GET")
                .to_ascii_uppercase(),
            url
        ))
    );
    update(session, |state| {
        ensure!(
            !state.setup_intents.contains_key(&key),
            "one-shot setup already attempted; reconcile saved secret/state instead of rotating it again"
        );
        state.setup_intents.insert(key, call.into());
        Ok(())
    })
}

/// Guarded sessions cannot bypass hypothesis dispatch with direct HTTP calls.
pub fn authorize_guarded_call(session: &str, call: &str, tool: &str, input: &Value) -> Result<()> {
    let Some(state) = read(session)? else {
        return Ok(());
    };
    if state.session_guard.is_some() && tool == "browser" {
        ensure!(
            matches!(
                input["human_gate"].as_str(),
                Some("captcha" | "turnstile" | "mfa" | "sso")
            ),
            "guarded hunts quarantine browser use to explicit human-gated steps"
        );
        let action = input["action"].as_str().unwrap_or("");
        ensure!(
            matches!(
                crate::tool::normalize_browser_action(action),
                "open"
                    | "click"
                    | "type"
                    | "press"
                    | "screenshot"
                    | "get_content"
                    | "interactables"
                    | "wait"
            ),
            "general scripts and protocol commands are quarantined in guarded hunting"
        );
    }
    if state.session_guard.is_none() || tool != "httpflow" {
        return Ok(());
    }
    ensure!(
        state.in_flight.values().any(|experiment| call == experiment
            || [
                ":before:canary:0",
                ":before:canary:1",
                ":before:refresh",
                ":after:canary:0",
                ":after:canary:1",
                ":after:refresh"
            ]
            .iter()
            .any(|suffix| call == format!("{experiment}{suffix}"))),
        "guarded engagement HTTP requests must carry a dispatched hypothesis id; use investigation execute"
    );
    Ok(())
}

/// Reserve before side effects. An interrupted receipt stays indeterminate on resume.
pub fn reserve(session: &str, call: &str, tool: &str) -> Result<bool> {
    if tool == "investigation" || read(session)?.is_none() {
        return Ok(false);
    }
    update(session, |state| {
        ensure!(
            !state.calls.contains_key(call),
            "tool call already recorded or indeterminate; reconcile before replay"
        );
        ensure!(
            state.calls.len() < 10_000,
            "engagement receipt limit reached; checkpoint before continuing"
        );
        state.ledger.tool_calls = state.ledger.tool_calls.saturating_add(1);
        state.calls.insert(
            call.into(),
            CallReceipt {
                tool: tool.into(),
                finished: false,
                failed: false,
                sha256: None,
                elapsed_ms: 0,
                completed_at: None,
            },
        );
        Ok(true)
    })
}

pub fn restore_scope(session: &str) -> Result<()> {
    if crate::tool::scope::session_scope_policy(session).is_none()
        && let Some(policy) = read(session)?.and_then(|state| state.policy)
    {
        crate::tool::scope::set_session_scope(session, Some(policy));
    }
    Ok(())
}

pub fn observe(
    session: &str,
    call: &str,
    tool: &str,
    input: &Value,
    output: &str,
    failed: bool,
    elapsed_ms: u64,
) -> Result<()> {
    update(session, |state| {
        let receipt = state
            .calls
            .get_mut(call)
            .ok_or_else(|| anyhow::anyhow!("missing reserved tool receipt"))?;
        ensure!(
            !receipt.finished && receipt.tool == tool,
            "receipt is already complete or tool mismatches"
        );
        receipt.finished = true;
        receipt.failed = failed;
        receipt.elapsed_ms = elapsed_ms;
        receipt.completed_at = Some(chrono::Utc::now().to_rfc3339());
        receipt.sha256 = Some(format!("{:x}", Sha256::digest(output.as_bytes())));
        if state.setup_intents.values().any(|id| id == call) && !failed {
            let captured = HttpExchange::parse_http_transcript(tool, input, output)
                .and_then(|exchange| exchange.response_body)
                .unwrap_or_else(|| output.into());
            let secret_path = hunt_directory(session)?
                .join("secrets")
                .join(format!("{:x}.json", Sha256::digest(call.as_bytes())));
            crate::alphacode_security_core::research_session::write_private_atomic(
                &secret_path,
                &serde_json::to_vec(&json!({"call_id":call,"response":captured}))?,
            )?;
        }

        if !failed
            && tool == "httpflow"
            && let Some(exchange) = HttpExchange::parse_http_transcript(tool, input, output)
            && matches!(exchange.status, 521 | 526 | 530)
            && let Ok(url) = url::Url::parse(&exchange.url)
            && let Some(host) = url.host_str()
        {
            if let Some(row) = state
                .dns
                .iter_mut()
                .find(|row| row.host.eq_ignore_ascii_case(host))
            {
                row.edge_status = Some(exchange.status);
            } else {
                state
                    .dns
                    .push(crate::alphacode_security_core::dns_watch::DnsObservation {
                        host: host.into(),
                        cname: None,
                        cname_resolution:
                            crate::alphacode_security_core::dns_watch::Resolution::Failed(
                                "edge error is not DNS evidence".into(),
                            ),
                        edge_status: Some(exchange.status),
                    });
            }
        }
        if !failed && tool == "dnsx" {
            crate::alphacode_security_core::dns_watch::ingest_dnsx(&mut state.dns, output);
            for candidate in crate::alphacode_security_core::dns_watch::candidates(&state.dns) {
                state.coverage.plan_surface(&candidate.host);
                state
                    .research
                    .investigation
                    .discover(&candidate.host, "dnsx");
                if !state.research.investigation.leads().values().any(|lead| {
                    lead.asset == candidate.host && lead.category == "dangling_dns_takeover"
                }) && let Ok(id) = state.research.investigation.propose(
                    &candidate.host,
                    "dangling_dns_takeover",
                    "CNAME destination is NXDOMAIN; provider ownership oracle required",
                ) {
                    state
                        .research
                        .investigation
                        .prioritize(&id, 80, 100, 20, 10)
                        .map_err(anyhow::Error::msg)?;
                }
            }
        }
        if !failed
            && input["url"]
                .as_str()
                .and_then(|url| url::Url::parse(url).ok())
                .is_some_and(|url| url.path().ends_with(".js"))
        {
            let mined = crate::alphacode_security_core::js_mine::mine(output);
            state.bundles.endpoints.extend(mined.endpoints);
            state.bundles.hosts.extend(mined.hosts);
            state.bundles.parameters.extend(mined.parameters);
            state.bundles.feature_flags.extend(mined.feature_flags);
            state
                .bundles
                .state_bearing_verbs
                .extend(mined.state_bearing_verbs);
        }
        if failed {
            state.research.record_tool_failure(
                tool,
                call,
                "tool execution failed; inspect the session transcript",
                chrono::Utc::now(),
            );
        } else if tool == "httpflow"
            && state.session_guard.is_none()
            && !state.in_flight.values().any(|id| id == call)
            && let Some(exchange) = HttpExchange::parse_http_transcript(tool, input, output)
        {
            let is_new = !state
                .exchanges
                .iter()
                .any(|prior| prior.matches_observed(&exchange));
            if is_new {
                state.research.investigation.discover(&exchange.url, tool);
                state.exchanges.push(exchange);
            }
        }
        Ok(())
    })
}

impl EngagementRuntime {
    pub fn summary(&self) -> Value {
        let investigation = &self.research.investigation;
        let mut lead_states = std::collections::BTreeMap::new();
        for lead in investigation.leads().values() {
            *lead_states
                .entry(format!("{:?}", lead.status).to_lowercase())
                .or_insert(0usize) += 1;
        }
        let gap_samples: Vec<_> = investigation
            .coverage_gaps()
            .into_iter()
            .take(5)
            .map(|a| a.locator.clone())
            .collect();
        let pending_reassessments = investigation
            .leads()
            .values()
            .filter(|l| l.research.reassessment_pending())
            .count();
        json!({
            "session_id": self.research.session_id,
            "objective": self.research.objective,
            "assets": investigation.assets().len(),
            "leads": investigation.leads().len(),
            "lead_states": lead_states,
            "coverage_gaps": gap_samples.len(),
            "coverage_gap_samples": gap_samples,
            "pending_reassessments": pending_reassessments,
            "chains": investigation.chain_transitions().len(),
            "tool_calls": self.ledger.tool_calls,
            "tool_call_budget": self.ledger.tool_call_budget,
            "indeterminate_calls": self
                .calls
                .iter()
                .filter(|(_, r)| !r.finished)
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            "observed_exchanges": self.exchanges.len(),
            "proof_checked_experiments": self.proofs.keys().collect::<Vec<_>>(),
            "root_cause_groups": self.dedup.groups(),
            "retests": self.retests,
            "coverage_gaps_markdown": self.coverage.to_markdown(),
            "invalid_measurements": self.invalid_measurements,
            "parked_hypotheses": self.parked,
            "bundle_inventory": self.bundles,
            "takeover_candidates": crate::alphacode_security_core::dns_watch::candidates(&self.dns),
            "research_summary": investigation.research_summary(),
            "interpretation": "Proof checks record controlled differentials, not confirmed impact or complete coverage. Use gaps, blocked reasons, and reassessments to adapt next steps."
        })
    }

    pub fn record_root(&mut self, candidate: DedupCandidate) -> Result<()> {
        ensure!(
            self.proofs.contains_key(&candidate.finding_id),
            "root grouping requires a proof-checked investigation ID"
        );
        ensure!(
            self.dedup.disposition_of(&candidate.finding_id).is_none(),
            "root grouping already recorded for this finding"
        );
        self.root_candidates.push(candidate.clone());
        self.dedup.submit(candidate);
        Ok(())
    }
}
