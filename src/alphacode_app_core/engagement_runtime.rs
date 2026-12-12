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
    /// The preflight record for this hunt: listeners enumerated,
    /// base paths probed, and one canary auth validation, all before
    /// the first identity was minted. Absent on guards configured
    /// before the preflight gate existed; `configure_session` requires
    /// it for new hunts.
    #[serde(default)]
    pub preflight: Option<crate::alphacode_security_core::preflight::PreflightRecord>,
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
        // The preflight gate: when a record is attached it must be
        // complete — listeners enumerated, base paths probed, one
        // canary returning 2xx. An incomplete record fails here with
        // the missing steps named, so a hunt cannot start on a
        // half-run preflight. (Whether a record is required at all is
        // decided by `require_preflight`, called from
        // `configure_session` for new hunts.)
        if let Some(preflight) = &self.preflight {
            ensure!(
                preflight.is_complete(),
                "preflight incomplete: {}",
                preflight.missing_steps().join("; ")
            );
        }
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

    /// The preflight gate for new hunts: a session guard may only be
    /// configured once the preflight procedure has run and completed.
    /// The measured failure was ~40 auth-transport probes and 8
    /// accidental identities minted against a listener that drops the
    /// `Authorization` header, while the working API listened
    /// elsewhere. The gate refuses the guard until listeners are
    /// enumerated, base paths probed, and one canary returns 2xx —
    /// the error names the missing steps so the agent can run them
    /// instead of guessing.
    pub fn require_preflight(&self) -> Result<()> {
        let Some(preflight) = &self.preflight else {
            return Err(anyhow::anyhow!(
                "preflight required before any identity is minted: no preflight record attached. \
                 Enumerate listeners, probe 2-3 candidate base paths, and validate auth with \
                 one canary request, then attach the record to the session guard."
            ));
        };
        ensure!(
            preflight.is_complete(),
            "preflight incomplete: {}",
            preflight.missing_steps().join("; ")
        );
        Ok(())
    }
}

/// A persisted adjudication verdict for one finding (R-9).
///
/// The decision path (`decide_hunt_finding`) computes these verdicts
/// but historically returned them only to the immediate caller, so the
/// run's metrics could never see them: the executor's scoreboard left
/// the false-positive and duplicate inputs untracked and the rates
/// absent. Recording the verdict at finalization makes the rates real.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredAdjudication {
    /// The adversarial review successfully disproved the finding.
    pub false_positive: bool,
    /// The finding was adjudicated a duplicate of this finding id.
    pub duplicate_of: Option<String>,
}

/// Adjudication counts for the metrics scoreboard, computed from the
/// stored verdicts and the findings' own duplicate status. Both counts
/// are `Some` whenever a runtime state was read — the store tracks
/// them, so a zero is a tracked zero, not an absence.
pub fn adjudication_counts(
    findings: &[crate::alphacode_security_core::Finding],
    adjudications: &BTreeMap<String, StoredAdjudication>,
) -> (Option<usize>, Option<usize>) {
    let mut false_positives = 0usize;
    let mut duplicate_ids = std::collections::BTreeSet::new();
    for (finding_id, verdict) in adjudications {
        if verdict.false_positive {
            false_positives += 1;
        }
        if verdict.duplicate_of.is_some() {
            duplicate_ids.insert(finding_id.clone());
        }
    }
    for finding in findings {
        if finding
            .duplicate_status
            .as_ref()
            .is_some_and(|status| status.is_duplicate)
        {
            duplicate_ids.insert(finding.id.clone());
        }
    }
    (Some(false_positives), Some(duplicate_ids.len()))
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
    /// Adjudication verdicts recorded at finding finalization (R-9),
    /// keyed by finding id. Persisted so the run's metrics can report
    /// real false-positive and duplicate rates.
    #[serde(default)]
    pub adjudications: BTreeMap<String, StoredAdjudication>,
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
        .join(format!(
            "{}.json",
            hex::encode(Sha256::digest(session.as_bytes()))
        )))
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
    let ledger_before = state.research.render_findings_ledger();
    let value = f(&mut state)?;
    state
        .research
        .investigation
        .check_integrity()
        .map_err(anyhow::Error::msg)?;
    crate::storage::write_json_fast(&path(session)?, &state)?;
    flush_findings_ledger(session, &state, &ledger_before);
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
        adjudications: BTreeMap::new(),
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
    crate::storage::write_json_fast(&path(session)?, &state)?;
    // The findings ledger exists from hunt start, not from whenever
    // the agent first remembers to write one: an empty render differs
    // from the empty baseline, so this always writes the initial file.
    flush_findings_ledger(session, &state, "");
    Ok(())
}

pub fn hunt_directory(session: &str) -> Result<PathBuf> {
    Ok(path(session)?.with_extension("").join("hunt"))
}

/// The human-facing findings ledger for a session's hunt: the same
/// hunt directory that already holds each finding's report bundle.
pub fn findings_ledger_path(session: &str) -> Result<PathBuf> {
    Ok(hunt_directory(session)?.join("FINDINGS.md"))
}

/// Write the session's current findings ledger to `path`.
fn write_findings_ledger(state: &EngagementRuntime, path: &std::path::Path) -> Result<()> {
    crate::alphacode_security_core::research_session::write_private_atomic(
        path,
        state.research.render_findings_ledger().as_bytes(),
    )?;
    Ok(())
}

/// Best-effort incremental export of the findings ledger.
///
/// The ledger used to exist only if the agent remembered to maintain
/// it, so hunts that were terminated mid-flight left no findings file
/// at all — the record of what had been proven died with the process
/// even though the engagement state itself was durable. This flush is
/// wired into the two points that already bracket every state change
/// (`ensure_started` and the `update` transaction): whenever the
/// rendered ledger differs from `rendered_before`, the file on disk is
/// brought up to date. Export is deliberately not part of the
/// transaction — a failed export warns and the state write stands,
/// because losing a finding from the durable state to save its
/// human-readable rendering would invert the priorities.
fn flush_findings_ledger(session: &str, state: &EngagementRuntime, rendered_before: &str) {
    if state.research.render_findings_ledger() == rendered_before {
        return;
    }
    let exported =
        findings_ledger_path(session).and_then(|path| write_findings_ledger(state, &path));
    if let Err(error) = exported {
        crate::logging::warn(&format!("findings ledger export failed: {error}"));
    }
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

/// The full decision bundle for one finding: the seven validation gates,
/// the adversarial review that tried to disprove it (with its confidence
/// adjustment applied), an independent arbitration verdict over that
/// review, and an evidence-capped severity assessment. This is the one
/// decision path every reporting surface consumes — before it existed,
/// the gates ran alone and the review, arbitration and severity layers
/// were test-only code that no hunt ever executed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FindingDecision {
    pub validation: crate::alphacode_security_core::validation::ValidationResult,
    pub arbitration: crate::alphacode_security_core::arbitration::VerifierVerdict,
    pub severity_assessment: crate::alphacode_security_core::SeverityAssessment,
}

/// Run the full decision path for a finding that already passed the
/// proof and scope gates in [`validate_hunt_finding`].
pub(crate) fn decide_hunt_finding(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<FindingDecision> {
    use crate::alphacode_security_core::{QualityControl, SeverityAssessment, VerifierVerdict};
    // Derive the finding's auth context from its proof exchange before any
    // consumer reads it: the adversarial review's IDOR disproof branch keys
    // on `auth_context == "unauthenticated"`, and the field otherwise sits
    // at its `"unknown"` initialiser forever. The caller's finding is not
    // mutated; the finalize path populates its own stored copy the same way.
    let mut finding = finding.clone();
    finding.populate_auth_context_from_proof();
    let finding = &finding;
    let mut validation = validate_hunt_finding(state, finding, policy)?;
    let review = QualityControl::adversarial_review(finding, &validation, "validation_engine");
    validation.final_confidence = QualityControl::apply_confidence_adjustment(
        validation.final_confidence,
        review.confidence_adjustment,
    );
    // The arbitration verdict is the second, independent opinion: the
    // proof gate already verified the finding against the recorded
    // exchanges (that is what `validate_hunt_finding` ensured), so
    // `reproduced` is true; the review supplies the disproof attempts
    // and alternative explanations the verdict weighs.
    let arbitration = VerifierVerdict::decide(
        finding.id.clone(),
        "adversarial_review".to_string(),
        true,
        review.alternative_explanations.clone(),
        review.attempted_disproof.clone(),
    );
    validation.adversarial_review = Some(review);
    let severity_assessment =
        SeverityAssessment::assess(&severity_input(state, finding, policy, &validation));
    Ok(FindingDecision {
        validation,
        arbitration,
        severity_assessment,
    })
}

/// Host of a URL or bare hostname, if the string parses as either.
fn host_of_url(value: &str) -> Option<String> {
    if let Ok(parsed) = url::Url::parse(value) {
        return parsed.host_str().map(str::to_string);
    }
    // Bare hostname without a scheme.
    let host = value.trim().trim_end_matches('/');
    if !host.is_empty() && !host.contains('/') && !host.contains(' ') {
        return Some(host.to_ascii_lowercase());
    }
    None
}

/// The operator's target root: the host of the first recorded exchange,
/// else the host of the first investigation lead's asset, else the hunt
/// objective itself. The operator's analyze handler reads the discovered
/// surface, not the root, so the fallback only labels the scope.
fn operator_target_root(state: &EngagementRuntime) -> String {
    for exchange in &state.exchanges {
        if let Some(host) = host_of_url(&exchange.url) {
            return host;
        }
    }
    for lead in state.research.investigation.leads().values() {
        if let Some(host) = host_of_url(&lead.asset) {
            return host;
        }
    }
    state.research.objective.clone()
}

/// Build the operator's view of the live hunt surface from recorded
/// exchanges (real request/response observations) and investigation
/// leads (assets under test). Endpoints carry their observed method,
/// path and status; `requires_auth` is set only on a 401/403, so an
/// endpoint is never assumed authenticated — the operator's
/// auth-bypass hypothesis fires only on observed evidence. Hosts come
/// from exchange URLs and lead assets.
fn operator_scope(state: &EngagementRuntime) -> crate::alphacode_security_core::LiveScope {
    use crate::alphacode_security_core::{
        DiscoveredEndpoint, DiscoveredHost, EngagementMode, LiveScope,
    };
    let mut scope = LiveScope::new(EngagementMode::BugBounty, operator_target_root(state));
    for exchange in &state.exchanges {
        let path = url::Url::parse(&exchange.url)
            .map(|parsed| parsed.path().to_string())
            .unwrap_or_default();
        scope.add_endpoint(DiscoveredEndpoint {
            url: exchange.url.clone(),
            method: exchange.method.clone(),
            path,
            status_code: Some(exchange.status),
            requires_auth: matches!(exchange.status, 401 | 403),
            discovered_by: exchange.source_tool.clone(),
            ..Default::default()
        });
        if let Some(host) = host_of_url(&exchange.url) {
            scope.add_host(DiscoveredHost {
                hostname: host,
                ip_addresses: Vec::new(),
                ports: Vec::new(),
                technologies: Vec::new(),
                services: Vec::new(),
            });
        }
    }
    for lead in state.research.investigation.leads().values() {
        if let Some(host) = host_of_url(&lead.asset) {
            scope.add_host(DiscoveredHost {
                hostname: host,
                ip_addresses: Vec::new(),
                ports: Vec::new(),
                technologies: Vec::new(),
                services: Vec::new(),
            });
        }
    }
    scope
}

/// Ask the security operator what to do next with the hunt's live
/// surface, following the `decide_hunt_finding` pattern: build a
/// `SecurityContext` from the runtime's own state and run one operator
/// action over it. `AnalyzeAndHypothesize` reads only the discovered
/// surface, so the context carries no hypotheses or findings of its
/// own — the operator derives its next actions and agent assignments
/// from the endpoints, hosts and technologies the hunt actually
/// recorded.
fn decide_hunt_step(
    state: &EngagementRuntime,
) -> Result<crate::alphacode_security_core::OperatorDecision> {
    use crate::alphacode_security_core::{OperatorAction, SecurityContext, SecurityOperator};
    let context = SecurityContext::new(
        state.research.session_id.clone(),
        state.research.objective.clone(),
        operator_scope(state),
    );
    Ok(SecurityOperator::decide(
        &context,
        OperatorAction::AnalyzeAndHypothesize,
    ))
}

/// Build the severity-assessment input from the finding, its recorded
/// proof and the installed program policy. The evidence tier is derived
/// conservatively: a verified, baseline-distinguished proof supports
/// `Reproduced`; `ImpactValidated` is granted only when the finding
/// itself records demonstrated impact — nothing here invents impact
/// the hunt did not establish, and without it the assessor's own
/// Medium cap applies.
fn severity_input(
    state: &EngagementRuntime,
    finding: &crate::alphacode_security_core::Finding,
    policy: &crate::alphacode_security_core::ScopePolicy,
    validation: &crate::alphacode_security_core::validation::ValidationResult,
) -> crate::alphacode_security_core::SeverityAssessmentInput {
    use crate::alphacode_security_core::{
        ProgramPolicy, SeverityAssessmentInput, SeverityEvidenceTier, category_natural_severity,
        duplicate_risk::KnownReport,
    };
    let demonstrated_impact = finding
        .impact
        .as_ref()
        .map(|impact| {
            [
                ("confidentiality", &impact.confidentiality),
                ("integrity", &impact.integrity),
                ("availability", &impact.availability),
                ("business impact", &impact.business_impact),
                ("affected users", &impact.affected_users),
                ("data sensitivity", &impact.data_sensitivity),
            ]
            .iter()
            .filter_map(|(label, value)| {
                value
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|value| format!("{label}: {value}"))
            })
            .collect::<Vec<_>>()
            .join("; ")
        })
        .unwrap_or_default();
    let evidence_tier = if demonstrated_impact.is_empty() {
        SeverityEvidenceTier::Reproduced
    } else {
        SeverityEvidenceTier::ImpactValidated
    };
    let mut preconditions = finding
        .reproduction
        .as_ref()
        .map(|reproduction| reproduction.preconditions.clone())
        .unwrap_or_default();
    if !finding.auth_context.is_empty() && finding.auth_context != "unknown" {
        preconditions.push(format!("auth context: {}", finding.auth_context));
    }
    SeverityAssessmentInput {
        evidence_tier,
        category_suggested_severity: Some(category_natural_severity(&finding.vuln_class)),
        underlying_defect: finding.title.clone(),
        preconditions,
        demonstrated_behavior: state
            .proofs
            .get(&finding.id)
            .map(|proof| proof.observed_behavior.clone())
            .unwrap_or_default(),
        demonstrated_impact,
        // Unverified consequences and mitigations ride on the finding's
        // notes under explicit prefixes — the same notes convention
        // `FindingReport::from_finding` already uses for "remediation:".
        // Notes without a prefix are observations, not chains, and are
        // never promoted into the assessment.
        hypothetical_impacts: finding
            .notes
            .iter()
            .filter_map(|note| {
                note.strip_prefix("chain:")
                    .or_else(|| note.strip_prefix("hypothetical:"))
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            })
            .collect(),
        mitigations: finding
            .notes
            .iter()
            .filter_map(|note| {
                note.strip_prefix("mitigation:")
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            })
            .collect(),
        rationale_basis: format!(
            "Assessed on the engagement decision path from the recorded proof; validation \
             gates {}/7 passed, final confidence {} after adversarial review.",
            validation.gates.iter().filter(|gate| gate.passed).count(),
            validation.final_confidence.as_str(),
        ),
        cvss: None,
        program_policy_context: None,
        candidate_title: Some(finding.title.clone()),
        candidate_endpoint: finding.endpoint.clone(),
        candidate_class: Some(finding.vuln_class.as_str().into_owned()),
        // Duplicate risk is scored against the run's own other findings:
        // the same root cause finalized twice is the duplicate a hunter
        // most needs flagged before submission.
        known_reports: state
            .research
            .findings
            .iter()
            .filter(|other| other.id != finding.id)
            .map(|other| KnownReport {
                title: other.title.clone(),
                endpoint: other.endpoint.clone().unwrap_or_default(),
                vuln_class: other.vuln_class.as_str().into_owned(),
                source: "this_run".to_string(),
            })
            .collect(),
        // The installed scope policy is the program policy the operator
        // actually supplied: its excluded classes are the program's
        // out-of-scope classes. No separate known-issue list exists in
        // the installed policy, so that gate stays empty rather than
        // being fabricated.
        program_policy: Some(ProgramPolicy {
            known_issue_classes: Vec::new(),
            out_of_scope_classes: policy.excluded_vuln_classes.clone(),
        }),
    }
}

pub fn ranked_hunt_queue(
    state: &EngagementRuntime,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Vec<crate::alphacode_security_core::probe_runtime::ProbeBudget> {
    use crate::alphacode_security_core::probe_runtime::ProbeBudget;
    let mut selected = std::collections::BTreeSet::new();
    let mut queue = Vec::new();
    while queue.len() < 12 {
        let next = state.research.investigation.next_matching_with_controls(
            policy,
            u32::MAX,
            u32::MAX,
            &state.controls,
            |lead| {
                lead.research.plan.as_ref().is_some_and(|plan| {
                    state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0)
                        < u32::from(plan.attempt_budget)
                }) && !state.parked.contains_key(&lead.id)
                    && !state.in_flight.contains_key(&lead.id)
                    && !selected.contains(&lead.id)
                    && state.plans.contains_key(&lead.id)
                    && state.controls.should_continue(&lead.asset, &lead.category)
            },
        );
        let Some(lead) = next else {
            break;
        };
        // A lead without a structured plan has no oracle to budget a probe
        // against; skip it instead of asserting the plan exists.
        let Some(experiment) = lead.research.plan.as_ref() else {
            continue;
        };
        selected.insert(lead.id.clone());
        queue.push(ProbeBudget {
            hypothesis_id: lead.id.clone(),
            oracle: experiment.success_oracle.clone(),
            counter_hypothesis: experiment.expected_secure_behavior.clone(),
            reopen_condition: experiment.reopen_condition.clone(),
            attempts_max: u32::from(experiment.attempt_budget),
            attempts: state.dispatch_attempts.get(&lead.id).copied().unwrap_or(0),
            parked: false,
            ttl: Default::default(),
        });
    }
    queue
}

/// Serialize the ranked hunt queue for publication. Ordering, scores and
/// per-entry rationales come from the priority engine's `rank` over each
/// lead's derived inputs — with the control-ledger verdict for the lead's
/// (asset, category) fed in, so a lead whose control already demonstrably
/// works is published deprioritized (with the rationale saying so) instead
/// of competing on its raw impact estimate alone.
fn scored_queue_entries(
    state: &EngagementRuntime,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Vec<serde_json::Value> {
    let queue = ranked_hunt_queue(state, policy);
    let inputs: Vec<(
        String,
        crate::alphacode_security_core::priority_score::PriorityInputs,
    )> = queue
        .iter()
        .filter_map(|entry| {
            let lead = &state.research.investigation.leads()[&entry.hypothesis_id];
            lead.priority_inputs(lead.control_ok(&state.controls))
                .map(|inputs| (entry.hypothesis_id.clone(), inputs))
        })
        .collect();
    let ranked = crate::alphacode_security_core::priority_score::rank(inputs);
    ranked
        .iter()
        .filter_map(|scored| {
            let entry = queue.iter().find(|e| e.hypothesis_id == scored.id)?;
            let mut value = serde_json::to_value(entry).ok()?;
            value["score"] = json!(scored.score);
            value["rationale"] = json!(scored.rationale);
            value["inadmissible"] = json!(scored.inadmissible);
            Some(value)
        })
        .collect()
}

pub fn refresh_hunt_queue(
    session: &str,
    policy: &crate::alphacode_security_core::ScopePolicy,
) -> Result<()> {
    update(session, |state| {
        let scored = scored_queue_entries(state, policy);
        state.active_queue = scored
            .iter()
            .filter_map(|value| value["hypothesis_id"].as_str().map(str::to_string))
            .collect();
        crate::alphacode_security_core::research_session::write_private_atomic(
            &hunt_directory(session)?.join("hypotheses.json"),
            &serde_json::to_vec_pretty(&scored)?,
        )?;
        // The operator's next-step decision rides alongside the ranked
        // queue so the live loop reads both on every refresh: which
        // boundary to test next, which skills to load, which specialist
        // agent to spawn — derived from the surface the hunt actually
        // recorded, not from a stale plan.
        let decision = decide_hunt_step(state)?;
        crate::alphacode_security_core::research_session::write_private_atomic(
            &hunt_directory(session)?.join("operator_decision.json"),
            &serde_json::to_vec_pretty(&decision)?,
        )?;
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
                "assets":policy.in_scope.iter().map(serde_json::to_string).collect::<std::result::Result<Vec<_>, _>>()?,
                "exclusions":policy.out_of_scope.iter().map(serde_json::to_string).collect::<std::result::Result<Vec<_>, _>>()?,
                "methods":["tool-specific authorization gates"],
                "limits":{"requests_per_second":policy.max_rate_rps,"concurrency":policy.max_concurrent},
                "policy_hash":hex::encode(Sha256::digest(serde_json::to_vec(policy)?)), "policy":policy
            }))?)?;
        }
        HuntPhase::Rank => {
            let scored = scored_queue_entries(state, policy);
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
            let mut decisions = Vec::new();
            for finding in &state.research.findings {
                let decision = decide_hunt_finding(state, finding, policy)?;
                let gates: [bool; 7] = decision
                    .validation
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
                decisions.push(decision);
            }
            phase.write_artifact("validation.json", &serde_json::to_vec_pretty(&results)?)?;
            // The full decision bundle (adversarial review, arbitration
            // verdict, severity assessment) rides alongside the gate
            // booleans, whose file shape other phases parse back.
            phase.write_artifact("decisions.json", &serde_json::to_vec_pretty(&decisions)?)?;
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
                let decision = decide_hunt_finding(state, finding, policy)?;
                ensure!(
                    decision.validation.overall_passed,
                    "finding validation failed"
                );
                // A finding the adversarial review successfully disproved
                // does not ship, however the gates scored it: surviving
                // scrutiny is the report's bar, not just passing gates.
                if let Some(review) = &decision.validation.adversarial_review {
                    ensure!(
                        !review.disproof_successful,
                        "finding {} failed adversarial review: {}",
                        finding.id,
                        review.verdict
                    );
                }
                ensure!(
                    finding.is_reportable(&state.exchanges),
                    "finding {} is not reportable against captured exchanges",
                    finding.id
                );
                // The reported severity is the assessed one — capped by
                // the evidence actually recorded — not the severity the
                // finding was filed with.
                let assessment = &decision.severity_assessment;
                // The engagement report leads with the structured
                // analysis and the quality review, not a raw JSON dump:
                // a reader should learn what was demonstrated, how the
                // severity was reached, and whether the report passed
                // review without parsing the finding record. The record
                // itself is preserved as a machine artifact alongside
                // the per-finding report.
                let analysis =
                    crate::alphacode_security_core::FindingAnalysis::build(finding, assessment);
                report.push_str(&format!(
                    "## {} ({})\n\nEndpoint: {}\n\n",
                    finding.title,
                    assessment.proposed.as_str(),
                    finding.endpoint.as_deref().unwrap_or("unknown")
                ));
                report.push_str(&format!("{}\n\n", analysis.headline()));
                report.push_str(&format!(
                    "Arbitration: {:?}\n\nSeverity rationale: {}\n\n",
                    decision.arbitration.final_verdict, assessment.rationale
                ));
                if !assessment.evidence_needed_for_higher.is_empty() {
                    report.push_str(&format!(
                        "Evidence needed for a higher severity: {}\n\n",
                        assessment.evidence_needed_for_higher.join("; ")
                    ));
                }
                let id = hex::encode(Sha256::digest(finding.id.as_bytes()));
                let evidence_and_logs = state
                    .proofs
                    .get(&finding.id)
                    .map(|proof| {
                        format!(
                            "Expected: {}\nObserved: {}",
                            proof.expected_behavior, proof.observed_behavior
                        )
                    })
                    .unwrap_or_default();
                let finding_report = crate::alphacode_security_core::FindingReport::from_finding(
                    finding,
                    "1",
                    assessment.clone(),
                    finding.title.clone(),
                    evidence_and_logs,
                );
                let review = crate::alphacode_security_core::ReportReview::review_report(
                    &finding_report,
                    &analysis,
                );
                report.push_str(&format!(
                    "Report quality review: {:?} ({} issue(s)). Full review in the \
                     per-finding report.\n\n",
                    review.readiness,
                    review.issues.len()
                ));
                let mut per_finding = finding_report.render_adaptive();
                per_finding.push_str(&review.render_markdown());
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase.root().join("findings").join(&id).join("report.md"),
                    per_finding.as_bytes(),
                )?;
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase.root().join("findings").join(&id).join("finding.json"),
                    &serde_json::to_vec_pretty(finding)?,
                )?;
                crate::alphacode_security_core::research_session::write_private_atomic(
                    &phase
                        .root()
                        .join("findings")
                        .join(&id)
                        .join("analysis.json"),
                    &serde_json::to_vec_pretty(&analysis)?,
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
    let key = hex::encode(Sha256::digest(format!(
        "{}:{}:{}",
        input["session"],
        input["method"]
            .as_str()
            .unwrap_or("GET")
            .to_ascii_uppercase(),
        url
    )));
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
        receipt.sha256 = Some(hex::encode(Sha256::digest(output.as_bytes())));
        if state.setup_intents.values().any(|id| id == call) && !failed {
            let captured = HttpExchange::parse_http_transcript(tool, input, output)
                .and_then(|exchange| exchange.response_body)
                .unwrap_or_else(|| output.into());
            let secret_path = hunt_directory(session)?.join("secrets").join(format!(
                "{}.json",
                hex::encode(Sha256::digest(call.as_bytes()))
            ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjudication_counts_reads_stored_verdicts_and_finding_status() {
        use crate::alphacode_security_core::{DuplicateStatus, VulnerabilityClass};

        let mut dup_finding = crate::alphacode_security_core::Finding::new(
            "f-dup".to_string(),
            "dup".to_string(),
            VulnerabilityClass::Xss,
            "example.com".to_string(),
        );
        dup_finding.duplicate_status = Some(DuplicateStatus {
            is_duplicate: true,
            duplicate_of: Some("f-root".to_string()),
            confidence: 0.9,
            reasoning: "same root cause".to_string(),
        });
        let plain_finding = crate::alphacode_security_core::Finding::new(
            "f-plain".to_string(),
            "plain".to_string(),
            VulnerabilityClass::Xss,
            "example.com".to_string(),
        );
        let mut adjudications = BTreeMap::new();
        adjudications.insert(
            "f-fp".to_string(),
            StoredAdjudication {
                false_positive: true,
                duplicate_of: None,
            },
        );
        // The same finding adjudicated in the map as well as carrying
        // its own duplicate status must count once.
        adjudications.insert(
            "f-dup".to_string(),
            StoredAdjudication {
                false_positive: false,
                duplicate_of: Some("f-root".to_string()),
            },
        );
        let (false_positives, duplicates) =
            adjudication_counts(&[dup_finding, plain_finding], &adjudications);
        assert_eq!(false_positives, Some(1));
        assert_eq!(duplicates, Some(1));

        // No verdicts at all is a tracked zero, not an absence.
        let (false_positives, duplicates) = adjudication_counts(&[], &BTreeMap::new());
        assert_eq!(false_positives, Some(0));
        assert_eq!(duplicates, Some(0));
    }

    /// A runtime with the given recorded exchanges, mirroring
    /// `ensure_started`'s literal (there is no constructor).
    fn runtime_with_exchanges(exchanges: Vec<HttpExchange>) -> EngagementRuntime {
        EngagementRuntime {
            version: 1,
            policy: None,
            research: ResearchSession::new("test-session", "hunt example.com"),
            ledger: ResourceLedger::default(),
            calls: BTreeMap::new(),
            exchanges,
            plans: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            proofs: BTreeMap::new(),
            dedup: Deduplicator::new(),
            root_candidates: Vec::new(),
            adjudications: BTreeMap::new(),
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
        }
    }

    fn exchange(url: &str, status: u16) -> HttpExchange {
        HttpExchange {
            method: "GET".to_string(),
            url: url.to_string(),
            request_body: None,
            status,
            response_headers: Vec::new(),
            response_body: None,
            request_header_names: Vec::new(),
            source_tool: "httpflow".to_string(),
        }
    }

    /// The findings ledger export writes the rendered ledger, and the
    /// render-change signal the incremental flush keys on actually
    /// moves when a finding is recorded — the two halves of the wiring
    /// that keeps FINDINGS.md in step with the durable state.
    #[test]
    fn findings_ledger_export_tracks_recorded_findings() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("FINDINGS.md");
        let mut state = runtime_with_exchanges(vec![]);

        // Hunt start: the initial (empty) ledger is written.
        write_findings_ledger(&state, &path).expect("initial ledger writes");
        let initial = std::fs::read_to_string(&path).expect("ledger readable");
        assert!(initial.contains("None. No finding has passed the evidence gate."));

        // Recording a finding changes the render; re-exporting brings
        // the file up to date without the agent remembering anything.
        let before = state.research.render_findings_ledger();
        state
            .research
            .add_finding(crate::alphacode_security_core::Finding::new(
                "f-ledger".to_string(),
                "SQL injection in /search".to_string(),
                crate::alphacode_security_core::VulnerabilityClass::SqlInjection,
                "https://example.com".to_string(),
            ));
        assert_ne!(state.research.render_findings_ledger(), before);
        write_findings_ledger(&state, &path).expect("updated ledger writes");
        let updated = std::fs::read_to_string(&path).expect("ledger readable");
        assert!(updated.contains("f-ledger"));
    }

    /// The operator's next-step decision reads the surface the hunt
    /// actually recorded: one observed endpoint yields the
    /// authorization-boundary hypothesis and its specialist agent.
    #[test]
    fn operator_decision_follows_the_recorded_surface() {
        let state = runtime_with_exchanges(vec![exchange("https://example.com/api/users", 200)]);
        let decision = decide_hunt_step(&state).expect("operator decides");
        assert_eq!(decision.action, "analyze");
        assert_eq!(
            decision.details,
            "Analysis of 1 endpoints, 1 hosts, 0 technologies"
        );
        assert_eq!(
            decision.next_actions,
            vec![
                "Prioritize object and action boundaries for authorization tests using permitted accounts and controls"
                    .to_string()
            ]
        );
        assert_eq!(decision.agents_to_spawn.len(), 1);
        assert_eq!(decision.agents_to_spawn[0].agent_type, "analysis");
        assert_eq!(
            decision.agents_to_spawn[0].task,
            "Authorization boundary testing"
        );
        assert_eq!(decision.agents_to_spawn[0].priority, 1);
        assert!(!decision.skills_to_load.is_empty());
    }

    /// A 401 is observed evidence of an auth boundary, so the decision
    /// adds the authentication-bypass hypothesis beside the
    /// authorization one — never on an assumed-auth endpoint.
    #[test]
    fn operator_decision_adds_auth_bypass_only_on_observed_401() {
        let state = runtime_with_exchanges(vec![exchange("https://example.com/admin", 401)]);
        let decision = decide_hunt_step(&state).expect("operator decides");
        assert_eq!(decision.next_actions.len(), 2);
        assert!(
            decision
                .next_actions
                .iter()
                .any(|action| action.contains("authentication bypass")),
            "401 endpoint must yield an auth-bypass hypothesis: {:?}",
            decision.next_actions
        );
        assert_eq!(decision.agents_to_spawn.len(), 2);
    }
}
