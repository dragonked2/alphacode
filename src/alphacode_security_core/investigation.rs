//! Durable, deterministic investigation relationships for the live hunt runtime.
//! This module performs no network requests and never infers authorization.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::proof::{HttpExchange, ProofObject};
use super::scope_gate::{ScopeDecision, ScopePolicy, decide, normalize_host};

mod experiments;
pub use experiments::{
    AttemptOutcome, ClueStage, ClueStep, ExperimentAttempt, ExperimentPlan, LeadResearch,
    NegativeCause, Reassessment, ReassessmentDisposition, RequestProfile, TestDimension,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvestigationStatus {
    Discovered,
    Hypothesized,
    Investigating,
    Validated,
    Rejected,
    Blocked,
    Supported,
    Inconclusive,
    Paused,
}

impl InvestigationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Hypothesized => "hypothesized",
            Self::Investigating => "investigating",
            Self::Validated => "validated",
            Self::Rejected => "rejected",
            Self::Blocked => "blocked",
            Self::Supported => "supported",
            Self::Inconclusive => "inconclusive",
            Self::Paused => "paused",
        }
    }

    /// The complete `transition` matrix. Dedicated gates stay dedicated:
    /// `Validated` is reached only through `validate` (proof gate) and a
    /// concluded (`Validated`/`Rejected`) lead returns only through
    /// `reopen` with fresh evidence. Every non-concluded state can reach
    /// `Hypothesized` again: a lead blocked by a tool failure, a scope
    /// mismatch, or a credential wall must be recoverable with a reason
    /// alone — requiring fresh proof to unblock a lead whose blocker was
    /// "the tool failed" made blocked leads unrecoverable in live hunts.
    pub fn legal_transitions(self) -> &'static [InvestigationStatus] {
        use InvestigationStatus::*;
        match self {
            Discovered => &[Hypothesized, Blocked, Paused, Inconclusive],
            Hypothesized => &[Investigating, Blocked, Paused, Inconclusive],
            Investigating => &[Hypothesized, Rejected, Blocked, Paused, Inconclusive],
            Supported => &[Investigating, Hypothesized, Blocked, Paused, Inconclusive],
            Blocked => &[Hypothesized, Paused, Inconclusive],
            Paused => &[Hypothesized, Blocked, Inconclusive],
            Inconclusive => &[Hypothesized, Blocked, Paused],
            Validated | Rejected => &[],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SurfaceAsset {
    pub locator: String,
    pub sources: BTreeSet<String>,
    pub first_seen: String,
    pub last_seen: String,
}

/// Relationships describe observations, never inherited permission.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SurfaceRelationship {
    pub from: String,
    pub to: String,
    pub relation: String,
    pub evidence_id: String,
}

/// Reference a redacted artifact, not a raw response, cookie or credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvestigationEvidence {
    pub id: String,
    pub source: String,
    pub artifact: String,
    pub sha256: String,
    pub collected_at: String,
    pub redacted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InvestigationLead {
    pub id: String,
    pub asset: String,
    pub category: String,
    pub status: InvestigationStatus,
    pub identity: Option<String>,
    pub preconditions: Vec<String>,
    pub expected_secure_behavior: String,
    pub suspected_behavior: String,
    pub verification_steps: Vec<String>,
    pub supporting: BTreeSet<String>,
    pub contradicting: BTreeSet<String>,
    pub blocker: Option<String>,
    pub disposition: Option<String>,
    /// Observable effects are distinct from independently established security impact.
    #[serde(default)]
    pub observed_effects: Vec<String>,
    pub demonstrated_impact: Vec<String>,
    pub plausible_impact: Vec<String>,
    /// Integer utility units make ranking stable across platforms.
    pub information_gain: u32,
    pub impact_potential: u32,
    pub cost: u32,
    pub risk: u32,
    pub history: Vec<InvestigationTransition>,
    /// Structured experiment history augments this lead, not a second authority.
    #[serde(default)]
    pub research: LeadResearch,
}

/// Planning-estimate defaults (information_gain, impact_potential,
/// cost) derived from the class profile: impact tier sets the ceiling,
/// oracle strength the information yield, state depth the cost.
fn ev_defaults(category: &str) -> (u32, u32, u32) {
    use super::effort_planner::{ImpactTier, OracleStrength, StateDepth};
    let (impact, depth, oracle) = super::gap_audit::class_cell_profile(category);
    let impact_potential = match impact {
        ImpactTier::Critical => 100,
        ImpactTier::Severe => 80,
        ImpactTier::Serious => 60,
        ImpactTier::Limited => 35,
        ImpactTier::Negligible => 10,
    };
    let information_gain = match oracle {
        OracleStrength::Direct => 90,
        OracleStrength::StateReadback => 65,
        OracleStrength::SideChannel => 40,
        OracleStrength::None => 10,
    };
    let cost = match depth {
        StateDepth::Stateless => 10,
        StateDepth::Authenticated => 35,
        StateDepth::MultiActor => 60,
        StateDepth::Lifecycle => 85,
    };
    (information_gain, impact_potential, cost)
}

impl InvestigationLead {
    /// Whether the control ledger has already established that the control
    /// for this lead's (asset, category) works. A working control is the
    /// ×0.3 deprioritizer in the priority formula: re-testing a control
    /// that demonstrably holds is near-wasted budget. `should_continue`
    /// cannot answer this — it also returns false for defeated controls,
    /// which are the opposite of "control OK" — so the verdict is read
    /// from the record's outcome directly.
    pub fn control_ok(&self, controls: &super::control_ledger::ControlLedger) -> bool {
        controls
            .get(&self.asset, &self.category)
            .is_some_and(|record| {
                record.outcome == super::control_ledger::ControlOutcome::ControlWorks
            })
    }

    /// Build the priority inputs from the lead's own state.
    ///
    /// `reachability` and `state_sufficiency` used to be hard-coded to
    /// 1.0, which claimed every planned lead was fully reachable with
    /// sufficient fixtures — the formula's two main discounts never
    /// fired. They are now derived from what the lead actually records:
    /// a set blocker means the precondition is not currently reachable;
    /// a controlled identity (on the lead or in the plan's request
    /// profile) means the actor side is in hand; blocked attempts are
    /// direct evidence the state was insufficient; unmet preconditions
    /// with no supporting evidence yet mean fixtures are still owed.
    pub fn priority_inputs(
        &self,
        control_ok: bool,
    ) -> Option<super::priority_score::PriorityInputs> {
        // Unplanned leads still score: requiring a plan first made the
        // whole unplanned queue invisible (score 0), so breadth seeding
        // never competed with the first planned lead.
        let plan = self.research.plan.as_ref();
        let actor_label = plan.and_then(|plan| plan.request.actor_label.as_ref());
        let reachability = if self.blocker.is_some() {
            0.25
        } else if self.identity.is_some() || actor_label.is_some() {
            1.0
        } else {
            0.6
        };
        let state_sufficiency = if self
            .research
            .attempts
            .iter()
            .any(|attempt| attempt.outcome == AttemptOutcome::Blocked)
        {
            0.3
        } else if !self.preconditions.is_empty() && self.supporting.is_empty() {
            0.6
        } else {
            1.0
        };
        Some(super::priority_score::PriorityInputs {
            impact: (f64::from(self.impact_potential) / 20.0).clamp(1.0, 5.0),
            reachability,
            state_sufficiency,
            // Live differential evidence is the strongest yield signal
            // a lead can carry: Supported status and each supporting
            // record raise expected yield, so depth on a warm lead
            // outranks fresh breadth instead of tying with it.
            evidence_yield: ((f64::from(self.information_gain) / 100.0)
                + if self.status == InvestigationStatus::Supported {
                    0.35
                } else {
                    0.0
                }
                + (self.supporting.len() as f64 * 0.08).min(0.32))
            .clamp(0.0, 1.0),
            cost: f64::from(self.cost) / (f64::from(self.cost) + 100.0),
            setup_debt: f64::from(self.risk) / (f64::from(self.risk) + 100.0),
            touches_state: actor_label.is_some()
                || [
                    "auth",
                    "session",
                    "money",
                    "payment",
                    "monetary",
                    "mfa",
                    "revocation",
                    "kyc",
                ]
                .iter()
                .any(|class| self.category.to_ascii_lowercase().contains(class)),
            control_ok,
            has_oracle: plan.is_some_and(|plan| !plan.success_oracle.trim().is_empty()),
        })
    }

    pub fn priority_score(&self) -> f64 {
        self.priority_score_with_control(false)
    }

    /// Priority score with the control-ledger verdict for this lead's
    /// (asset, category) fed into the formula. Callers that hold the
    /// ledger (the engagement runtime) use this; the plain
    /// [`Self::priority_score`] remains for callers that cannot see it.
    pub fn priority_score_with_control(&self, control_ok: bool) -> f64 {
        let Some(inputs) = self.priority_inputs(control_ok) else {
            return 0.0;
        };
        super::priority_score::score(&inputs).0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InvestigationTransition {
    pub from: InvestigationStatus,
    pub to: InvestigationStatus,
    pub reason: String,
    pub evidence: BTreeSet<String>,
    pub at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedTransition {
    pub from: String,
    pub to: String,
    pub prerequisite: String,
    pub capability: String,
    pub evidence: BTreeSet<String>,
    pub verified_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InvestigationIntelligence {
    assets: BTreeMap<String, SurfaceAsset>,
    relationships: BTreeSet<SurfaceRelationship>,
    evidence: BTreeMap<String, InvestigationEvidence>,
    leads: BTreeMap<String, InvestigationLead>,
    chain_transitions: Vec<VerifiedTransition>,
    #[serde(default)]
    validation_captures: BTreeMap<String, String>,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Queries/fragments/userinfo are deliberately excluded from persisted locators.
/// Query variants must be distinguished by redacted evidence, not secret values.
pub(crate) fn canonical_asset(input: &str) -> Option<String> {
    if input.contains("://") {
        let mut url = url::Url::parse(input).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return None;
        }
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        url.set_query(None);
        url.set_fragment(None);
        Some(url.to_string())
    } else {
        normalize_host(input)
    }
}

fn capture_fingerprint(capture: &HttpExchange) -> Result<String, String> {
    // Reimporting through another tool or changing method/header casing is
    // still the same experiment, not independent transition evidence.
    let mut headers: Vec<_> = capture
        .response_headers
        .iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), value))
        .collect();
    headers.sort();
    let bytes = serde_json::to_vec(&(
        capture.method.to_ascii_uppercase(),
        &capture.url,
        &capture.request_body,
        capture.status,
        headers,
        &capture.response_body,
    ))
    .map_err(|e| e.to_string())?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

impl InvestigationIntelligence {
    /// Detect broken cross-references before replacing a live engagement on resume.
    pub fn check_integrity(&self) -> Result<(), String> {
        for (id, lead) in &self.leads {
            if id != &lead.id
                || !self.assets.contains_key(&lead.asset)
                || lead
                    .supporting
                    .intersection(&lead.contradicting)
                    .next()
                    .is_some()
                || lead
                    .supporting
                    .union(&lead.contradicting)
                    .any(|id| !self.evidence.contains_key(id))
            {
                return Err("investigation snapshot has broken lead references".into());
            }
            if lead.status == InvestigationStatus::Validated
                && !self.validation_captures.contains_key(id)
            {
                return Err("validated investigation is missing its capture fingerprint".into());
            }
            if lead.status == InvestigationStatus::Blocked
                && lead.blocker.as_deref().is_none_or(|s| s.trim().is_empty())
            {
                return Err("blocked investigation is missing its reason".into());
            }
            self.check_research_integrity(lead)?;
        }
        for edge in &self.relationships {
            if !self.assets.contains_key(&edge.from)
                || !self.assets.contains_key(&edge.to)
                || !self.evidence.contains_key(&edge.evidence_id)
            {
                return Err("investigation snapshot has broken asset relationships".into());
            }
        }
        for edge in &self.chain_transitions {
            if [&edge.from, &edge.to].iter().any(|id| {
                self.leads
                    .get(*id)
                    .is_none_or(|lead| lead.status != InvestigationStatus::Validated)
            }) || edge.evidence.is_empty()
                || edge
                    .evidence
                    .iter()
                    .any(|id| !self.evidence.contains_key(id))
            {
                return Err("investigation snapshot has broken chain references".into());
            }
        }
        Ok(())
    }

    fn check_research_integrity(&self, lead: &InvestigationLead) -> Result<(), String> {
        let evidence_ids = self.evidence.keys().cloned().collect();
        lead.research.check_integrity(&evidence_ids)
    }

    pub fn assets(&self) -> &BTreeMap<String, SurfaceAsset> {
        &self.assets
    }

    pub fn leads(&self) -> &BTreeMap<String, InvestigationLead> {
        &self.leads
    }

    /// Whether an evidence artifact has been registered in the durable
    /// investigation ledger. This distinguishes an executed receipt from an
    /// evidence record that was actually captured and hashed.
    pub fn has_evidence(&self, id: &str) -> bool {
        self.evidence.contains_key(id)
    }

    /// Look up immutable provenance for a previously attached artifact.
    pub fn evidence(&self, id: &str) -> Option<&InvestigationEvidence> {
        self.evidence.get(id)
    }

    pub fn chain_transitions(&self) -> &[VerifiedTransition] {
        &self.chain_transitions
    }

    /// Merge discovery provenance, retaining the earliest observation.
    pub fn discover(&mut self, locator: &str, source: &str) -> Option<String> {
        if source.trim().is_empty() {
            return None;
        }
        let key = canonical_asset(locator)?;
        let at = now();
        let asset = self
            .assets
            .entry(key.clone())
            .or_insert_with(|| SurfaceAsset {
                locator: key.clone(),
                sources: BTreeSet::new(),
                first_seen: at.clone(),
                last_seen: at.clone(),
            });
        asset.sources.insert(source.to_string());
        asset.last_seen = at;
        Some(key)
    }

    /// Immutable evidence identities prevent silently rewriting an old decision.
    pub fn record_evidence(&mut self, mut item: InvestigationEvidence) -> Result<bool, String> {
        if item.id.trim().is_empty()
            || item.source.trim().is_empty()
            || item.artifact.trim().is_empty()
            || chrono::DateTime::parse_from_rfc3339(&item.collected_at).is_err()
            || !item.redacted
            || item.sha256.len() != 64
            || !item.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("evidence requires provenance, timestamp, redaction and SHA-256".into());
        }
        item.sha256.make_ascii_lowercase();
        if let Some(old) = self.evidence.get(&item.id) {
            return if old == &item {
                Ok(false)
            } else {
                Err("evidence identity is immutable".into())
            };
        }
        self.evidence.insert(item.id.clone(), item);
        Ok(true)
    }

    pub fn relate(&mut self, edge: SurfaceRelationship) -> Result<bool, String> {
        if !self.assets.contains_key(&edge.from)
            || !self.assets.contains_key(&edge.to)
            || !self.evidence.contains_key(&edge.evidence_id)
            || edge.relation.trim().is_empty()
        {
            return Err("relationship requires known assets and evidence".into());
        }
        Ok(self.relationships.insert(edge))
    }

    /// Stable semantic identity suppresses duplicate leads across tools/retries.
    pub fn propose(&mut self, asset: &str, category: &str, claim: &str) -> Result<String, String> {
        let asset = canonical_asset(asset).ok_or(
            "invalid asset: provide a discovered in-scope asset as a full URL (https://host/path) or a hostname. Do not pass placeholders or empty values."
        )?;
        let mut missing = Vec::new();
        if category.trim().is_empty() {
            missing.push("category (e.g. idor, authz, sqli, ssrf, xss)");
        }
        if claim.trim().is_empty() {
            missing.push("claim (concrete falsifiable hypothesis)");
        }
        if !missing.is_empty() {
            return Err(format!(
                "propose requires: {}. Example: action=propose asset=\"https://target.tld/api/users/1\" category=\"idor\" claim=\"user A can read user B object by changing ID\"",
                missing.join(", ")
            ));
        }
        if !self.assets.contains_key(&asset) {
            return Err(format!(
                "unknown asset `{asset}`. propose requires an asset already known to the engagement. Register/discover the asset first (action=scope/start with in-scope assets, or use an asset returned by status/scope), then retry propose with that exact asset."
            ));
        }
        let identity = serde_json::to_vec(&(&asset, category.trim(), claim.trim()))
            .map_err(|e| e.to_string())?;
        let id = format!("lead:{}", hex::encode(Sha256::digest(identity)));
        self.leads
            .entry(id.clone())
            .or_insert_with(|| InvestigationLead {
                id: id.clone(),
                asset,
                category: category.trim().into(),
                status: InvestigationStatus::Discovered,
                identity: None,
                preconditions: Vec::new(),
                expected_secure_behavior: String::new(),
                suspected_behavior: claim.trim().into(),
                verification_steps: Vec::new(),
                supporting: BTreeSet::new(),
                contradicting: BTreeSet::new(),
                blocker: None,
                disposition: None,
                observed_effects: Vec::new(),
                demonstrated_impact: Vec::new(),
                plausible_impact: Vec::new(),
                // EV defaults from the class profile, not degenerate
                // 1/1/1: every lead used to score identically, so the
                // priority engine ranked by insertion order. The model
                // can still override via action=prioritize.
                information_gain: ev_defaults(category.trim()).0,
                impact_potential: ev_defaults(category.trim()).1,
                cost: ev_defaults(category.trim()).2,
                risk: 0,
                history: Vec::new(),
                research: LeadResearch::default(),
            });
        Ok(id)
    }

    /// Configure an experiment without exposing mutable lifecycle/evidence fields.
    pub fn plan(
        &mut self,
        id: &str,
        expected: String,
        steps: Vec<String>,
        identity: Option<String>,
        preconditions: Vec<String>,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if !matches!(
            lead.status,
            InvestigationStatus::Discovered
                | InvestigationStatus::Hypothesized
                | InvestigationStatus::Investigating
                | InvestigationStatus::Blocked
                | InvestigationStatus::Paused
                | InvestigationStatus::Inconclusive
        ) {
            return Err("cannot change an active or concluded experiment; transition an investigating lead to hypothesized/paused first, or reopen a concluded lead with fresh evidence".into());
        }
        if expected.trim().is_empty()
            || steps.is_empty()
            || steps.iter().any(|s| s.trim().is_empty())
        {
            return Err(
                "plan requires non-empty secure behavior and at least one non-empty verification step".into(),
            );
        }
        lead.expected_secure_behavior = expected;
        lead.verification_steps = steps;
        lead.identity = identity;
        lead.preconditions = preconditions;
        Ok(())
    }

    /// Add the bounded differential-test plan to a lead. A plan records intent
    /// and controls; it does not authorize requests. Execution still requires
    /// the explicit scope-checked transition to `Investigating`.
    pub fn set_experiment_plan(&mut self, id: &str, plan: ExperimentPlan) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if matches!(
            lead.status,
            InvestigationStatus::Validated | InvestigationStatus::Rejected
        ) {
            return Err("reopen a concluded lead before changing its experiment plan".into());
        }
        lead.research.set_plan(plan)
    }

    /// Record a completed attempt and attach only its evidence-backed outcome
    /// to the parent lead. The attempt is committed first; evidence references
    /// and opposite dispositions are checked before either record is changed.
    pub fn record_experiment_attempt(
        &mut self,
        id: &str,
        attempt: ExperimentAttempt,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if lead.status != InvestigationStatus::Investigating {
            return Err(format!(
                "experiment attempts require an authorized active investigation; lead is {}. If blocked/paused/inconclusive, action=reopen (reason only, no new proof) returns it to hypothesized, then action=execute dispatches it into investigating. Dispatch also needs operator scope: install a grant with `alphacode bugbounty --print-token --scope <host-or-url>` and authorize, or start `alphacode run` with ALPHACODE_RUN_SCOPE set. `--print-token` installs the grant file; it does not itself activate a lead.",
                lead.status.as_str()
            ));
        }
        if attempt
            .evidence_ids
            .iter()
            .any(|evidence_id| !self.evidence.contains_key(evidence_id))
        {
            return Err("experiment attempt references unknown evidence".into());
        }
        let opposite = match attempt.outcome {
            AttemptOutcome::Supports => &lead.contradicting,
            AttemptOutcome::Contradicts => &lead.supporting,
            _ => return lead.research.record_attempt(attempt),
        };
        if attempt
            .evidence_ids
            .iter()
            .any(|evidence_id| opposite.contains(evidence_id))
        {
            return Err("experiment evidence already has the opposite disposition".into());
        }

        let outcome = attempt.outcome;
        let evidence_ids = attempt.evidence_ids.clone();
        lead.research.record_attempt(attempt)?;
        match outcome {
            AttemptOutcome::Supports => lead.supporting.extend(evidence_ids),
            AttemptOutcome::Contradicts => lead.contradicting.extend(evidence_ids),
            _ => unreachable!("non-evidential outcomes returned before this point"),
        }
        Ok(())
    }

    /// Append a clue step only when its cited artifacts are in the immutable
    /// evidence store for this investigation.
    pub fn record_research_clue(&mut self, id: &str, clue: ClueStep) -> Result<(), String> {
        if clue
            .evidence_ids
            .iter()
            .any(|evidence_id| !self.evidence.contains_key(evidence_id))
        {
            return Err("research clue references unknown evidence".into());
        }
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if matches!(
            lead.status,
            InvestigationStatus::Validated | InvestigationStatus::Rejected
        ) {
            return Err("reopen a concluded lead before adding a clue".into());
        }
        lead.research.record_clue(clue)
    }

    /// Ask for a checkpoint over known attempts. This is a research workflow
    /// gate, not a finding verdict or a change to the lead's security status.
    pub fn request_reassessment(
        &mut self,
        id: &str,
        reviewed_attempts: BTreeSet<String>,
        cause: NegativeCause,
        reason: String,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if lead.status != InvestigationStatus::Investigating {
            return Err(format!(
                "reassessment requires an active investigation; lead is {}. Recover blocked/paused/inconclusive via action=reopen (reason only) or transition to hypothesized, then action=execute; reassess only checkpoints attempts from the current active run",
                lead.status.as_str()
            ));
        }
        lead.research
            .request_reassessment(reviewed_attempts, cause, reason, now())
    }

    pub fn resolve_reassessment(
        &mut self,
        id: &str,
        disposition: ReassessmentDisposition,
        decision: String,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        // Hypothesized is accepted so a lead blocked mid-reassessment can
        // be unblocked (reopen) and have its checkpoint resolved; without
        // this, pending-reassessment + blocked was a circular deadlock
        // (resolve needs investigating, execute refuses while pending).
        if !matches!(
            lead.status,
            InvestigationStatus::Investigating | InvestigationStatus::Hypothesized
        ) {
            return Err(format!(
                "reassessment resolution requires an active investigation; lead is {}. Recover blocked/paused/inconclusive via action=reopen first, then resolve",
                lead.status.as_str()
            ));
        }
        lead.research
            .resolve_reassessment(disposition, decision, now())
    }

    pub fn attach_evidence(
        &mut self,
        id: &str,
        evidence_id: &str,
        supports: bool,
    ) -> Result<bool, String> {
        if !self.evidence.contains_key(evidence_id) {
            return Err("unknown evidence".into());
        }
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if matches!(
            lead.status,
            InvestigationStatus::Validated | InvestigationStatus::Rejected
        ) {
            return Err("reopen a concluded lead before changing its evidence".into());
        }
        if (if supports {
            &lead.contradicting
        } else {
            &lead.supporting
        })
        .contains(evidence_id)
        {
            return Err("evidence already has the opposite disposition".into());
        }
        Ok((if supports {
            &mut lead.supporting
        } else {
            &mut lead.contradicting
        })
        .insert(evidence_id.into()))
    }

    fn change(lead: &mut InvestigationLead, to: InvestigationStatus, reason: &str) {
        lead.history.push(InvestigationTransition {
            from: lead.status,
            to,
            reason: reason.into(),
            evidence: lead
                .supporting
                .union(&lead.contradicting)
                .cloned()
                .collect(),
            at: now(),
        });
        lead.status = to;
        lead.disposition = Some(reason.into());
        lead.blocker = (to == InvestigationStatus::Blocked).then(|| reason.into());
    }

    /// Only an explicit matching allow rule authorizes an investigation.
    pub fn transition(
        &mut self,
        id: &str,
        to: InvestigationStatus,
        reason: &str,
        policy: &ScopePolicy,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if reason.trim().is_empty() {
            return Err("transition needs a reason".into());
        }
        if lead.research.reassessment_pending() {
            return Err("resolve the pending reassessment before changing lead status".into());
        }
        if !lead.status.legal_transitions().contains(&to) {
            let legal: Vec<&str> = lead
                .status
                .legal_transitions()
                .iter()
                .map(|status| status.as_str())
                .collect();
            return Err(format!(
                "illegal investigation transition {} -> {}; legal next states from {}: [{}]. \
                 Validated is reached only via action=verify (proof gate); a validated/rejected \
                 lead returns only via action=reopen with fresh evidence; a blocked/paused/\
                 inconclusive lead recovers via transition to hypothesized (reason only, no \
                 new proof required)",
                lead.status.as_str(),
                to.as_str(),
                lead.status.as_str(),
                legal.join(", ")
            ));
        }
        if to == InvestigationStatus::Hypothesized
            && (lead.expected_secure_behavior.is_empty() || lead.verification_steps.is_empty())
        {
            return Err(
                "hypothesis needs a discriminating experiment: call action=plan with expected \
                 secure behavior and verification steps first (plan is accepted from \
                 discovered/blocked/paused/inconclusive and moves the lead to hypothesized)"
                    .into(),
            );
        }
        if to == InvestigationStatus::Investigating
            && !matches!(decide(policy, &lead.asset), ScopeDecision::Allowed { .. })
        {
            return Err("asset lacks explicit authorization".into());
        }
        if to == InvestigationStatus::Rejected && lead.contradicting.is_empty() {
            return Err(
                "rejection requires contradictory evidence; tool failure is a blocker".into(),
            );
        }
        Self::change(lead, to, reason);
        Ok(())
    }

    /// Mark a lead Supported: a classified candidate differential.
    /// Dedicated gate, deliberately absent from `legal_transitions` —
    /// the model cannot transition itself to Supported; only the
    /// classify_control path (recorded evidence + control outcome)
    /// calls this. Without it Supported was unreachable, depth mode
    /// never fired from candidates, and the transition error was
    /// swallowed at the call site.
    pub fn mark_supported(&mut self, id: &str, reason: &str) -> Result<(), String> {
        if reason.trim().is_empty() {
            return Err("mark_supported needs a reason".into());
        }
        let lead = self.leads.get_mut(id).ok_or("unknown lead")?;
        if !matches!(
            lead.status,
            InvestigationStatus::Discovered
                | InvestigationStatus::Hypothesized
                | InvestigationStatus::Investigating
                | InvestigationStatus::Supported
        ) {
            return Err(format!(
                "lead in {} cannot become supported; recover it to hypothesized first",
                lead.status.as_str()
            ));
        }
        Self::change(lead, InvestigationStatus::Supported, reason);
        Ok(())
    }

    /// A terminal/blocked theory may reopen only on previously unassociated evidence.
    pub fn reopen(&mut self, id: &str, evidence_id: &str, reason: &str) -> Result<(), String> {
        if !self.evidence.contains_key(evidence_id) || reason.trim().is_empty() {
            return Err("reopening needs new evidence and a reason".into());
        }
        let digest = &self.evidence[evidence_id].sha256;
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if lead.supporting.union(&lead.contradicting).any(|old| {
            self.evidence
                .get(old)
                .is_some_and(|item| &item.sha256 == digest)
        }) {
            return Err("relabeling an existing artifact is not fresh evidence".into());
        }
        if !matches!(
            lead.status,
            InvestigationStatus::Rejected
                | InvestigationStatus::Blocked
                | InvestigationStatus::Validated
        ) || lead.supporting.contains(evidence_id)
            || lead.contradicting.contains(evidence_id)
        {
            return Err("reopening requires a concluded/blocked lead and fresh evidence".into());
        }
        // Retain old contradictions and history; do not silently erase them.
        lead.supporting.insert(evidence_id.into());
        lead.observed_effects.clear();
        lead.demonstrated_impact.clear();
        Self::change(lead, InvestigationStatus::Hypothesized, reason);
        self.validation_captures.remove(id);
        // Invalidate current chain edges when a constituent finding is reopened.
        self.chain_transitions
            .retain(|edge| edge.from != id && edge.to != id);
        Ok(())
    }

    /// Recover a blocked/paused/inconclusive lead without new proof.
    ///
    /// Blocking records that work could not proceed (tool failure, scope
    /// mismatch, credential wall, WAF ambiguity) — it is not a verdict on
    /// the hypothesis, so clearing it must not demand the fresh evidence
    /// `reopen` requires of concluded leads. The blocker and full history
    /// are retained; only the status returns to `Hypothesized`, from
    /// which plan/execute proceed normally. Concluded leads still need
    /// `reopen` with fresh evidence.
    pub fn unblock(&mut self, id: &str, reason: &str) -> Result<(), String> {
        if reason.trim().is_empty() {
            return Err("unblocking needs a reason naming how the blocker cleared".into());
        }
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if !matches!(
            lead.status,
            InvestigationStatus::Blocked
                | InvestigationStatus::Paused
                | InvestigationStatus::Inconclusive
        ) {
            return Err(format!(
                "unblock applies to blocked/paused/inconclusive leads; this lead is {}. \
                 A validated/rejected lead returns via reopen with fresh evidence",
                lead.status.as_str()
            ));
        }
        if lead.expected_secure_behavior.is_empty() || lead.verification_steps.is_empty() {
            return Err(
                "lead has no experiment yet: call action=plan (accepted from blocked/paused/\
                 inconclusive) to hypothesize it with a discriminating experiment"
                    .into(),
            );
        }
        Self::change(lead, InvestigationStatus::Hypothesized, reason);
        Ok(())
    }

    /// Move attached evidence between supporting/contradicting, with the
    /// correction recorded in history. Without this, one mis-attached
    /// receipt permanently barred `validate` ("no unresolved
    /// contradictions") with no resolution path. Concluded leads are
    /// immutable here; reopen them first.
    pub fn reclassify_evidence(
        &mut self,
        id: &str,
        evidence_id: &str,
        supports: bool,
        reason: &str,
    ) -> Result<(), String> {
        if reason.trim().is_empty() {
            return Err("reclassifying evidence needs a reason".into());
        }
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if matches!(
            lead.status,
            InvestigationStatus::Validated | InvestigationStatus::Rejected
        ) {
            return Err("reopen a concluded lead before changing its evidence".into());
        }
        let (from, to) = if supports {
            (&mut lead.contradicting, &mut lead.supporting)
        } else {
            (&mut lead.supporting, &mut lead.contradicting)
        };
        if to.contains(evidence_id) {
            return Ok(());
        }
        if !from.remove(evidence_id) {
            return Err(
                "evidence is not attached to this lead; attach it first with action=attach".into(),
            );
        }
        to.insert(evidence_id.into());
        lead.history.push(InvestigationTransition {
            from: lead.status,
            to: lead.status,
            reason: format!(
                "evidence {evidence_id} reclassified as {}: {reason}",
                if supports {
                    "supporting"
                } else {
                    "contradicting"
                }
            ),
            evidence: lead
                .supporting
                .union(&lead.contradicting)
                .cloned()
                .collect(),
            at: now(),
        });
        Ok(())
    }

    pub fn validate(
        &mut self,
        id: &str,
        proof: &ProofObject,
        observed: &[HttpExchange],
        policy: &ScopePolicy,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        {
            let mut unmet = Vec::new();
            if lead.status != InvestigationStatus::Investigating {
                unmet.push(format!(
                    "lead is {} not investigating (recover blocked/paused/inconclusive via \
                     action=reopen or transition to hypothesized, then action=execute)",
                    lead.status.as_str()
                ));
            }
            if lead.research.reassessment_pending() {
                unmet.push("a reassessment is pending (action=resolve_reassessment)".to_string());
            }
            if lead.supporting.is_empty() {
                unmet.push(
                    "no supporting evidence attached (action=execute, then action=attach \
                     with supports=true)"
                        .to_string(),
                );
            }
            if !lead.contradicting.is_empty() {
                unmet.push(format!(
                    "unresolved contradicting evidence [{}] (if mis-attached, \
                     action=reclassify with supports=true and a reason; if real, the \
                     hypothesis is contradicted — transition to rejected instead)",
                    lead.contradicting
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !unmet.is_empty() {
                return Err(format!("validation unmet: {}", unmet.join("; ")));
            }
        }
        if !matches!(decide(policy, &lead.asset), ScopeDecision::Allowed { .. }) {
            return Err("asset lacks explicit authorization".into());
        }
        if proof.baseline.as_ref().is_none_or(|pair| {
            !matches!(
                decide(policy, &pair.baseline.url),
                ScopeDecision::Allowed { .. }
            ) || !matches!(
                decide(policy, &pair.treatment.url),
                ScopeDecision::Allowed { .. }
            )
        }) {
            return Err("proof control and treatment must both be explicitly authorized".into());
        }
        let verdict = proof.verify_report_evidence(Some(observed));
        if !verdict.verified {
            return Err("proof failed the observed-exchange report gate".into());
        }
        // Require the proof to concern this asset, rather than a
        // different valid finding. Same host with a path-prefix
        // relationship counts: candidates found ad-hoc often carry a
        // path-variant asset (trailing segment, id substitution), and
        // exact-string equality forced a full re-probe through execute
        // to convert an already-proven differential. Scope checks
        // above still require both exchanges explicitly authorized.
        let proof_asset = proof
            .test_exchange
            .as_ref()
            .and_then(|exchange| canonical_asset(&exchange.url));
        let asset_matches = proof_asset.as_deref().is_some_and(|candidate| {
            candidate == lead.asset
                || (super::scope_gate::normalize_host(candidate)
                    == super::scope_gate::normalize_host(&lead.asset)
                    && (candidate.starts_with(lead.asset.trim_end_matches('/'))
                        || lead.asset.starts_with(candidate.trim_end_matches('/'))))
        });
        if !asset_matches {
            return Err("proof does not reference the hypothesis asset".into());
        }
        let capture = proof
            .test_exchange
            .as_ref()
            .ok_or("missing test exchange")?;
        let fingerprint = capture_fingerprint(capture)?;
        self.validation_captures.insert(id.into(), fingerprint);
        // Persist only structured, report-safe observations, never URL query
        // values or caller-authored baseline labels from the proof verdict.
        lead.observed_effects = vec![format!(
            "Controlled response effect verified on {}; security boundary and impact require independent review",
            lead.asset
        )];
        Self::change(
            lead,
            InvestigationStatus::Validated,
            "observed-exchange proof gate passed",
        );
        Ok(())
    }

    /// Evidence-check a proposed connection separately from its endpoint findings.
    /// This proves a differential experiment, not the semantics of the claimed
    /// prerequisite or capability; independent boundary/causality review is required.
    /// The caller supplies an explicit prerequisite and capability experiment;
    /// matching vulnerability labels alone never creates a chain.
    pub fn verify_chain_transition(
        &mut self,
        mut edge: VerifiedTransition,
        proof: &ProofObject,
        observed: &[HttpExchange],
        policy: &ScopePolicy,
    ) -> Result<(), String> {
        if edge.from == edge.to
            || edge.prerequisite.trim().is_empty()
            || edge.capability.trim().is_empty()
            || edge.evidence.is_empty()
            || edge
                .evidence
                .iter()
                .any(|id| !self.evidence.contains_key(id))
        {
            return Err(
                "chain needs distinct findings, prerequisite, capability and evidence".into(),
            );
        }
        for id in [&edge.from, &edge.to] {
            let lead = self.leads.get(id).ok_or("unknown chain endpoint")?;
            if lead.status != InvestigationStatus::Validated
                || !matches!(decide(policy, &lead.asset), ScopeDecision::Allowed { .. })
            {
                return Err("chain endpoints must be validated and explicitly authorized".into());
            }
        }
        if proof.baseline.as_ref().is_none_or(|pair| {
            !matches!(
                decide(policy, &pair.baseline.url),
                ScopeDecision::Allowed { .. }
            ) || !matches!(
                decide(policy, &pair.treatment.url),
                ScopeDecision::Allowed { .. }
            )
        }) {
            return Err("chain control and treatment must both be explicitly authorized".into());
        }
        let capture = proof
            .test_exchange
            .as_ref()
            .ok_or("missing chain test exchange")?;
        let fingerprint = capture_fingerprint(capture)?;
        if self
            .validation_captures
            .values()
            .any(|old| old == &fingerprint)
        {
            return Err(
                "chain requires a separate transition experiment, not an endpoint proof replay"
                    .into(),
            );
        }
        let target = &self.leads[&edge.to].asset;
        if proof
            .test_exchange
            .as_ref()
            .and_then(|e| canonical_asset(&e.url))
            .as_ref()
            != Some(target)
            || !proof.verify_report_evidence(Some(observed)).verified
        {
            return Err("chain transition needs an observed proof on the destination asset".into());
        }
        if self
            .chain_transitions
            .iter()
            .any(|old| old.from == edge.from && old.to == edge.to)
        {
            return Err("chain transition already recorded".into());
        }
        edge.verified_at = now();
        self.chain_transitions.push(edge);
        Ok(())
    }

    /// Utility estimates guide planning only; they cannot raise evidence confidence.
    pub fn prioritize(
        &mut self,
        id: &str,
        gain: u32,
        impact: u32,
        cost: u32,
        risk: u32,
    ) -> Result<(), String> {
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        lead.information_gain = gain;
        lead.impact_potential = impact;
        lead.cost = cost;
        lead.risk = risk;
        Ok(())
    }

    /// Resolve a contradiction explicitly, preserving the original evidence in history.
    pub fn resolve_contradiction(
        &mut self,
        id: &str,
        contradiction: &str,
        resolution: &str,
        reason: &str,
    ) -> Result<(), String> {
        if !self.evidence.contains_key(resolution)
            || contradiction == resolution
            || reason.trim().is_empty()
        {
            return Err("resolution needs separate evidence and an explanation".into());
        }
        let lead = self.leads.get_mut(id).ok_or("unknown lead: use the exact lead_id returned by investigation action=propose/status/next (do not invent or shorten IDs)")?;
        if lead.status != InvestigationStatus::Investigating
            || !lead.contradicting.contains(contradiction)
        {
            return Err(
                "resolution requires an active investigation and recorded contradiction".into(),
            );
        }
        lead.supporting.insert(resolution.into());
        let status = lead.status;
        Self::change(lead, status, reason);
        lead.contradicting.remove(contradiction);
        Ok(())
    }

    /// Deterministic bounded selection; blocked/rejected work is never retried implicitly.
    pub fn next(
        &self,
        policy: &ScopePolicy,
        max_cost: u32,
        max_risk: u32,
    ) -> Option<&InvestigationLead> {
        self.next_matching(policy, max_cost, max_risk, |_| true)
    }

    /// The live runtime may exclude spent dispatch plans without mutating or
    /// dropping their evidence/coverage records. Ranking remains centralized.
    pub fn next_matching(
        &self,
        policy: &ScopePolicy,
        max_cost: u32,
        max_risk: u32,
        eligible: impl Fn(&InvestigationLead) -> bool,
    ) -> Option<&InvestigationLead> {
        self.next_matching_scored(policy, max_cost, max_risk, None, eligible)
    }

    /// [`Self::next_matching`] with the control ledger consulted per lead:
    /// a lead whose (asset, category) control is already verified working
    /// is deprioritized by the formula's control-OK multiplier instead of
    /// competing on equal footing with untested controls. The engagement
    /// runtime owns the ledger, so it passes it in; the ranking rule and
    /// eligibility semantics are otherwise identical.
    pub fn next_matching_with_controls(
        &self,
        policy: &ScopePolicy,
        max_cost: u32,
        max_risk: u32,
        controls: &super::control_ledger::ControlLedger,
        eligible: impl Fn(&InvestigationLead) -> bool,
    ) -> Option<&InvestigationLead> {
        self.next_matching_scored(policy, max_cost, max_risk, Some(controls), eligible)
    }

    fn next_matching_scored(
        &self,
        policy: &ScopePolicy,
        max_cost: u32,
        max_risk: u32,
        controls: Option<&super::control_ledger::ControlLedger>,
        eligible: impl Fn(&InvestigationLead) -> bool,
    ) -> Option<&InvestigationLead> {
        self.leads
            .values()
            .filter(|lead| {
                matches!(
                    lead.status,
                    InvestigationStatus::Discovered
                        | InvestigationStatus::Hypothesized
                        | InvestigationStatus::Supported
                        | InvestigationStatus::Investigating
                ) && !lead.research.reassessment_pending()
                    && eligible(lead)
                    && lead.cost <= max_cost
                    && lead.risk <= max_risk
                    && matches!(decide(policy, &lead.asset), ScopeDecision::Allowed { .. })
            })
            .max_by(|a, b| {
                // One scalar key per lead, computed before comparing.
                // The old comparator chose its metric per pair (plan
                // score when either lead had a plan, utility ratio when
                // neither did), which is not a transitive ordering: the
                // "maximum" depended on iteration order, and any planned
                // lead beat every unplanned one by construction
                // (unplanned scores exactly 0.0). The rule is now
                // explicit and total: planned leads rank by plan score;
                // unplanned leads rank below them by utility per unit
                // cost and risk.
                let key = |lead: &InvestigationLead| -> (u8, f64) {
                    if lead.research.plan.is_some() {
                        let control_ok = controls.is_some_and(|ledger| lead.control_ok(ledger));
                        (1, lead.priority_score_with_control(control_ok))
                    } else {
                        let utility =
                            f64::from(lead.information_gain) + f64::from(lead.impact_potential);
                        let denom = (f64::from(lead.cost) + 1.0) * (f64::from(lead.risk) + 1.0);
                        (0, utility / denom)
                    }
                };
                let (ka, kb) = (key(a), key(b));
                ka.0.cmp(&kb.0)
                    .then_with(|| ka.1.total_cmp(&kb.1))
                    .then_with(|| b.id.cmp(&a.id))
            })
    }

    /// Discovered assets without any validated investigation remain coverage gaps.
    pub fn coverage_gaps(&self) -> Vec<&SurfaceAsset> {
        let validated: BTreeSet<_> = self
            .leads
            .values()
            .filter(|l| l.status == InvestigationStatus::Validated)
            .map(|l| l.asset.as_str())
            .collect();
        self.assets
            .values()
            .filter(|asset| !validated.contains(asset.locator.as_str()))
            .collect()
    }

    /// Render a compact status line for checkpoints; this is not a finding report.
    pub fn research_summary(&self) -> String {
        if self.assets.is_empty() && self.leads.is_empty() {
            return String::new();
        }

        let states = [
            (InvestigationStatus::Discovered, "discovered"),
            (InvestigationStatus::Hypothesized, "hypothesized"),
            (InvestigationStatus::Investigating, "investigating"),
            (InvestigationStatus::Supported, "supported"),
            (InvestigationStatus::Validated, "validated experiments"),
            (InvestigationStatus::Rejected, "rejected"),
            (InvestigationStatus::Blocked, "blocked"),
            (InvestigationStatus::Inconclusive, "inconclusive"),
            (InvestigationStatus::Paused, "paused"),
        ];
        let mut counts = Vec::new();
        for (status, label) in states {
            let count = self
                .leads
                .values()
                .filter(|lead| lead.status == status)
                .count();
            if count > 0 {
                counts.push(format!("{label}: {count}"));
            }
        }
        let pending = self
            .leads
            .values()
            .filter(|lead| lead.research.reassessment_pending())
            .count();
        let gaps = self.coverage_gaps();
        let blocked: Vec<String> = self
            .leads
            .values()
            .filter(|l| l.status == InvestigationStatus::Blocked)
            .filter_map(|l| l.blocker.as_deref())
            .filter(|s| !s.trim().is_empty())
            .take(2)
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        let mut summary = format!(
            "Investigation (validated experiments are not confirmed findings): {} asset(s), {} lead(s) [{}], {} gap asset(s), {pending} pending reassessment(s).",
            self.assets.len(),
            self.leads.len(),
            if counts.is_empty() {
                "none".to_string()
            } else {
                counts.join(", ")
            },
            gaps.len(),
        );
        if let Some(gap) = gaps.first() {
            summary.push_str(&format!(" Next gap: {}.", gap.locator));
        }
        if !blocked.is_empty() {
            summary.push_str(&format!(" Blocked: {}.", blocked.join(" | ")));
        }
        summary.push('\n');
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> ScopePolicy {
        ScopePolicy::from_lists(&["https://lab.example/api".into()], &[], true, &[], 1, 1)
    }

    fn fixture() -> (InvestigationIntelligence, String) {
        let mut state = InvestigationIntelligence::default();
        state
            .discover("https://lab.example/api/object", "katana")
            .unwrap();
        let id = state
            .propose(
                "https://lab.example/api/object",
                "authorization",
                "cross-account access",
            )
            .unwrap();
        state
            .plan(
                &id,
                "deny a non-owner".into(),
                vec!["compare owner and non-owner test accounts".into()],
                Some("test-user-b".into()),
                vec!["known private object owned by A".into()],
            )
            .unwrap();
        (state, id)
    }

    fn evidence(id: &str) -> InvestigationEvidence {
        InvestigationEvidence {
            id: id.into(),
            source: "httpflow".into(),
            artifact: format!("evidence/{id}.json"),
            sha256: hex::encode(Sha256::digest(id.as_bytes())),
            collected_at: now(),
            redacted: true,
        }
    }

    #[test]
    fn discovery_merges_provenance_without_retaining_query_secrets() {
        let mut state = InvestigationIntelligence::default();
        let first = state
            .discover(
                "https://user:secret@LAB.example/api?token=secret#secret",
                "katana",
            )
            .unwrap();
        let second = state.discover("https://lab.example/api", "gau").unwrap();
        assert_eq!(first, second);
        assert_eq!(state.assets.len(), 1);
        assert_eq!(state.assets[&first].sources.len(), 2);
        assert!(!serde_json::to_string(&state).unwrap().contains("secret"));
        assert!(state.discover("file:///etc/passwd", "tool").is_none());
    }

    #[test]
    fn state_machine_rejects_skips_missing_scope_and_unbacked_conclusions() {
        let (mut state, id) = fixture();
        assert!(
            state
                .transition(
                    &id,
                    InvestigationStatus::Validated,
                    "scanner says yes",
                    &policy()
                )
                .is_err()
        );
        assert!(
            state
                .transition(&id, InvestigationStatus::Investigating, "skip", &policy())
                .is_err()
        );
        state
            .transition(
                &id,
                InvestigationStatus::Hypothesized,
                "discriminating experiment planned",
                &policy(),
            )
            .unwrap();
        assert!(
            state
                .transition(
                    &id,
                    InvestigationStatus::Investigating,
                    "no policy",
                    &ScopePolicy::default()
                )
                .is_err()
        );
        state
            .transition(
                &id,
                InvestigationStatus::Investigating,
                "explicitly scoped",
                &policy(),
            )
            .unwrap();
        assert!(
            state
                .transition(
                    &id,
                    InvestigationStatus::Rejected,
                    "empty scanner output",
                    &policy()
                )
                .is_err()
        );
        assert!(
            state
                .validate(&id, &ProofObject::new(&id), &[], &policy())
                .is_err()
        );
        state
            .transition(
                &id,
                InvestigationStatus::Blocked,
                "test identity unavailable",
                &policy(),
            )
            .unwrap();
        assert!(state.next(&policy(), 10, 10).is_none());
        assert_eq!(
            state.leads[&id].blocker.as_deref(),
            Some("test identity unavailable")
        );
    }

    #[test]
    fn rejected_leads_need_fresh_evidence_and_keep_their_history() {
        let (mut state, id) = fixture();
        state.record_evidence(evidence("negative-control")).unwrap();
        state
            .attach_evidence(&id, "negative-control", false)
            .unwrap();
        state
            .transition(&id, InvestigationStatus::Hypothesized, "plan", &policy())
            .unwrap();
        state
            .transition(&id, InvestigationStatus::Investigating, "test", &policy())
            .unwrap();
        state
            .transition(
                &id,
                InvestigationStatus::Rejected,
                "ownership control refutes access",
                &policy(),
            )
            .unwrap();
        assert!(state.reopen(&id, "negative-control", "repeat").is_err());
        state.record_evidence(evidence("new-observation")).unwrap();
        state
            .reopen(&id, "new-observation", "new configuration observed")
            .unwrap();
        assert_eq!(state.leads[&id].history.len(), 4);
        assert!(state.leads[&id].contradicting.contains("negative-control"));
        assert!(
            state
                .validate(&id, &ProofObject::new(&id), &[], &policy())
                .is_err()
        );
    }

    #[test]
    fn immutable_evidence_rejects_unredacted_and_overwritten_artifacts() {
        let mut state = InvestigationIntelligence::default();
        let item = evidence("e1");
        assert!(state.record_evidence(item.clone()).unwrap());
        assert!(!state.record_evidence(item.clone()).unwrap());
        let mut changed = item;
        changed.sha256 = "b".repeat(64);
        assert!(state.record_evidence(changed.clone()).is_err());
        changed.id = "e2".into();
        changed.redacted = false;
        assert!(state.record_evidence(changed).is_err());
    }

    #[test]
    fn serialized_state_preserves_blockers_relations_and_deduplication() {
        let (mut state, id) = fixture();
        let host = state.discover("lab.example", "dnsx").unwrap();
        state.record_evidence(evidence("e1")).unwrap();
        let edge = SurfaceRelationship {
            from: host,
            to: state.leads[&id].asset.clone(),
            relation: "hosts".into(),
            evidence_id: "e1".into(),
        };
        assert!(state.relate(edge.clone()).unwrap());
        assert!(!state.relate(edge).unwrap());
        state
            .transition(&id, InvestigationStatus::Hypothesized, "plan", &policy())
            .unwrap();
        state
            .transition(
                &id,
                InvestigationStatus::Blocked,
                "missing account",
                &policy(),
            )
            .unwrap();
        let bytes = serde_json::to_vec(&state).unwrap();
        let mut restored: InvestigationIntelligence = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(restored.relationships.len(), 1);
        assert_eq!(
            restored.leads[&id].blocker.as_deref(),
            Some("missing account")
        );
        assert_eq!(
            restored
                .propose(
                    "https://lab.example/api/object",
                    "authorization",
                    "cross-account access"
                )
                .unwrap(),
            id
        );
        assert_eq!(restored.coverage_gaps().len(), 2);
    }

    #[test]
    fn ranking_is_stable_and_scope_exclusions_win() {
        let (mut state, id) = fixture();
        state
            .transition(&id, InvestigationStatus::Hypothesized, "plan", &policy())
            .unwrap();
        // The planned lead carries its class EV cost (authorization is
        // multi-actor), so budget must include it for the in-scope pick.
        assert_eq!(state.next(&policy(), 60, 0).unwrap().id, id);
        assert!(state.next(&policy(), 0, 0).is_none());
        let mut excluded = policy();
        excluded.out_of_scope = excluded.in_scope.clone();
        // Even with a budget large enough to reach the lead, an
        // out-of-scope policy must not surface it — scope beats cost.
        assert!(state.next(&excluded, 60, 0).is_none());
        assert!(
            state
                .transition(
                    &id,
                    InvestigationStatus::Investigating,
                    "excluded",
                    &excluded
                )
                .is_err()
        );
    }
    fn controlled_proof(url: &str, marker: &str) -> (ProofObject, Vec<HttpExchange>) {
        use super::super::proof::{BaselineComparison, ProofEffect, ProofStep};
        let control = HttpExchange {
            method: "GET".into(),
            url: url.into(),
            request_body: None,
            status: 403,
            response_headers: Vec::new(),
            response_body: Some("denied".into()),
            request_header_names: Vec::new(),
            source_tool: "lab".into(),
        };
        let treatment = HttpExchange {
            status: 200,
            response_body: Some(marker.into()),
            ..control.clone()
        };
        let mut proof = ProofObject::new("lab-proof");
        proof.test_exchange = Some(treatment.clone());
        proof.expected_behavior = "deny test non-owner".into();
        proof.observed_behavior = "controlled private marker returned".into();
        proof.reproduction = vec![ProofStep {
            action: "compare two controlled test identities".into(),
            expected_observation: marker.into(),
            tool: Some("lab".into()),
        }];
        proof.effect = Some(ProofEffect::BodyMarker {
            marker: marker.into(),
        });
        proof.baseline = Some(BaselineComparison::new(
            "non-owner control",
            control.clone(),
            treatment.clone(),
        ));
        (proof, vec![control, treatment])
    }

    fn activate(state: &mut InvestigationIntelligence, id: &str) {
        state.record_evidence(evidence(id)).unwrap();
        state.attach_evidence(id, id, true).unwrap();
        state
            .transition(id, InvestigationStatus::Hypothesized, "plan", &policy())
            .unwrap();
        state
            .transition(
                id,
                InvestigationStatus::Investigating,
                "authorized lab test",
                &policy(),
            )
            .unwrap();
    }

    #[test]
    fn validation_requires_actual_captures_and_matches_the_affected_asset() {
        let (mut state, id) = fixture();
        activate(&mut state, &id);
        let (proof, captures) =
            controlled_proof("https://lab.example/api/object", "private-test-marker");
        assert!(state.validate(&id, &proof, &[], &policy()).is_err());
        let (unrelated, other_captures) =
            controlled_proof("https://lab.example/api/other", "other-marker");
        assert!(
            state
                .validate(&id, &unrelated, &other_captures, &policy())
                .is_err()
        );
        state.validate(&id, &proof, &captures, &policy()).unwrap();
        assert_eq!(state.leads[&id].status, InvestigationStatus::Validated);
        assert!(!state.leads[&id].observed_effects.is_empty());
        assert!(state.leads[&id].demonstrated_impact.is_empty());
        assert!(state.leads[&id].plausible_impact.is_empty());
        assert!(state.coverage_gaps().is_empty());
    }

    #[test]
    fn chains_require_validated_endpoints_and_a_separate_observed_experiment() {
        let (mut state, first) = fixture();
        let asset = state
            .discover("https://lab.example/api/second", "lab")
            .unwrap();
        let second = state
            .propose(&asset, "authorization", "second controlled effect")
            .unwrap();
        state
            .plan(
                &second,
                "deny access".into(),
                vec!["compare accounts".into()],
                None,
                Vec::new(),
            )
            .unwrap();
        let edge = VerifiedTransition {
            from: first.clone(),
            to: second.clone(),
            prerequisite: "controlled capability from first finding".into(),
            capability: "second private marker accessible".into(),
            evidence: BTreeSet::from([first.clone()]),
            verified_at: String::new(),
        };
        let (second_proof, second_captures) = controlled_proof(&asset, "second-marker");
        assert!(
            state
                .verify_chain_transition(edge.clone(), &second_proof, &second_captures, &policy())
                .is_err()
        );
        activate(&mut state, &first);
        let (first_proof, first_captures) =
            controlled_proof("https://lab.example/api/object", "first-marker");
        state
            .validate(&first, &first_proof, &first_captures, &policy())
            .unwrap();
        activate(&mut state, &second);
        state
            .validate(&second, &second_proof, &second_captures, &policy())
            .unwrap();
        assert!(
            state
                .verify_chain_transition(edge.clone(), &second_proof, &second_captures, &policy())
                .is_err()
        );
        let (chain_proof, chain_captures) = controlled_proof(&asset, "separate-transition-marker");
        assert!(
            state
                .verify_chain_transition(edge.clone(), &chain_proof, &[], &policy())
                .is_err()
        );
        state
            .verify_chain_transition(edge, &chain_proof, &chain_captures, &policy())
            .unwrap();
        assert_eq!(state.chain_transitions.len(), 1);
        state
            .record_evidence(evidence("new-configuration"))
            .unwrap();
        state
            .reopen(&first, "new-configuration", "configuration changed")
            .unwrap();
        assert!(state.chain_transitions.is_empty());
    }
    #[test]
    fn corrupt_references_are_detected_before_resume() {
        let (mut state, id) = fixture();
        state.check_integrity().unwrap();
        state
            .leads
            .get_mut(&id)
            .unwrap()
            .supporting
            .insert("missing-artifact".into());
        assert!(state.check_integrity().is_err());
    }

    #[test]
    fn deterministic_fixture_measures_inventory_and_lead_retention() {
        let started = std::time::Instant::now();
        let mut flat_inventory = BTreeSet::new();
        let mut upgraded = InvestigationIntelligence::default();
        for i in 0..200 {
            let url = format!("https://lab.example/api/object?fixture_variant={i}");
            flat_inventory.insert(url.clone());
            upgraded
                .discover(&url, if i % 2 == 0 { "katana" } else { "gau" })
                .unwrap();
        }
        let id = upgraded
            .propose(
                "https://lab.example/api/object",
                "authorization",
                "controlled cross-account comparison needed",
            )
            .unwrap();
        let bytes = serde_json::to_vec(&upgraded).unwrap();
        let resumed: InvestigationIntelligence = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(flat_inventory.len(), 200);
        assert_eq!(resumed.assets.len(), 1);
        assert_eq!(resumed.assets.values().next().unwrap().sources.len(), 2);
        assert_eq!(resumed.leads[&id].status, InvestigationStatus::Discovered);
        assert_eq!(resumed.coverage_gaps().len(), 1);
        eprintln!(
            "inventory fixture: raw URL variants={}, canonical paths={}, retained unverified leads={}, elapsed_us={}",
            flat_inventory.len(),
            resumed.assets.len(),
            resumed.leads.len(),
            started.elapsed().as_micros()
        );
    }
    #[test]
    fn artifact_aliases_do_not_reopen_a_rejected_hypothesis() {
        let (mut state, id) = fixture();
        activate(&mut state, &id);
        let negative = evidence("negative");
        state.record_evidence(negative.clone()).unwrap();
        state.attach_evidence(&id, "negative", false).unwrap();
        state
            .transition(
                &id,
                InvestigationStatus::Rejected,
                "controlled refutation",
                &policy(),
            )
            .unwrap();
        let mut alias = negative;
        alias.id = "new-id-same-content".into();
        state.record_evidence(alias).unwrap();
        assert!(
            state
                .reopen(&id, "new-id-same-content", "renamed artifact")
                .is_err()
        );
    }

    #[test]
    fn capture_identity_does_not_change_with_tool_or_http_casing() {
        let (_, captures) = controlled_proof("https://lab.example/api/object", "private-marker");
        let original = captures[1].clone();
        let mut reimported = original.clone();
        reimported.source_tool = "another-tool".into();
        reimported.method = "get".into();
        assert_eq!(
            capture_fingerprint(&original).unwrap(),
            capture_fingerprint(&reimported).unwrap()
        );
    }

    #[test]
    fn explicit_contradiction_resolution_keeps_evidence_history() {
        let (mut state, id) = fixture();
        activate(&mut state, &id);
        state.record_evidence(evidence("contradiction")).unwrap();
        state.attach_evidence(&id, "contradiction", false).unwrap();
        state.record_evidence(evidence("resolution")).unwrap();
        state
            .resolve_contradiction(
                &id,
                "contradiction",
                "resolution",
                "controlled fixture explains conflicting result",
            )
            .unwrap();
        let lead = &state.leads[&id];
        assert!(lead.contradicting.is_empty());
        assert!(lead.supporting.contains("resolution"));
        assert!(
            lead.history
                .last()
                .unwrap()
                .evidence
                .contains("contradiction")
        );
        state.check_integrity().unwrap();
    }

    #[test]
    fn ranking_respects_information_gain_cost_and_risk() {
        let (mut state, first) = fixture();
        state
            .transition(
                &first,
                InvestigationStatus::Hypothesized,
                "first plan",
                &policy(),
            )
            .unwrap();
        let second = state
            .propose(
                "https://lab.example/api/object",
                "workflow",
                "separate protected operation",
            )
            .unwrap();
        state
            .plan(
                &second,
                "enforce transition precondition".into(),
                vec!["compare valid and invalid local workflow state".into()],
                None,
                Vec::new(),
            )
            .unwrap();
        state
            .transition(
                &second,
                InvestigationStatus::Hypothesized,
                "second plan",
                &policy(),
            )
            .unwrap();
        // Leads carry class EV costs (authorization=60, workflow default=35),
        // so a budget must cover both to test prioritization, not exclusion.
        state.prioritize(&second, 60, 0, 1, 0).unwrap();
        assert_eq!(state.next(&policy(), 60, 0).unwrap().id, second);
        state.prioritize(&second, 60, 0, 100, 10).unwrap();
        assert_eq!(state.next(&policy(), 60, 0).unwrap().id, first);
    }

    #[test]
    fn research_summary_is_empty_without_state_and_labels_experiment_coverage() {
        assert!(
            InvestigationIntelligence::default()
                .research_summary()
                .is_empty()
        );

        let (state, _) = fixture();
        let summary = state.research_summary();
        assert!(summary.contains("1 asset(s), 1 lead(s)"));
        assert!(summary.contains("discovered: 1"));
        assert!(summary.contains("1 gap asset(s)"));
        assert!(summary.contains("not confirmed findings"));
    }

    #[test]
    fn structured_research_uses_the_authorized_parent_and_evidence_store() {
        let (mut state, id) = fixture();
        activate(&mut state, &id);
        state
            .set_experiment_plan(
                &id,
                ExperimentPlan {
                    expected_secure_behavior: "deny non-owner access".into(),
                    positive_control: "owner sees the private marker".into(),
                    negative_control: "missing object is denied".into(),
                    success_oracle: "compare the complete protected field".into(),
                    reopen_condition: "endpoint or ownership state changes".into(),
                    request: RequestProfile {
                        method: "GET".into(),
                        actor_label: Some("test-account-b".into()),
                        object_owner_label: Some("test-account-a".into()),
                        workflow_state: "known private fixture".into(),
                        dimension: TestDimension::Ownership,
                    },
                    attempt_budget: 2,
                },
            )
            .unwrap();

        let positive = "research-positive";
        state.record_evidence(evidence(positive)).unwrap();
        let attempt = ExperimentAttempt {
            id: "attempt-1".into(),
            request_fingerprint: hex::encode(Sha256::digest(b"redacted-capture-1")),
            outcome: AttemptOutcome::Supports,
            observation: "The unauthorized actor received the private marker".into(),
            evidence_ids: BTreeSet::from([positive.into()]),
            positive_control_evidence: None,
            negative_cause: None,
            at: now(),
        };
        state.record_experiment_attempt(&id, attempt).unwrap();
        assert!(state.leads[&id].supporting.contains(positive));

        state
            .record_research_clue(
                &id,
                ClueStep {
                    clue_id: "same-handler".into(),
                    stage: ClueStage::Tested,
                    note: "The response matched the controlled private marker".into(),
                    evidence_ids: BTreeSet::from([positive.into()]),
                    at: now(),
                },
            )
            .unwrap();
        state
            .request_reassessment(
                &id,
                BTreeSet::from(["attempt-1".into()]),
                NegativeCause::Other,
                "Review the control and attribution before further tests".into(),
            )
            .unwrap();
        assert!(
            state
                .transition(
                    &id,
                    InvestigationStatus::Blocked,
                    "attempt to bypass pending review",
                    &policy(),
                )
                .is_err()
        );

        state
            .resolve_reassessment(
                &id,
                ReassessmentDisposition::Continue,
                "Control and actor attribution were rechecked".into(),
            )
            .unwrap();
        let negative = "research-negative";
        state.record_evidence(evidence(negative)).unwrap();
        let negative_control = "research-negative-control";
        state.record_evidence(evidence(negative_control)).unwrap();
        state
            .record_experiment_attempt(
                &id,
                ExperimentAttempt {
                    id: "attempt-2".into(),
                    request_fingerprint: hex::encode(Sha256::digest(b"redacted-capture-2")),
                    outcome: AttemptOutcome::Contradicts,
                    observation: "The matched unauthorized request was denied".into(),
                    evidence_ids: BTreeSet::from([negative.into()]),
                    // A negative about a path the request never reached is not
                    // evidence, so the record names the exchange that proves
                    // the handler ran.
                    positive_control_evidence: Some(negative_control.into()),
                    negative_cause: None,
                    at: now(),
                },
            )
            .unwrap();
        assert!(state.leads[&id].contradicting.contains(negative));
        assert_eq!(state.leads[&id].research.attempts.len(), 2);
        state.check_integrity().unwrap();
    }

    #[test]
    fn blocked_lead_recovers_without_fresh_proof() {
        // Regression: a lead blocked by a planned-tool failure had no
        // outgoing transition and reopen demanded fresh evidence, so it
        // was unrecoverable. Blocking is not a verdict.
        let (mut state, id) = fixture();
        state
            .transition(&id, InvestigationStatus::Hypothesized, "planned", &policy())
            .unwrap();
        state
            .transition(
                &id,
                InvestigationStatus::Investigating,
                "dispatched",
                &policy(),
            )
            .unwrap();
        state
            .transition(
                &id,
                InvestigationStatus::Blocked,
                "planned tool failed",
                &policy(),
            )
            .unwrap();
        // Direct transition recovery.
        state
            .transition(
                &id,
                InvestigationStatus::Hypothesized,
                "tool fixed; retrying",
                &policy(),
            )
            .unwrap();
        assert_eq!(state.leads[&id].status, InvestigationStatus::Hypothesized);
        assert!(state.leads[&id].blocker.is_none());
        // Block again and recover via unblock (reason only).
        state
            .transition(
                &id,
                InvestigationStatus::Blocked,
                "scope mismatch",
                &policy(),
            )
            .unwrap();
        state.unblock(&id, "wildcard grant installed").unwrap();
        assert_eq!(state.leads[&id].status, InvestigationStatus::Hypothesized);
        // History retains both blocks.
        assert_eq!(
            state.leads[&id]
                .history
                .iter()
                .filter(|t| t.to == InvestigationStatus::Blocked)
                .count(),
            2
        );
        // Unblock does not apply to active or concluded leads.
        assert!(state.unblock(&id, "again").is_err());
    }

    #[test]
    fn illegal_transition_error_names_legal_next_states() {
        let (mut state, id) = fixture();
        let error = state
            .transition(&id, InvestigationStatus::Validated, "skip", &policy())
            .unwrap_err();
        assert!(error.contains("discovered -> validated"), "{error}");
        assert!(error.contains("hypothesized"), "{error}");
        assert!(error.contains("action=verify"), "{error}");
    }

    #[test]
    fn misattached_evidence_can_be_reclassified() {
        let (mut state, id) = fixture();
        state.record_evidence(evidence("receipt-1")).unwrap();
        state.attach_evidence(&id, "receipt-1", false).unwrap();
        assert!(state.leads[&id].contradicting.contains("receipt-1"));
        state
            .reclassify_evidence(&id, "receipt-1", true, "attached with wrong polarity")
            .unwrap();
        assert!(state.leads[&id].supporting.contains("receipt-1"));
        assert!(state.leads[&id].contradicting.is_empty());
        assert!(
            state.leads[&id]
                .history
                .iter()
                .any(|t| t.reason.contains("reclassified as supporting"))
        );
        // Unknown evidence and missing reason are refused.
        assert!(state.reclassify_evidence(&id, "nope", true, "x").is_err());
        assert!(
            state
                .reclassify_evidence(&id, "receipt-1", false, " ")
                .is_err()
        );
    }
}
