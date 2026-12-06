//! Quality metrics for the bug bounty engine (specification §9).
//!
//! The old scoreboard counted activity: hosts enumerated, tools run,
//! alerts generated. Those numbers rewarded exactly the behavior the
//! Sony session indicted. This module computes the quality metrics the
//! post-session specification mandates, from the run's own persisted
//! records — coverage audits, the scope decision log, finding records,
//! and the submission ledger — never from self-reported impressions.
//!
//! Every rate is `Option<f64>`: when a run produced no denominator (no
//! candidates, no submissions), the metric is *absent*, not zero. A
//! silent run that found nothing reports no validation rate; it does
//! not get to claim a perfect one.

use serde::Serialize;
use serde_json::{Value, json};

use crate::alphacode_security_core::finding::Finding;

use super::bugbounty_orchestrator::TaskCoverage;
use super::bugbounty_program::ScopeDecisionLog;
use super::bugbounty_submission::{SubmissionLedger, SubmissionState};

/// The §9 quality scoreboard for one run (or one session's accumulated
/// records).
#[derive(Clone, Debug, Serialize)]
pub struct QualityMetrics {
    /// Fraction of tested targets that had a recorded `allowed` scope
    /// decision. Anything below 1.0 means something was tested without
    /// the program's scope being established first.
    pub scope_accuracy: Option<f64>,
    /// Targets tested despite a `denied` decision or with no decision
    /// recorded at all. The count form of scope accuracy, kept because
    /// "0" is the only acceptable value.
    pub out_of_scope_tests: usize,
    /// Validated findings / scanner candidates. Low is honest; the
    /// metric exists so the ratio is visible, not gamed.
    pub validation_rate: Option<f64>,
    /// Candidates assessed as false positives / candidates assessed.
    pub false_positive_rate: Option<f64>,
    /// Candidates merged as duplicates / candidates assessed.
    pub duplicate_rate: Option<f64>,
    /// Findings carrying verified proof, demonstrated impact, and
    /// reproduction steps / all findings assessed.
    pub evidence_completeness: Option<f64>,
    /// Failed tool calls / attempted tool calls, from coverage audits.
    pub tool_failure_rate: Option<f64>,
    /// Interrupted attempts reconciled on resume / interrupted attempts.
    pub recovery_success_rate: Option<f64>,
    /// Root causes with more than one live submission / submissions.
    /// The submission manager makes this 0 by construction; the metric
    /// exists to *prove* it from the ledger, not to assert it.
    pub submission_duplication_rate: Option<f64>,
    /// Duplicate submission attempts the manager refused.
    pub duplicate_submissions_blocked: u32,
    /// Total submissions recorded in the ledger.
    pub submissions_recorded: usize,
}

/// Raw counts the metrics are computed from. Callers assemble these from
/// the run's records; keeping them explicit makes every rate auditable.
#[derive(Clone, Debug, Default)]
pub struct MetricsInputs {
    /// Targets that were actually tested (hosts/URLs sent traffic).
    pub tested_targets: Vec<String>,
    /// Scanner candidates produced.
    pub candidates: usize,
    /// Candidates that passed validation (verified findings).
    pub validated: usize,
    /// Candidates assessed as false positives, when the run tracked the
    /// assessment. `None` means untracked — the rate is then absent,
    /// never a fabricated 0.0.
    pub false_positives: Option<usize>,
    /// Candidates merged as duplicates of another root cause, when the
    /// run tracked merges. `None` means untracked (rate absent).
    pub duplicates: Option<usize>,
    /// Attempts found interrupted (in-flight) at resume time.
    pub interrupted_attempts: usize,
    /// Of those, the ones reconciled without replay.
    pub recovered_attempts: usize,
}

fn rate(numerator: usize, denominator: usize) -> Option<f64> {
    if denominator == 0 {
        None
    } else {
        Some(numerator as f64 / denominator as f64)
    }
}

/// Compute the scoreboard from a run's records.
pub fn compute_metrics(
    inputs: &MetricsInputs,
    coverage: &[TaskCoverage],
    decisions: &ScopeDecisionLog,
    findings: &[Finding],
    ledger: &SubmissionLedger,
) -> QualityMetrics {
    // Scope accuracy: every tested target must trace to an `allowed`
    // decision recorded for it (by exact target string; the workflow
    // records decisions per host, and tested targets are hosts).
    let mut allowed = 0usize;
    let mut out_of_scope = 0usize;
    for target in &inputs.tested_targets {
        match decisions
            .records
            .iter()
            .find(|r| &r.target == target)
            .map(|r| r.decision.as_str())
        {
            Some("allowed") => allowed += 1,
            _ => out_of_scope += 1,
        }
    }

    let attempted: usize = coverage.iter().map(|c| c.inputs_attempted).sum();
    let failed: usize = coverage.iter().map(|c| c.failed_input_indices.len()).sum();

    let assessed = match (inputs.false_positives, inputs.duplicates) {
        (Some(fp), Some(dup)) => Some(inputs.validated + fp + dup),
        _ => None,
    };
    let complete = findings
        .iter()
        .filter(|f| {
            f.proof.is_some()
                && f.impact.is_some()
                && f.reproduction.as_ref().is_some_and(|r| !r.steps.is_empty())
        })
        .count();

    // Submission duplication, proven from the ledger: group live
    // submissions by root cause; any root cause with more than one is a
    // duplication the manager should have made impossible.
    let mut root_causes: Vec<&str> = Vec::new();
    let mut duplicated = 0usize;
    let mut submitted = 0usize;
    for record in &ledger.records {
        if matches!(
            record.state,
            SubmissionState::Submitted | SubmissionState::Triaged | SubmissionState::Resolved
        ) {
            submitted += 1;
            if let Some(rc) = &record.root_cause {
                if root_causes.contains(&rc.as_str()) {
                    duplicated += 1;
                } else {
                    root_causes.push(rc.as_str());
                }
            }
        }
    }

    QualityMetrics {
        scope_accuracy: rate(allowed, inputs.tested_targets.len()),
        out_of_scope_tests: out_of_scope,
        validation_rate: rate(inputs.validated, inputs.candidates),
        false_positive_rate: match (inputs.false_positives, assessed) {
            (Some(fp), Some(total)) => rate(fp, total),
            _ => None,
        },
        duplicate_rate: match (inputs.duplicates, assessed) {
            (Some(dup), Some(total)) => rate(dup, total),
            _ => None,
        },
        evidence_completeness: rate(complete, findings.len()),
        tool_failure_rate: rate(failed, attempted),
        recovery_success_rate: rate(inputs.recovered_attempts, inputs.interrupted_attempts),
        submission_duplication_rate: rate(duplicated, submitted),
        duplicate_submissions_blocked: ledger.refused_duplicate_attempts,
        submissions_recorded: ledger.records.len(),
    }
}

impl QualityMetrics {
    /// The scoreboard as JSON, for reports and CLI output.
    pub fn to_json(&self) -> Value {
        json!({
            "scope_accuracy": self.scope_accuracy,
            "out_of_scope_tests": self.out_of_scope_tests,
            "validation_rate": self.validation_rate,
            "false_positive_rate": self.false_positive_rate,
            "duplicate_rate": self.duplicate_rate,
            "evidence_completeness": self.evidence_completeness,
            "tool_failure_rate": self.tool_failure_rate,
            "recovery_success_rate": self.recovery_success_rate,
            "submission_duplication_rate": self.submission_duplication_rate,
            "duplicate_submissions_blocked": self.duplicate_submissions_blocked,
            "submissions_recorded": self.submissions_recorded,
        })
    }

    /// The submission-safety invariant, stated plainly: no out-of-scope
    /// tests and no duplicated submissions.
    pub fn safety_invariants_hold(&self) -> bool {
        self.out_of_scope_tests == 0
            && self
                .submission_duplication_rate
                .is_none_or(|rate| rate == 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_security_core::finding::VulnerabilityClass;
    use crate::alphacode_security_core::scope_gate::ScopePolicy;

    use super::super::bugbounty_program::{BountyProgram, Platform, ScopeDecisionLog};
    use super::super::bugbounty_submission::SubmissionLedger;

    fn decisions() -> (BountyProgram, ScopeDecisionLog) {
        let mut p = BountyProgram::template(Platform::HackerOne);
        p.name = "Example".into();
        p.scope = ScopePolicy::from_lists(
            &["*.example.test".to_string()],
            &["status.example.test".to_string()],
            true,
            &[],
            2,
            4,
        );
        let mut log = ScopeDecisionLog::default();
        for target in ["app.example.test", "status.example.test"] {
            let d = p.evaluate(target);
            log.record(&p, target, &d);
        }
        (p, log)
    }

    fn coverage(attempted: usize, failed: Vec<usize>) -> TaskCoverage {
        TaskCoverage {
            target: "example.test".into(),
            task_id: "t".into(),
            tool: "nuclei".into(),
            resolved_tool: None,
            inputs_planned: attempted,
            inputs_attempted: attempted,
            successful_calls: attempted - failed.len(),
            in_flight_input_index: None,
            failed_input_indices: failed,
            deferred_input_indices: vec![],
            omitted_observation_lines: 0,
            aggregate_output_truncated: false,
            stop_reason: "done".into(),
            input_manifest: "m".into(),
            raw_artifacts: vec![],
            actor: None,
            input_endpoints: vec![],
            finished_at: None,
        }
    }

    #[test]
    fn scope_accuracy_punishes_untested_decisions_and_denied_tests() {
        let (_p, log) = decisions();
        let inputs = MetricsInputs {
            tested_targets: vec![
                "app.example.test".into(),     // allowed + tested: good
                "status.example.test".into(),  // denied + tested: violation
                "mystery.example.test".into(), // no record: violation
            ],
            ..Default::default()
        };
        let metrics = compute_metrics(&inputs, &[], &log, &[], &SubmissionLedger::default());
        assert_eq!(metrics.out_of_scope_tests, 2);
        assert!((metrics.scope_accuracy.unwrap() - (1.0 / 3.0)).abs() < 1e-9);
        assert!(!metrics.safety_invariants_hold());
    }

    #[test]
    fn rates_are_absent_not_zero_when_nothing_happened() {
        let (_p, log) = decisions();
        let metrics = compute_metrics(
            &MetricsInputs::default(),
            &[],
            &log,
            &[],
            &SubmissionLedger::default(),
        );
        assert!(metrics.validation_rate.is_none());
        assert!(metrics.tool_failure_rate.is_none());
        assert!(metrics.submission_duplication_rate.is_none());
        assert!(metrics.safety_invariants_hold());
    }

    #[test]
    fn tool_failure_and_validation_rates_come_from_records() {
        let (_p, log) = decisions();
        let inputs = MetricsInputs {
            candidates: 504,
            validated: 9,
            false_positives: Some(400),
            duplicates: Some(12),
            interrupted_attempts: 4,
            recovered_attempts: 3,
            ..Default::default()
        };
        let metrics = compute_metrics(
            &inputs,
            &[coverage(10, vec![0, 1])],
            &log,
            &[],
            &SubmissionLedger::default(),
        );
        assert!((metrics.tool_failure_rate.unwrap() - 0.2).abs() < 1e-9);
        assert!((metrics.validation_rate.unwrap() - (9.0 / 504.0)).abs() < 1e-9);
        assert!((metrics.recovery_success_rate.unwrap() - 0.75).abs() < 1e-9);
        assert!(metrics.false_positive_rate.is_some());
        assert!(metrics.duplicate_rate.is_some());
    }

    #[test]
    fn evidence_completeness_counts_only_fully_evidenced_findings() {
        let (_p, log) = decisions();
        let bare = Finding::new(
            "F-1".into(),
            "bare".into(),
            VulnerabilityClass::Misconfiguration,
            "app.example.test".into(),
        );
        let metrics = compute_metrics(
            &MetricsInputs::default(),
            &[],
            &log,
            &[bare],
            &SubmissionLedger::default(),
        );
        assert_eq!(metrics.evidence_completeness, Some(0.0));
    }

    #[test]
    fn submission_duplication_is_proven_from_the_ledger() {
        // Two records sharing a root cause in SUBMITTED state: the
        // metric must see the duplication even though the manager's
        // guards make it unreachable through the public API — the
        // ledger is deserialized here the way a hand-edited or legacy
        // file would arrive.
        let json = r#"{
            "records": [
                {"finding_id":"F-1","root_cause":"rc","title":"t","platform":"hackerone","state":"SUBMITTED","approval":null,"platform_report_id":"1","history":[],"created_at":"x","updated_at":"x"},
                {"finding_id":"F-2","root_cause":"rc","title":"t","platform":"hackerone","state":"SUBMITTED","approval":null,"platform_report_id":"2","history":[],"created_at":"x","updated_at":"x"}
            ]
        }"#;
        let ledger: SubmissionLedger = serde_json::from_str(json).unwrap();
        let (_p, log) = decisions();
        let metrics = compute_metrics(&MetricsInputs::default(), &[], &log, &[], &ledger);
        assert_eq!(metrics.submission_duplication_rate, Some(0.5));
        assert!(!metrics.safety_invariants_hold());
    }
}
