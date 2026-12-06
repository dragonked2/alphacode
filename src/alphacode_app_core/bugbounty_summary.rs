//! Structured tool-run summaries for the bug bounty engine.
//!
//! The Sony session burned context by streaming thousands of lines of raw
//! scanner output into the reasoning loop. This module is the compact
//! replacement: every tool run produces one [`ToolRunSummary`] — counts,
//! status, error codes, and artifact paths — which is what the report, the
//! CLI JSON, and any downstream reasoning consume. The raw output stays in
//! the coverage artifacts on disk, retrievable per finding, and is never
//! the primary channel again.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::bugbounty_orchestrator::TaskCoverage;

/// Terminal status of one tool run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryStatus {
    /// Every hydrated call succeeded.
    Completed,
    /// Some calls succeeded; coverage is incomplete.
    Partial,
    /// No call succeeded.
    Failed,
}

impl SummaryStatus {
    /// Wire name of the status.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

/// The compact, structured result of one tool run.
///
/// Field names follow the post-session specification's schema so run
/// reports can be diffed and consumed mechanically across sessions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolRunSummary {
    /// Tool the task declared.
    pub tool: String,
    /// Binary that actually executed when resolution substituted a
    /// fallback for the declared tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_tool: Option<String>,
    /// Task the run belonged to.
    pub task_id: String,
    /// completed | partial | failed.
    pub status: SummaryStatus,
    /// Inputs actually attempted.
    pub targets_tested: usize,
    /// Observation lines this run ingested: scanner result lines for
    /// scanners, discovered items (URLs, hosts) for recon tools. These
    /// are unverified signals — the count of what the tool produced,
    /// never a count of vulnerabilities.
    pub alerts: usize,
    /// The same observations, viewed as unverified candidates: nothing
    /// in this number has passed the proof gate.
    pub potential_findings: usize,
    /// Findings that passed the proof gate (run-level attribution is not
    /// possible from coverage alone; the workflow fills this from the
    /// orchestrator's verified set when it builds the run summary).
    pub validated_findings: usize,
    /// Inputs skipped because their root cause was already recorded.
    pub duplicates: usize,
    /// Failed calls.
    pub errors: usize,
    /// Taxonomy codes of the failures (`INVALID_ARGUMENT`, …), in the
    /// order the failures were classified.
    pub error_codes: Vec<String>,
    /// Artifact paths (relative to the run directory) holding the raw
    /// evidence: input manifest, per-call transcripts, aggregate output.
    pub artifacts: Vec<String>,
    /// Observation lines dropped by the capture budget.
    pub omitted_lines: usize,
    /// Why execution stopped (all inputs attempted, budget, failures).
    pub stop_reason: String,
}

impl ToolRunSummary {
    /// Build the summary for one task from its persisted coverage audit.
    ///
    /// `error_codes` carries the classified failure codes the executor
    /// recorded for the attempt; `observations` is the number of lines
    /// the run's ingest produced. Everything else derives from the
    /// coverage record itself, so the summary can never claim more than
    /// the audit shows.
    pub fn from_coverage(
        coverage: &TaskCoverage,
        error_codes: Vec<String>,
        observations: usize,
    ) -> Self {
        let alerts = observations;
        let status = if coverage.successful_calls == 0 {
            SummaryStatus::Failed
        } else if coverage.is_partial() {
            SummaryStatus::Partial
        } else {
            SummaryStatus::Completed
        };
        let mut artifacts = vec![coverage.input_manifest.clone()];
        artifacts.extend(coverage.raw_artifacts.iter().cloned());
        Self {
            tool: coverage.tool.clone(),
            resolved_tool: coverage.resolved_tool.clone(),
            task_id: coverage.task_id.clone(),
            status,
            targets_tested: coverage.inputs_attempted,
            alerts,
            potential_findings: alerts,
            validated_findings: 0,
            duplicates: 0,
            errors: coverage.failed_input_indices.len(),
            error_codes,
            artifacts,
            omitted_lines: coverage.omitted_observation_lines,
            stop_reason: coverage.stop_reason.clone(),
        }
    }

    /// The summary as a JSON value, in the specification's shape.
    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "tool": self.tool,
            "task_id": self.task_id,
            "status": self.status.as_str(),
            "targets_tested": self.targets_tested,
            "alerts": self.alerts,
            "potential_findings": self.potential_findings,
            "validated_findings": self.validated_findings,
            "duplicates": self.duplicates,
            "errors": self.errors,
            "error_codes": self.error_codes,
            "artifacts": self.artifacts,
            "omitted_lines": self.omitted_lines,
            "stop_reason": self.stop_reason,
        });
        if let Some(resolved) = &self.resolved_tool {
            value["resolved_tool"] = json!(resolved);
        }
        value
    }

    /// One-line rendering for reports and terminal output.
    pub fn one_line(&self) -> String {
        format!(
            "{} [{}]: {} tested, {} errors, {} alerts, {} artifacts — {}",
            self.tool,
            self.status.as_str(),
            self.targets_tested,
            self.errors,
            self.alerts,
            self.artifacts.len(),
            self.stop_reason,
        )
    }
}

/// Aggregate a whole run's per-task summaries into the run-level view the
/// report leads with: totals plus the only two numbers that describe
/// research quality — how many candidates were produced and how many
/// survived validation.
pub fn aggregate_run(summaries: &[ToolRunSummary], verified_findings: usize) -> Value {
    let sum = |pick: fn(&ToolRunSummary) -> usize| summaries.iter().map(pick).sum::<usize>();
    json!({
        "tools_run": summaries.len(),
        "targets_tested": sum(|s| s.targets_tested),
        "alerts": sum(|s| s.alerts),
        "potential_findings": sum(|s| s.potential_findings),
        "validated_findings": verified_findings,
        "duplicates": sum(|s| s.duplicates),
        "errors": sum(|s| s.errors),
        "summaries": summaries.iter().map(ToolRunSummary::to_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage(successful: usize, failed: Vec<usize>, deferred: Vec<usize>) -> TaskCoverage {
        TaskCoverage {
            target: "example.test".into(),
            task_id: "recon_subfinder".into(),
            tool: "subfinder".into(),
            resolved_tool: None,
            inputs_planned: successful + failed.len() + deferred.len(),
            inputs_attempted: successful + failed.len(),
            successful_calls: successful,
            in_flight_input_index: None,
            failed_input_indices: failed,
            deferred_input_indices: deferred,
            omitted_observation_lines: 3,
            aggregate_output_truncated: false,
            stop_reason: "all hydrated calls attempted".into(),
            input_manifest: "coverage/x.inputs.json".into(),
            raw_artifacts: vec!["coverage/x-0.txt".into()],
            actor: None,
            input_endpoints: Vec::new(),
            finished_at: None,
        }
    }

    #[test]
    fn summary_reflects_the_coverage_audit_exactly() {
        let summary =
            ToolRunSummary::from_coverage(&coverage(2, vec![1], vec![]), vec!["TIMEOUT".into()], 5);
        assert_eq!(summary.status, SummaryStatus::Partial);
        assert_eq!(summary.targets_tested, 3);
        assert_eq!(summary.errors, 1);
        assert_eq!(summary.alerts, 5);
        assert_eq!(summary.potential_findings, 5);
        assert_eq!(summary.error_codes, vec!["TIMEOUT".to_string()]);
        assert_eq!(summary.artifacts.len(), 2);
        let value = summary.to_json();
        assert_eq!(value["status"], "partial");
        assert_eq!(value["tool"], "subfinder");
    }

    #[test]
    fn summary_attributes_the_declared_tool_and_names_the_fallback() {
        // Regression (v1.1.36 benchmark): an `amass` task whose binary
        // was missing ran the `subfinder` fallback, and the summary
        // reported the execution as subfinder's — the operator could
        // not tell which tools had actually been exercised.
        let mut cov = coverage(1, vec![], vec![]);
        cov.tool = "amass".into();
        cov.resolved_tool = Some("subfinder".into());
        let summary = ToolRunSummary::from_coverage(&cov, vec![], 3);
        assert_eq!(summary.tool, "amass");
        assert_eq!(summary.resolved_tool.as_deref(), Some("subfinder"));
        let value = summary.to_json();
        assert_eq!(value["tool"], "amass");
        assert_eq!(value["resolved_tool"], "subfinder");
        // No substitution, no field.
        let plain = ToolRunSummary::from_coverage(&coverage(1, vec![], vec![]), vec![], 1);
        assert!(plain.to_json().get("resolved_tool").is_none());
    }

    #[test]
    fn a_run_with_no_successful_call_is_failed_not_partial() {
        let summary = ToolRunSummary::from_coverage(&coverage(0, vec![0], vec![1]), vec![], 0);
        assert_eq!(summary.status, SummaryStatus::Failed);
    }

    #[test]
    fn aggregate_counts_the_run_without_inflating_validation() {
        let a = ToolRunSummary::from_coverage(&coverage(1, vec![], vec![]), vec![], 4);
        let b = ToolRunSummary::from_coverage(&coverage(1, vec![0], vec![]), vec![], 2);
        let agg = aggregate_run(&[a, b], 1);
        assert_eq!(agg["alerts"], 6);
        assert_eq!(agg["potential_findings"], 6);
        // Validated findings come from the proof gate, never from adding
        // up scanner alerts.
        assert_eq!(agg["validated_findings"], 1);
        assert_eq!(agg["errors"], 1);
    }
}
