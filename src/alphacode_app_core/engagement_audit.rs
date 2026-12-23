//! Post-action audit of the durable engagement record.
//!
//! A hunt's claims are only as trustworthy as the state behind them, and a
//! long session accumulates drift: the exported `FINDINGS.md` stops matching
//! the checkpoint, a confirmed finding no longer passes the proof/scope/class
//! gate, a negative cites a receipt that failed, or traffic was observed
//! outside the operator's installed scope before the gate existed.
//!
//! This module re-reads that state and reports the contradictions. It never
//! mutates the engagement and never upgrades a claim. The caller decides what
//! to fix; the audit's job is to make the discrepancy impossible to miss.
//!
//! The checks deliberately reuse the production gate
//! ([`super::engagement_runtime::validate_hunt_finding`]) rather than
//! reimplementing it. An audit that accepted something the finalization gate
//! would reject would be worse than no audit at all.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::alphacode_security_core::investigation::{AttemptOutcome, ExperimentAttempt};
use crate::alphacode_security_core::{FindingStage, ScopeDecision, ScopePolicy, decide};

use super::engagement_runtime::{
    CallReceipt, EngagementRuntime, ScopeVerification, call_id_hash, validate_hunt_finding,
};

const MAX_SAMPLE_DETAILS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSeverity {
    Info,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AuditIssue {
    pub code: String,
    pub severity: AuditSeverity,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct EngagementAudit {
    /// True only when no critical issue was found. Warnings and coverage gaps
    /// are reported but do not by themselves make the record unsafe to use.
    pub ok: bool,
    pub critical: usize,
    pub warnings: usize,
    pub findings_checked: usize,
    pub attempts_checked: usize,
    pub exchanges_checked: usize,
    pub coverage_gaps: usize,
    /// Set by the tool action when the generated ledger was rewritten from the
    /// checkpoint before this audit ran. The pure [`audit`] function never
    /// writes, so this is false in tests and direct callers.
    #[serde(default)]
    pub ledger_repaired: bool,
    pub issues: Vec<AuditIssue>,
}

impl EngagementAudit {
    fn critical(&mut self, code: &str, detail: String) {
        self.critical += 1;
        self.issues.push(AuditIssue {
            code: code.to_string(),
            severity: AuditSeverity::Critical,
            detail,
        });
    }

    fn warning(&mut self, code: &str, detail: String) {
        self.warnings += 1;
        self.issues.push(AuditIssue {
            code: code.to_string(),
            severity: AuditSeverity::Warning,
            detail,
        });
    }

    fn info(&mut self, code: &str, detail: String) {
        self.issues.push(AuditIssue {
            code: code.to_string(),
            severity: AuditSeverity::Info,
            detail,
        });
    }

    /// One compact Markdown block, suitable for `audit.md` and the operator's
    /// session-close review. Details are flattened to one line so the report
    /// stays scannable even when a gate error contains newlines.
    pub fn to_markdown(&self) -> String {
        let status = if !self.ok {
            "ATTENTION"
        } else if self.warnings > 0 {
            "OK WITH WARNINGS"
        } else {
            "OK"
        };
        let mut out = String::new();
        out.push_str(&format!("# Engagement audit — {status}\n\n"));
        out.push_str(&format!(
            "- critical: {}\n- warnings: {}\n- findings checked: {}\n- attempts checked: {}\n- exchanges checked: {}\n- coverage gaps: {}\n\n",
            self.critical,
            self.warnings,
            self.findings_checked,
            self.attempts_checked,
            self.exchanges_checked,
            self.coverage_gaps
        ));
        if self.ledger_repaired {
            out.push_str(
                "- ledger: was stale or missing and was rewritten from the checkpoint before this audit\n\n",
            );
        }
        if self.issues.is_empty() {
            out.push_str("_No integrity issues found._\n");
            return out;
        }
        out.push_str("## Issues\n\n");
        for issue in &self.issues {
            let severity = match issue.severity {
                AuditSeverity::Info => "INFO",
                AuditSeverity::Warning => "WARNING",
                AuditSeverity::Critical => "CRITICAL",
            };
            let detail: String = issue
                .detail
                .chars()
                .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
                .collect();
            out.push_str(&format!("- **{severity}** `{}`: {detail}\n", issue.code));
        }
        out
    }
}

/// Re-read the live state and report every integrity problem found.
///
/// `policy` is the effective operator policy for this session, exactly as the
/// finalization path computes it (the registry-installed policy when present,
/// otherwise the checkpoint's copy). `ledger_on_disk` is the current contents
/// of the exported findings ledger, or `None` when the file is missing.
/// Passing both in keeps this function pure and testable; the tool handler owns
/// the filesystem and registry reads.
pub fn audit(
    state: &EngagementRuntime,
    policy: Option<&ScopePolicy>,
    ledger_on_disk: Option<&str>,
) -> EngagementAudit {
    let mut report = EngagementAudit::default();

    let rendered = crate::engagement_runtime::render_exported_ledger(state);
    match ledger_on_disk {
        None => report.critical(
            "ledger_missing",
            "FINDINGS.md is missing; the durable ledger does not reflect the checkpoint"
                .to_string(),
        ),
        Some(text) if text.trim_end() != rendered.trim_end() => report.critical(
            "ledger_stale",
            "FINDINGS.md differs from the checkpoint; rewrite the ledger from state before \
             reporting or resuming from it"
                .to_string(),
        ),
        Some(_) => {}
    }

    audit_findings(state, policy, &mut report);
    audit_attempts(state, &mut report);
    report.exchanges_checked = state.exchanges.len();
    audit_observed_scope(state, policy, &mut report);

    if state.unrecorded_network_calls > 0 {
        // Name the missing calls (tool/target/time/reason, most
        // recent few) instead of a bare count the operator
        // cannot act on.
        let named = state
            .unrecorded_network
            .iter()
            .rev()
            .take(MAX_SAMPLE_DETAILS)
            .map(|call| {
                format!(
                    "{} {} at {} ({})",
                    call.tool,
                    call.target.as_deref().unwrap_or("destination unknown"),
                    call.at,
                    call.reason
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        report.warning(
            "evidence_unrecorded",
            format!(
                "{} network call(s) could not be recorded as exchanges; every gate keyed on \
                 exchanges is blind to them. Most recent: {named}",
                state.unrecorded_network_calls
            ),
        );
    }
    if !state.invalid_measurements.is_empty() {
        let sample = state
            .invalid_measurements
            .iter()
            .take(MAX_SAMPLE_DETAILS)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        report.warning(
            "invalid_measurements_present",
            format!(
                "{} measurement(s) were marked invalid and must not support or disprove a \
                 finding: {sample}",
                state.invalid_measurements.len()
            ),
        );
    }

    report.coverage_gaps = state.research.investigation.coverage_gaps().len();
    if report.coverage_gaps > 0 {
        report.info(
            "coverage_gaps_open",
            format!(
                "{} discovered asset(s) have no validated investigation; these are gaps, not \
                 negatives",
                report.coverage_gaps
            ),
        );
    }

    report.ok = report.critical == 0;
    report
}

/// Re-run the production finalization gate over every promoted finding.
fn audit_findings(
    state: &EngagementRuntime,
    policy: Option<&ScopePolicy>,
    report: &mut EngagementAudit,
) {
    for finding in &state.research.findings {
        if !matches!(
            finding.stage,
            FindingStage::ConfirmedFinding | FindingStage::Report
        ) {
            continue;
        }
        report.findings_checked += 1;
        match validate_hunt_finding(state, finding, policy) {
            Ok((_, ScopeVerification::UnverifiedNoPolicy)) => report.warning(
                "finding_scope_unverified",
                format!(
                    "{} is confirmed but scope-unverified: no operator policy was installed, so \
                     authorization was not checked",
                    finding.id
                ),
            ),
            Ok(_) => {}
            Err(error) => report.critical(
                "confirmed_finding_invalid",
                format!(
                    "{} no longer passes the proof/scope/class gate: {error}",
                    finding.id
                ),
            ),
        }
    }
}

/// Re-check every recorded experiment attempt against the receipts it cites.
fn audit_attempts(state: &EngagementRuntime, report: &mut EngagementAudit) {
    for lead in state.research.investigation.leads().values() {
        for attempt in &lead.research.attempts {
            report.attempts_checked += 1;
            audit_attempt(
                report,
                &lead.id,
                attempt,
                &state.calls,
                &state.invalid_measurements,
                &state.archived_call_id_hashes,
            );
        }
    }
}

fn audit_attempt(
    report: &mut EngagementAudit,
    lead_id: &str,
    attempt: &ExperimentAttempt,
    calls: &BTreeMap<String, CallReceipt>,
    invalid: &BTreeSet<String>,
    archived: &BTreeSet<String>,
) {
    let evidence_context = || {
        format!(
            "lead {lead_id} attempt {} outcome {}",
            attempt.id,
            outcome_label(attempt.outcome)
        )
    };

    for evidence_id in &attempt.evidence_ids {
        match receipt_state(calls, invalid, archived, evidence_id) {
            ReceiptState::Valid => {}
            ReceiptState::Archived => report.warning(
                "attempt_evidence_archived",
                format!(
                    "{} cites evidence {evidence_id}, which is a drained receipt; the result \
                     cannot be re-inspected from state, so keep the archived transcript with \
                     the report",
                    evidence_context()
                ),
            ),
            ReceiptState::Invalid => report.critical(
                "attempt_evidence_invalid",
                format!(
                    "{} cites evidence {evidence_id}, which is missing, failed, unfinished, or \
                     invalidated",
                    evidence_context()
                ),
            ),
        }
    }

    if matches!(
        attempt.outcome,
        AttemptOutcome::Supports | AttemptOutcome::Contradicts
    ) && attempt.evidence_ids.is_empty()
    {
        report.critical(
            "attempt_without_evidence",
            format!(
                "{} claims an evidential outcome with no evidence ids",
                evidence_context()
            ),
        );
    }

    if attempt.outcome == AttemptOutcome::Contradicts {
        match attempt.positive_control_evidence.as_deref() {
            None => report.critical(
                "negative_without_positive_control",
                format!(
                    "{} banks a negative without positive_control_evidence; a 403 from an \
                     expired session, a 404 route, or a WAF page is not a boundary holding",
                    evidence_context()
                ),
            ),
            Some(control) => match receipt_state(calls, invalid, archived, control) {
                ReceiptState::Valid => {}
                ReceiptState::Archived => report.warning(
                    "negative_control_archived",
                    format!(
                        "{} cites positive control {control}, which is a drained receipt; the \
                         control's outcome cannot be re-inspected, so keep its archived \
                         transcript with the report",
                        evidence_context()
                    ),
                ),
                ReceiptState::Invalid => report.critical(
                    "negative_control_invalid",
                    format!(
                        "{} cites positive control {control}, which is missing, failed, \
                         unfinished, or invalidated",
                        evidence_context()
                    ),
                ),
            },
        }
    }

    if matches!(
        attempt.outcome,
        AttemptOutcome::Inconclusive | AttemptOutcome::Blocked | AttemptOutcome::Paused
    ) && attempt.negative_cause.is_none()
    {
        report.critical(
            "attempt_without_cause",
            format!(
                "{} records a non-verdict without a cause; the failure mode is now invisible",
                evidence_context()
            ),
        );
    }
}

/// Flag observed traffic that the installed operator policy would not allow.
///
/// The registry gate blocks new requests, but redirects, historical state
/// written before the policy was installed, and resumed sessions can still
/// leave out-of-scope exchanges in the record. This is a warning, not a
/// refusal: the finding gates make their own strict decision.
fn audit_observed_scope(
    state: &EngagementRuntime,
    policy: Option<&ScopePolicy>,
    report: &mut EngagementAudit,
) {
    let Some(policy) = effective_policy(policy) else {
        return;
    };
    let mut outside = Vec::new();
    for exchange in &state.exchanges {
        let denial = match decide(policy, &exchange.url) {
            ScopeDecision::Denied { reason } => Some(reason),
            ScopeDecision::Pending if policy.fail_closed => {
                Some("no in-scope rule matched".to_string())
            }
            _ => None,
        };
        if let Some(reason) = denial {
            outside.push(format!("{} {} ({reason})", exchange.method, exchange.url));
        }
    }
    if !outside.is_empty() {
        let sample = outside
            .iter()
            .take(MAX_SAMPLE_DETAILS)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        report.warning(
            "exchange_out_of_scope",
            format!(
                "{} observed exchange(s) fall outside the installed operator policy: {sample}",
                outside.len()
            ),
        );
    }
}

fn effective_policy(policy: Option<&ScopePolicy>) -> Option<&ScopePolicy> {
    policy.filter(|policy| {
        !policy.in_scope.is_empty()
            || !policy.out_of_scope.is_empty()
            || !policy.excluded_vuln_classes.is_empty()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReceiptState {
    /// Present, finished, not failed, not invalidated.
    Valid,
    /// Drained from state after the receipt cap was reached. Its hash proves
    /// it once existed, but its outcome can no longer be re-read.
    Archived,
    /// Absent and never archived, or present but failed/unfinished/invalid.
    Invalid,
}

fn receipt_state(
    calls: &BTreeMap<String, CallReceipt>,
    invalid: &BTreeSet<String>,
    archived: &BTreeSet<String>,
    id: &str,
) -> ReceiptState {
    if invalid.contains(id) {
        return ReceiptState::Invalid;
    }
    match calls.get(id) {
        Some(receipt) if receipt.finished && !receipt.failed => ReceiptState::Valid,
        Some(_) => ReceiptState::Invalid,
        None if archived.contains(&call_id_hash(id)) => ReceiptState::Archived,
        None => ReceiptState::Invalid,
    }
}

fn outcome_label(outcome: AttemptOutcome) -> &'static str {
    match outcome {
        AttemptOutcome::Supports => "supports",
        AttemptOutcome::Contradicts => "contradicts",
        AttemptOutcome::Inconclusive => "inconclusive",
        AttemptOutcome::Blocked => "blocked",
        AttemptOutcome::Paused => "paused",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_app_core::engagement_runtime::CallReceipt;
    use crate::alphacode_security_core::investigation::ExperimentAttempt;
    use crate::alphacode_security_core::{
        Deduplicator, Finding, ResearchSession, ResourceLedger, VulnerabilityClass,
    };

    fn receipt(finished: bool, failed: bool) -> CallReceipt {
        CallReceipt {
            tool: "httpflow".into(),
            finished,
            failed,
            sha256: None,
            elapsed_ms: 1,
            completed_at: None,
        }
    }

    fn attempt(outcome: AttemptOutcome, control: Option<&str>) -> ExperimentAttempt {
        ExperimentAttempt {
            id: "attempt-1".into(),
            request_fingerprint: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .into(),
            outcome,
            observation: "owner-only object was read by the second tenant".into(),
            evidence_ids: ["evidence-1".to_string()].into_iter().collect(),
            positive_control_evidence: control.map(str::to_string),
            negative_cause: None,
            at: "2026-12-14T12:00:00Z".into(),
        }
    }

    fn empty_state() -> EngagementRuntime {
        EngagementRuntime {
            version: 1,
            policy: None,
            research: ResearchSession::new("audit-session", "audit objective"),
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
            invalid_measurements: BTreeSet::new(),
            phase_started_at: None,
            dispatch_attempts: BTreeMap::new(),
            bundles: Default::default(),
            dns: Vec::new(),
            active_queue: Default::default(),
            setup_intents: BTreeMap::new(),
            parked: BTreeMap::new(),
            session_headers: BTreeMap::new(),
            scope_grant: None,
            archived_exchanges: 0,
            archived_receipts: 0,
            archived_call_id_hashes: BTreeSet::new(),
            unrecorded_network_calls: 0,
            unrecorded_network: Vec::new(),
            parked_details: BTreeMap::new(),
            mutating_requests: BTreeMap::new(),
            oob_listener_started_at: None,
            oob_last_hit_at: None,
            last_operator_decision: None,
        }
    }

    #[test]
    fn a_stale_or_missing_ledger_is_critical() {
        let state = empty_state();
        let missing = audit(&state, state.policy.as_ref(), None);
        assert!(!missing.ok);
        assert!(
            missing
                .issues
                .iter()
                .any(|issue| issue.code == "ledger_missing")
        );

        let stale = audit(&state, state.policy.as_ref(), Some("# some other ledger\n"));
        assert!(!stale.ok);
        assert!(
            stale
                .issues
                .iter()
                .any(|issue| issue.code == "ledger_stale")
        );

        let current = state.research.render_findings_ledger();
        let fresh = audit(&state, state.policy.as_ref(), Some(&current));
        assert!(fresh.ok, "{fresh:?}");
    }

    #[test]
    fn a_confirmed_finding_that_fails_the_gate_is_critical() {
        let mut state = empty_state();
        let mut finding = Finding::new(
            "f1".into(),
            "IDOR on /objects".into(),
            VulnerabilityClass::IdorBola,
            "https://example.com".into(),
        );
        finding.stage = FindingStage::ConfirmedFinding;
        finding.endpoint = Some("https://example.com/objects/2".into());
        state.research.add_finding(finding);
        let ledger = state.research.render_findings_ledger();

        let report = audit(&state, state.policy.as_ref(), Some(&ledger));
        assert!(!report.ok);
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "confirmed_finding_invalid"),
            "{report:?}"
        );
    }

    #[test]
    fn a_negative_without_a_positive_control_is_critical() {
        let mut calls = BTreeMap::new();
        calls.insert("evidence-1".to_string(), receipt(true, false));
        let mut report = EngagementAudit::default();

        audit_attempt(
            &mut report,
            "lead-1",
            &attempt(AttemptOutcome::Contradicts, None),
            &calls,
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "negative_without_positive_control"),
            "{report:?}"
        );

        let mut report = EngagementAudit::default();
        calls.insert("control-1".to_string(), receipt(true, false));
        audit_attempt(
            &mut report,
            "lead-1",
            &attempt(AttemptOutcome::Contradicts, Some("control-1")),
            &calls,
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert!(
            !report
                .issues
                .iter()
                .any(|issue| issue.code == "negative_without_positive_control"),
            "{report:?}"
        );
    }

    #[test]
    fn a_failed_positive_control_or_evidence_receipt_is_critical() {
        let mut calls = BTreeMap::new();
        calls.insert("evidence-1".to_string(), receipt(true, false));
        calls.insert("control-1".to_string(), receipt(true, true));
        let mut report = EngagementAudit::default();

        audit_attempt(
            &mut report,
            "lead-1",
            &attempt(AttemptOutcome::Contradicts, Some("control-1")),
            &calls,
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "negative_control_invalid"),
            "{report:?}"
        );
    }

    #[test]
    fn an_archived_positive_control_is_unverifiable_not_fabricated() {
        let calls = BTreeMap::new();
        let archived = BTreeSet::from([call_id_hash("control-1")]);
        let mut report = EngagementAudit::default();
        audit_attempt(
            &mut report,
            "lead-1",
            &attempt(AttemptOutcome::Contradicts, Some("control-1")),
            &calls,
            &BTreeSet::new(),
            &archived,
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "negative_control_archived"),
            "{report:?}"
        );
        assert!(
            !report
                .issues
                .iter()
                .any(|issue| issue.code == "negative_control_invalid"),
            "{report:?}"
        );
    }

    #[test]
    fn an_out_of_scope_exchange_is_a_warning() {
        let mut state = empty_state();
        state.policy = Some(ScopePolicy::from_lists(
            &["example.com".to_string()],
            &["other.example.com".to_string()],
            true,
            &[],
            0,
            0,
        ));
        state
            .exchanges
            .push(crate::alphacode_security_core::HttpExchange {
                method: "GET".into(),
                url: "https://other.example.com/admin".into(),
                request_body: None,
                status: 200,
                response_headers: Vec::new(),
                response_body: None,
                source_tool: "httpflow".into(),
                request_header_names: Vec::new(),
            });
        let ledger = state.research.render_findings_ledger();
        let report = audit(&state, state.policy.as_ref(), Some(&ledger));
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "exchange_out_of_scope"),
            "{report:?}"
        );
        // A warning does not make the record unusable.
        assert!(report.ok, "{report:?}");
    }

    #[test]
    fn an_inconclusive_attempt_without_a_cause_is_critical() {
        let mut calls = BTreeMap::new();
        calls.insert("evidence-1".to_string(), receipt(true, false));
        let mut report = EngagementAudit::default();
        audit_attempt(
            &mut report,
            "lead-1",
            &attempt(AttemptOutcome::Inconclusive, None),
            &calls,
            &BTreeSet::new(),
            &BTreeSet::new(),
        );
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.code == "attempt_without_cause"),
            "{report:?}"
        );
    }

    #[test]
    fn severity_serializes_as_words_for_the_json_surface() {
        let report = EngagementAudit {
            critical: 1,
            ..EngagementAudit::default()
        };
        let json = serde_json::to_value(&report).expect("serialize");
        assert_eq!(json["critical"], 1);
        assert!(json.get("ok").is_some());
        assert_eq!(
            serde_json::to_value(AuditSeverity::Critical).expect("severity"),
            "critical"
        );
    }
}
