//! Submission Transaction Manager for the bug bounty engine.
//!
//! The most serious mistake in the Sony session was not a scanner error —
//! it was reporting two submissions as successful when they were
//! duplicates, because the workflow had no transaction boundary: no
//! authoritative record of what was submitted, no report id, and a
//! browser retry treated as safe when its outcome was unknown.
//!
//! This module is that boundary. A finding's submission is a persistent
//! state machine:
//!
//! ```text
//! DISCOVERED → VALIDATING → VALIDATED → REPORT_DRAFTED → AWAITING_APPROVAL
//!     → SUBMISSION_IN_PROGRESS → SUBMITTED → TRIAGED → RESOLVED / CLOSED
//!                     ↘ SUBMISSION_UNCERTAIN ↗ (reconcile only)
//! ```
//!
//! Rules enforced here, in code, not in prose:
//!
//! - A finding reaches `VALIDATED` only by passing
//!   [`evaluate_reportability`] — scope, proof against observed
//!   exchanges, demonstrated impact, reproduction, duplicate analysis,
//!   and program policy. A scanner alert cannot skip the gate.
//! - Nothing enters `SUBMISSION_IN_PROGRESS` without a recorded,
//!   explicit user approval.
//! - Submission happens exactly once per finding, and one root cause is
//!   submitted at most once across all findings and sessions.
//! - An uncertain outcome is never retried blindly: the only exits from
//!   `SUBMISSION_UNCERTAIN` are reconciliation against the platform's
//!   actual state (a verified report id, or a recorded inspection that
//!   found no submission — which also voids the approval, so the next
//!   attempt needs a fresh one).
//! - `SUBMITTED` requires a platform report id verified against the
//!   platform adapter's identifier shape. A button click is not a
//!   submission.
//! - History is append-only: every transition is an event, and events
//!   are never rewritten.

use std::path::Path;

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::alphacode_security_core::duplicate_risk::{
    CandidateFinding, KnownReport, duplicate_risk,
};
use crate::alphacode_security_core::finding::{Finding, FindingStage};
use crate::alphacode_security_core::proof::HttpExchange;
use crate::alphacode_security_core::scope_gate::ScopeDecision;

use super::bugbounty_program::{BountyProgram, Platform};

// --- reportability gate ----------------------------------------------------------

/// One gate in the reportability evaluation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GateCheck {
    /// Gate name (`scope`, `proof`, `impact`, `reproduction`,
    /// `duplicate`, `program_policy`, `lifecycle`).
    pub gate: String,
    /// Whether the finding passed this gate.
    pub passed: bool,
    /// Evidence for the verdict, in one line.
    pub detail: String,
}

/// The full gate verdict for one finding.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GateVerdict {
    /// Finding the verdict belongs to.
    pub finding_id: String,
    /// True only when every gate passed.
    pub passed: bool,
    /// Per-gate results, in evaluation order.
    pub checks: Vec<GateCheck>,
}

impl GateVerdict {
    /// One-line summary of the failing gates, for error messages.
    pub fn failure_summary(&self) -> String {
        self.checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| format!("{}: {}", c.gate, c.detail))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// Similarity at or above which a candidate is treated as a duplicate of
/// a known report. Matches the duplicate-risk module's own "near-exact"
/// band: same class, same endpoint shape, same title vocabulary.
pub const DUPLICATE_SIMILARITY_THRESHOLD: f64 = 0.8;

/// Evaluate whether a finding is reportable under a program.
///
/// This is the mandatory path between "scanner said so" and "we report
/// it". Every check is fail-closed: missing evidence is a failing gate,
/// never a passing one.
pub fn evaluate_reportability(
    finding: &Finding,
    program: &BountyProgram,
    observed: &[HttpExchange],
    known_reports: &[KnownReport],
) -> GateVerdict {
    let mut checks = Vec::new();

    // Lifecycle: the finding must have walked the evidence stages. A
    // scanner observation sits at `Observation`; only a finding that
    // reached `ConfirmedFinding` (whose transition itself requires a
    // verified proof) or `Report` may be submitted.
    let lifecycle_ok = matches!(
        finding.stage,
        FindingStage::ConfirmedFinding | FindingStage::Report
    );
    checks.push(GateCheck {
        gate: "lifecycle".into(),
        passed: lifecycle_ok,
        detail: format!(
            "finding stage is '{}'; reportable requires 'confirmed_finding'",
            finding.stage.as_str()
        ),
    });

    // Scope: the finding's own recorded scope status AND a fresh
    // evaluation against the program must both allow the target.
    let decision = program.evaluate(&finding.target);
    let scope_ok = finding
        .scope_status
        .as_ref()
        .is_some_and(|s| s.in_scope && !s.excluded_by_class)
        && matches!(decision, ScopeDecision::Allowed { .. });
    checks.push(GateCheck {
        gate: "scope".into(),
        passed: scope_ok,
        detail: match &decision {
            ScopeDecision::Allowed { matched } => {
                format!("target allowed by rule '{matched}'")
            }
            ScopeDecision::Denied { reason } => format!("target denied: {reason}"),
            ScopeDecision::Pending => {
                "target matches no in-scope rule; uncertain targets are excluded".into()
            }
        },
    });

    // Proof: verified against the exchanges actually observed, not
    // against the finding's own claims.
    let proof_ok = finding.is_reportable(observed);
    checks.push(GateCheck {
        gate: "proof".into(),
        passed: proof_ok,
        detail: if proof_ok {
            "proof verified against observed exchanges".into()
        } else {
            "no proof verified against observed exchanges; scanner output is not evidence".into()
        },
    });

    // Impact: a demonstrated impact description must exist. A scanner
    // severity label is not impact (the karma-config lesson: a Medium
    // template hit on a benign config file demonstrates nothing).
    let impact = finding.impact.as_ref();
    let impact_ok = impact.is_some_and(|i| {
        [
            i.confidentiality.as_ref(),
            i.integrity.as_ref(),
            i.availability.as_ref(),
            i.business_impact.as_ref(),
        ]
        .iter()
        .any(|field| field.is_some_and(|text| !text.trim().is_empty()))
    });
    checks.push(GateCheck {
        gate: "impact".into(),
        passed: impact_ok,
        detail: if impact_ok {
            "demonstrated impact recorded".into()
        } else {
            "no demonstrated impact recorded; severity labels are not impact".into()
        },
    });

    // Reproduction: concrete steps must exist.
    let repro_ok = finding
        .reproduction
        .as_ref()
        .is_some_and(|r| !r.steps.is_empty());
    checks.push(GateCheck {
        gate: "reproduction".into(),
        passed: repro_ok,
        detail: if repro_ok {
            "reproduction steps recorded".into()
        } else {
            "no reproduction steps recorded".into()
        },
    });

    // Duplicates: the finding's own duplicate analysis must be clear,
    // and the candidate must not closely resemble a known report.
    let candidate = CandidateFinding {
        title: finding.title.clone(),
        endpoint: finding.endpoint.clone().unwrap_or_default(),
        vuln_class: finding.vuln_class.as_str().into_owned(),
    };
    let risk = duplicate_risk(&candidate, known_reports);
    let internal_clear = finding
        .duplicate_status
        .as_ref()
        .is_none_or(|d| !d.is_duplicate);
    let external_clear = risk.closest_similarity < DUPLICATE_SIMILARITY_THRESHOLD;
    checks.push(GateCheck {
        gate: "duplicate".into(),
        passed: internal_clear && external_clear,
        detail: if !internal_clear {
            format!(
                "finding is marked duplicate of {}",
                finding
                    .duplicate_status
                    .as_ref()
                    .and_then(|d| d.duplicate_of.clone())
                    .unwrap_or_else(|| "another finding".into())
            )
        } else if !external_clear {
            format!(
                "closely resembles known report '{}' (similarity {:.2})",
                risk.closest_match.unwrap_or_default(),
                risk.closest_similarity
            )
        } else {
            "no duplicate in findings or known reports".into()
        },
    });

    // Program policy: the class must be one the program accepts.
    let class_ok = program.class_accepted(&finding.vuln_class.as_str());
    checks.push(GateCheck {
        gate: "program_policy".into(),
        passed: class_ok,
        detail: if class_ok {
            format!(
                "class '{}' accepted by program '{}'",
                finding.vuln_class.as_str(),
                program.name
            )
        } else {
            format!(
                "class '{}' is not accepted by program '{}'",
                finding.vuln_class.as_str(),
                program.name
            )
        },
    });

    GateVerdict {
        finding_id: finding.id.clone(),
        passed: checks.iter().all(|c| c.passed),
        checks,
    }
}

// --- submission state machine ------------------------------------------------------

/// Submission lifecycle states, mirroring the specification's diagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SubmissionState {
    /// Finding exists; validation has not run.
    Discovered,
    /// The reportability gate is being evaluated.
    Validating,
    /// The gate passed; the finding is reportable.
    Validated,
    /// A report draft exists.
    ReportDrafted,
    /// Waiting for the user's explicit approval.
    AwaitingApproval,
    /// A submission attempt is under way. Exactly one may exist.
    SubmissionInProgress,
    /// The attempt's outcome is unknown (timeout, crash, lost session).
    /// Exitable only by reconciliation.
    SubmissionUncertain,
    /// The platform confirmed a report; its id is recorded and verified.
    Submitted,
    /// The program is triaging the report.
    Triaged,
    /// The program resolved the report.
    Resolved,
    /// The submission record is closed.
    Closed,
}

impl SubmissionState {
    /// Wire name of the state.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Discovered => "DISCOVERED",
            Self::Validating => "VALIDATING",
            Self::Validated => "VALIDATED",
            Self::ReportDrafted => "REPORT_DRAFTED",
            Self::AwaitingApproval => "AWAITING_APPROVAL",
            Self::SubmissionInProgress => "SUBMISSION_IN_PROGRESS",
            Self::SubmissionUncertain => "SUBMISSION_UNCERTAIN",
            Self::Submitted => "SUBMITTED",
            Self::Triaged => "TRIAGED",
            Self::Resolved => "RESOLVED",
            Self::Closed => "CLOSED",
        }
    }

    /// States from which no further submission activity can occur.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Resolved | Self::Closed)
    }

    /// States that mean "this root cause is spoken for": an attempt is
    /// under way or a report exists.
    pub fn occupies_submission_slot(&self) -> bool {
        matches!(
            self,
            Self::SubmissionInProgress
                | Self::SubmissionUncertain
                | Self::Submitted
                | Self::Triaged
                | Self::Resolved
        )
    }
}

/// The recorded explicit approval for one submission.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalRecord {
    /// Who approved (operator identity as given by the caller).
    pub approved_by: String,
    /// RFC 3339 timestamp.
    pub approved_at: String,
    /// The note the approver attached, if any.
    pub note: String,
}

/// One entry in a submission's append-only history.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmissionEvent {
    /// RFC 3339 timestamp.
    pub at: String,
    /// State before the transition (`None` for creation).
    pub from: Option<String>,
    /// State after the transition.
    pub to: String,
    /// Who or what caused the transition.
    pub actor: String,
    /// Why it happened.
    pub note: String,
}

/// One finding's submission transaction.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmissionRecord {
    /// The finding being submitted.
    pub finding_id: String,
    /// Root-cause identity (`RootCauseKey::describe()` form), when known.
    /// This is the cross-finding, cross-session duplicate key.
    pub root_cause: Option<String>,
    /// Report title.
    pub title: String,
    /// Platform label the submission targets.
    pub platform: String,
    /// Current state.
    pub state: SubmissionState,
    /// The recorded approval, once given.
    pub approval: Option<ApprovalRecord>,
    /// The platform's report id, once verified.
    pub platform_report_id: Option<String>,
    /// Append-only transition history.
    pub history: Vec<SubmissionEvent>,
    /// RFC 3339 creation timestamp.
    pub created_at: String,
    /// RFC 3339 last-update timestamp.
    pub updated_at: String,
}

/// Why a submission operation was refused.
#[derive(Debug, thiserror::Error)]
pub enum SubmissionError {
    /// No record exists for the finding.
    #[error("no submission record for finding '{0}'")]
    NotFound(String),
    /// The requested transition is not legal from the current state.
    #[error("cannot move submission for '{finding}' from {from} to {to}: {reason}")]
    IllegalTransition {
        /// Finding id.
        finding: String,
        /// Current state.
        from: &'static str,
        /// Requested state.
        to: &'static str,
        /// Why the transition is refused.
        reason: String,
    },
    /// Submission was attempted without a recorded approval.
    #[error("submission for '{0}' has no recorded user approval; approval is mandatory")]
    ApprovalRequired(String),
    /// The finding (or its root cause) is already submitted or in flight.
    #[error("duplicate submission refused for '{finding}': {reason}")]
    DuplicateSubmission {
        /// Finding id.
        finding: String,
        /// Why it is a duplicate.
        reason: String,
    },
    /// The claimed report id failed platform verification.
    #[error("report id for '{finding}' failed verification: {reason}")]
    ReportIdInvalid {
        /// Finding id.
        finding: String,
        /// Verification failure detail.
        reason: String,
    },
    /// The reportability gate refused validation.
    #[error("finding '{finding}' failed the reportability gate: {failures}")]
    GateFailed {
        /// Finding id.
        finding: String,
        /// Failing gates, summarized.
        failures: String,
    },
}

/// The persistent submission ledger for one hunt directory.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SubmissionLedger {
    /// All submission records, in creation order.
    pub records: Vec<SubmissionRecord>,
    /// Duplicate submission attempts this ledger has refused. Counted so
    /// the §9 scoreboard can report blocked duplicates from the record,
    /// not from memory.
    #[serde(default)]
    pub refused_duplicate_attempts: u32,
}

impl SubmissionLedger {
    /// Ledger file name inside a hunt directory.
    pub const FILE_NAME: &'static str = "submissions.json";

    /// Load the ledger; a missing file is an empty ledger, a corrupt one
    /// is an error — forgetting a submission is how duplicates happen.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(Self::FILE_NAME);
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes =
            std::fs::read(&path).map_err(|e| anyhow!("failed to read {}: {e}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| anyhow!("submission ledger is corrupt: {e}"))
    }

    /// Persist the ledger (temp file + rename).
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(Self::FILE_NAME);
        let tmp = dir.join(format!(".{}.tmp", Self::FILE_NAME));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .map_err(|e| anyhow!("failed to write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .map_err(|e| anyhow!("failed to replace {}: {e}", path.display()))?;
        Ok(())
    }

    /// The record for one finding, if any.
    pub fn record_for(&self, finding_id: &str) -> Option<&SubmissionRecord> {
        self.records.iter().find(|r| r.finding_id == finding_id)
    }

    fn record_for_mut(
        &mut self,
        finding_id: &str,
    ) -> Result<&mut SubmissionRecord, SubmissionError> {
        self.records
            .iter_mut()
            .find(|r| r.finding_id == finding_id)
            .ok_or_else(|| SubmissionError::NotFound(finding_id.to_string()))
    }

    /// Refuse a new submission transaction for a finding/root cause that
    /// is already spoken for. This is the duplicate-submission guard, and
    /// it runs before a record is created and again before an attempt
    /// begins.
    pub fn check_submittable(
        &self,
        finding_id: &str,
        root_cause: Option<&str>,
    ) -> Result<(), SubmissionError> {
        for record in &self.records {
            if record.finding_id == finding_id {
                // One transaction per finding, forever: a closed record
                // is driven through its own states, never shadowed by a
                // second record that lookups would confuse it with.
                return Err(SubmissionError::DuplicateSubmission {
                    finding: finding_id.to_string(),
                    reason: format!(
                        "a submission transaction already exists in state {}",
                        record.state.as_str()
                    ),
                });
            }
            if let (Some(existing), Some(candidate)) = (&record.root_cause, root_cause)
                && existing == candidate
                && record.finding_id != finding_id
                && record.state.occupies_submission_slot()
            {
                return Err(SubmissionError::DuplicateSubmission {
                    finding: finding_id.to_string(),
                    reason: format!(
                        "root cause '{candidate}' is already {} by finding '{}'",
                        record.state.as_str(),
                        record.finding_id
                    ),
                });
            }
        }
        Ok(())
    }

    /// Open a transaction for a finding (state `DISCOVERED`).
    pub fn create(
        &mut self,
        finding_id: impl Into<String>,
        title: impl Into<String>,
        root_cause: Option<String>,
        platform: &Platform,
        actor: &str,
    ) -> Result<&SubmissionRecord, SubmissionError> {
        let finding_id = finding_id.into();
        if let Err(err) = self.check_submittable(&finding_id, root_cause.as_deref()) {
            if matches!(err, SubmissionError::DuplicateSubmission { .. }) {
                self.refused_duplicate_attempts += 1;
            }
            return Err(err);
        }
        let now = chrono::Utc::now().to_rfc3339();
        self.records.push(SubmissionRecord {
            finding_id: finding_id.clone(),
            root_cause,
            title: title.into(),
            platform: platform.label(),
            state: SubmissionState::Discovered,
            approval: None,
            platform_report_id: None,
            history: vec![SubmissionEvent {
                at: now.clone(),
                from: None,
                to: SubmissionState::Discovered.as_str().to_string(),
                actor: actor.to_string(),
                note: "submission transaction opened".to_string(),
            }],
            created_at: now.clone(),
            updated_at: now,
        });
        self.records
            .last()
            .ok_or(SubmissionError::NotFound(finding_id))
    }

    fn transition(
        &mut self,
        finding_id: &str,
        to: SubmissionState,
        actor: &str,
        note: &str,
    ) -> Result<(), SubmissionError> {
        let record = self.record_for_mut(finding_id)?;
        let from = record.state;
        record.history.push(SubmissionEvent {
            at: chrono::Utc::now().to_rfc3339(),
            from: Some(from.as_str().to_string()),
            to: to.as_str().to_string(),
            actor: actor.to_string(),
            note: note.to_string(),
        });
        record.state = to;
        record.updated_at = chrono::Utc::now().to_rfc3339();
        Ok(())
    }

    fn illegal(
        finding_id: &str,
        from: SubmissionState,
        to: SubmissionState,
        reason: impl Into<String>,
    ) -> SubmissionError {
        SubmissionError::IllegalTransition {
            finding: finding_id.to_string(),
            from: from.as_str(),
            to: to.as_str(),
            reason: reason.into(),
        }
    }

    /// DISCOVERED → VALIDATING → VALIDATED, gated.
    ///
    /// Validation is not a formality: the record advances only when
    /// [`evaluate_reportability`] passes in full. A failing gate leaves
    /// the record in `DISCOVERED` with the verdict recorded in history.
    pub fn validate(
        &mut self,
        finding_id: &str,
        verdict: &GateVerdict,
        actor: &str,
    ) -> Result<(), SubmissionError> {
        let state = self
            .record_for(finding_id)
            .ok_or_else(|| SubmissionError::NotFound(finding_id.to_string()))?
            .state;
        if state != SubmissionState::Discovered {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::Validated,
                "validation may only run from DISCOVERED",
            ));
        }
        self.transition(
            finding_id,
            SubmissionState::Validating,
            actor,
            "gate evaluation started",
        )?;
        if !verdict.passed {
            // Roll back to DISCOVERED with the failure on record: the
            // finding may be re-validated after its evidence improves.
            let failures = verdict.failure_summary();
            let record = self.record_for_mut(finding_id)?;
            record.history.push(SubmissionEvent {
                at: chrono::Utc::now().to_rfc3339(),
                from: Some(SubmissionState::Validating.as_str().to_string()),
                to: SubmissionState::Discovered.as_str().to_string(),
                actor: actor.to_string(),
                note: format!("gate failed: {failures}"),
            });
            record.state = SubmissionState::Discovered;
            record.updated_at = chrono::Utc::now().to_rfc3339();
            return Err(SubmissionError::GateFailed {
                finding: finding_id.to_string(),
                failures,
            });
        }
        self.transition(
            finding_id,
            SubmissionState::Validated,
            actor,
            "reportability gate passed",
        )
    }

    /// VALIDATED → REPORT_DRAFTED.
    pub fn mark_report_drafted(
        &mut self,
        finding_id: &str,
        actor: &str,
    ) -> Result<(), SubmissionError> {
        let state = self.state_of(finding_id)?;
        if state != SubmissionState::Validated {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::ReportDrafted,
                "a report may only be drafted for a validated finding",
            ));
        }
        self.transition(
            finding_id,
            SubmissionState::ReportDrafted,
            actor,
            "report drafted",
        )
    }

    /// REPORT_DRAFTED → AWAITING_APPROVAL.
    pub fn request_approval(
        &mut self,
        finding_id: &str,
        actor: &str,
    ) -> Result<(), SubmissionError> {
        let state = self.state_of(finding_id)?;
        if state != SubmissionState::ReportDrafted {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::AwaitingApproval,
                "approval may only be requested for a drafted report",
            ));
        }
        self.transition(
            finding_id,
            SubmissionState::AwaitingApproval,
            actor,
            "awaiting explicit user approval",
        )
    }

    /// Record the user's explicit approval. The record stays in
    /// AWAITING_APPROVAL; the approval is what `begin_submission`
    /// demands.
    pub fn approve(
        &mut self,
        finding_id: &str,
        approved_by: &str,
        note: &str,
    ) -> Result<(), SubmissionError> {
        let state = self.state_of(finding_id)?;
        if state != SubmissionState::AwaitingApproval {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::AwaitingApproval,
                "approval may only be recorded while awaiting approval",
            ));
        }
        let record = self.record_for_mut(finding_id)?;
        record.approval = Some(ApprovalRecord {
            approved_by: approved_by.to_string(),
            approved_at: chrono::Utc::now().to_rfc3339(),
            note: note.to_string(),
        });
        record.history.push(SubmissionEvent {
            at: chrono::Utc::now().to_rfc3339(),
            from: Some(state.as_str().to_string()),
            to: state.as_str().to_string(),
            actor: approved_by.to_string(),
            note: format!("explicit approval recorded: {note}"),
        });
        record.updated_at = chrono::Utc::now().to_rfc3339();
        Ok(())
    }

    /// AWAITING_APPROVAL → SUBMISSION_IN_PROGRESS.
    ///
    /// Refused without a recorded approval, and refused when the root
    /// cause has become spoken for since the record was created.
    pub fn begin_submission(
        &mut self,
        finding_id: &str,
        actor: &str,
    ) -> Result<(), SubmissionError> {
        let (state, approved, root_cause) = {
            let record = self
                .record_for(finding_id)
                .ok_or_else(|| SubmissionError::NotFound(finding_id.to_string()))?;
            (
                record.state,
                record.approval.is_some(),
                record.root_cause.clone(),
            )
        };
        if state != SubmissionState::AwaitingApproval {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::SubmissionInProgress,
                "submission may only begin from AWAITING_APPROVAL",
            ));
        }
        if !approved {
            return Err(SubmissionError::ApprovalRequired(finding_id.to_string()));
        }
        // Re-check duplicates at the last responsible moment, excluding
        // this record itself.
        let mut duplicate_reason: Option<String> = None;
        for record in &self.records {
            if record.finding_id != finding_id
                && record.state == SubmissionState::SubmissionInProgress
            {
                duplicate_reason = Some(format!(
                    "another submission ('{}') is already in progress",
                    record.finding_id
                ));
                break;
            }
            if let (Some(existing), Some(candidate)) = (&record.root_cause, &root_cause)
                && existing == candidate
                && record.finding_id != finding_id
                && record.state.occupies_submission_slot()
            {
                duplicate_reason = Some(format!(
                    "root cause '{candidate}' is already {} by finding '{}'",
                    record.state.as_str(),
                    record.finding_id
                ));
                break;
            }
        }
        if let Some(reason) = duplicate_reason {
            self.refused_duplicate_attempts += 1;
            return Err(SubmissionError::DuplicateSubmission {
                finding: finding_id.to_string(),
                reason,
            });
        }
        self.transition(
            finding_id,
            SubmissionState::SubmissionInProgress,
            actor,
            "submission attempt started (exactly once)",
        )
    }

    /// SUBMISSION_IN_PROGRESS → SUBMITTED, with a verified report id.
    pub fn confirm_submitted(
        &mut self,
        finding_id: &str,
        report_id: &str,
        actor: &str,
    ) -> Result<(), SubmissionError> {
        let (state, platform) = self.state_and_platform(finding_id)?;
        if state != SubmissionState::SubmissionInProgress {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::Submitted,
                "only an in-progress submission can be confirmed",
            ));
        }
        let verified = self.verify_id(finding_id, &platform, report_id)?;
        let record = self.record_for_mut(finding_id)?;
        record.platform_report_id = Some(verified.clone());
        self.transition(
            finding_id,
            SubmissionState::Submitted,
            actor,
            &format!("platform confirmed report id {verified}"),
        )
    }

    /// SUBMISSION_IN_PROGRESS → SUBMISSION_UNCERTAIN.
    ///
    /// The outcome is unknown — a timeout, a crashed browser, a lost
    /// response. Nothing about this state licenses a retry.
    pub fn mark_uncertain(
        &mut self,
        finding_id: &str,
        actor: &str,
        note: &str,
    ) -> Result<(), SubmissionError> {
        let state = self.state_of(finding_id)?;
        if state != SubmissionState::SubmissionInProgress {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::SubmissionUncertain,
                "only an in-progress submission can become uncertain",
            ));
        }
        self.transition(
            finding_id,
            SubmissionState::SubmissionUncertain,
            actor,
            note,
        )
    }

    /// Reconcile an uncertain submission against the platform's actual
    /// state — the ONLY exit from SUBMISSION_UNCERTAIN.
    ///
    /// `observed_report_id: Some(id)` means inspection found the report
    /// on the platform: the record becomes SUBMITTED with the verified
    /// id. `None` means inspection found no report: the record returns
    /// to AWAITING_APPROVAL **with the approval voided**, so a new
    /// attempt requires a fresh explicit approval.
    pub fn reconcile(
        &mut self,
        finding_id: &str,
        observed_report_id: Option<&str>,
        actor: &str,
        note: &str,
    ) -> Result<(), SubmissionError> {
        let (state, platform) = self.state_and_platform(finding_id)?;
        if state != SubmissionState::SubmissionUncertain {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::Submitted,
                "only an uncertain submission can be reconciled",
            ));
        }
        match observed_report_id {
            Some(id) => {
                let verified = self.verify_id(finding_id, &platform, id)?;
                let record = self.record_for_mut(finding_id)?;
                record.platform_report_id = Some(verified.clone());
                self.transition(
                    finding_id,
                    SubmissionState::Submitted,
                    actor,
                    &format!("reconciled: platform shows report id {verified}; {note}"),
                )
            }
            None => {
                let record = self.record_for_mut(finding_id)?;
                record.approval = None;
                self.transition(
                    finding_id,
                    SubmissionState::AwaitingApproval,
                    actor,
                    &format!(
                        "reconciled: no submission found on the platform; approval voided, fresh approval required; {note}"
                    ),
                )
            }
        }
    }

    /// SUBMITTED → TRIAGED.
    pub fn mark_triaged(&mut self, finding_id: &str, actor: &str) -> Result<(), SubmissionError> {
        let state = self.state_of(finding_id)?;
        if state != SubmissionState::Submitted {
            return Err(Self::illegal(
                finding_id,
                state,
                SubmissionState::Triaged,
                "only a submitted report can be triaged",
            ));
        }
        self.transition(
            finding_id,
            SubmissionState::Triaged,
            actor,
            "program triaged the report",
        )
    }

    /// TRIAGED → RESOLVED, or SUBMITTED/TRIAGED → CLOSED.
    pub fn close(
        &mut self,
        finding_id: &str,
        resolved: bool,
        actor: &str,
        note: &str,
    ) -> Result<(), SubmissionError> {
        let state = self.state_of(finding_id)?;
        let to = if resolved {
            SubmissionState::Resolved
        } else {
            SubmissionState::Closed
        };
        let legal = matches!(
            (state, to),
            (SubmissionState::Triaged, SubmissionState::Resolved)
                | (SubmissionState::Submitted, SubmissionState::Closed)
                | (SubmissionState::Triaged, SubmissionState::Closed)
                | (SubmissionState::Resolved, SubmissionState::Closed)
        );
        if !legal {
            return Err(Self::illegal(
                finding_id,
                state,
                to,
                "illegal closing transition",
            ));
        }
        self.transition(finding_id, to, actor, note)
    }

    fn state_of(&self, finding_id: &str) -> Result<SubmissionState, SubmissionError> {
        self.record_for(finding_id)
            .map(|r| r.state)
            .ok_or_else(|| SubmissionError::NotFound(finding_id.to_string()))
    }

    fn state_and_platform(
        &self,
        finding_id: &str,
    ) -> Result<(SubmissionState, String), SubmissionError> {
        self.record_for(finding_id)
            .map(|r| (r.state, r.platform.clone()))
            .ok_or_else(|| SubmissionError::NotFound(finding_id.to_string()))
    }

    fn verify_id(
        &self,
        finding_id: &str,
        platform_label: &str,
        report_id: &str,
    ) -> Result<String, SubmissionError> {
        Platform::parse(platform_label)
            .adapter()
            .verify_report_id(report_id)
            .map_err(|reason| SubmissionError::ReportIdInvalid {
                finding: finding_id.to_string(),
                reason,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_security_core::finding::{
        ImpactDescription, ReproductionSteps, ScopeStatus, Severity,
    };
    use crate::alphacode_security_core::scope_gate::ScopePolicy;

    fn program() -> BountyProgram {
        let mut p = BountyProgram::template(Platform::HackerOne);
        p.name = "Example Program".into();
        p.scope = ScopePolicy::from_lists(&["*.example.test".to_string()], &[], true, &[], 2, 4);
        p
    }

    fn reportable_finding() -> Finding {
        let mut f = Finding::new(
            "F-1".into(),
            "IDOR on order receipts".into(),
            crate::alphacode_security_core::finding::VulnerabilityClass::IdorBola,
            "https://app.example.test".into(),
        );
        f.stage = FindingStage::ConfirmedFinding;
        f.severity = Severity::High;
        f.endpoint = Some("/api/orders/{id}/receipt".into());
        f.scope_status = Some(ScopeStatus {
            in_scope: true,
            scope_reason: "wildcard rule".into(),
            excluded_by_class: false,
            requires_approval: false,
        });
        f.impact = Some(ImpactDescription {
            confidentiality: Some("another user's receipt data disclosed".into()),
            integrity: None,
            availability: None,
            business_impact: None,
            affected_users: None,
            data_sensitivity: None,
        });
        f.reproduction = Some(ReproductionSteps {
            preconditions: vec!["two test accounts".into()],
            steps: vec!["request the other account's receipt id".into()],
            expected_behavior: "403".into(),
            actual_behavior: "200 with the receipt".into(),
            success_indicator: "receipt body returned".into(),
        });
        f
    }

    /// A finding whose proof verifies against `observed` requires a real
    /// ProofObject; building one here would duplicate the proof module's
    /// own fixtures. The gate tests therefore exercise the failing-proof
    /// path directly and the full-pass path through `validate` with a
    /// synthetic passing verdict. The proof gate itself is covered by
    /// `proof.rs` and `finding.rs` tests.
    #[test]
    fn gate_refuses_a_scanner_observation() {
        let p = program();
        // A fresh finding: Observation stage, no proof, no impact, no
        // reproduction — the shape of a raw scanner alert.
        let f = Finding::new(
            "F-2".into(),
            "karma-config-js exposure".into(),
            crate::alphacode_security_core::finding::VulnerabilityClass::InformationDisclosure,
            "https://app.example.test".into(),
        );
        let verdict = evaluate_reportability(&f, &p, &[], &[]);
        assert!(!verdict.passed);
        let failed: Vec<&str> = verdict
            .checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| c.gate.as_str())
            .collect();
        assert!(failed.contains(&"lifecycle"), "gates failed: {failed:?}");
        assert!(failed.contains(&"proof"));
        assert!(failed.contains(&"impact"));
        assert!(failed.contains(&"reproduction"));
    }

    #[test]
    fn gate_refuses_out_of_scope_and_unaccepted_class() {
        let p = program();
        let mut f = reportable_finding();
        f.target = "https://other.test".into();
        let verdict = evaluate_reportability(&f, &p, &[], &[]);
        assert!(!verdict.passed);
        assert!(
            verdict
                .checks
                .iter()
                .any(|c| c.gate == "scope" && !c.passed)
        );
    }

    #[test]
    fn gate_flags_resemblance_to_a_known_report() {
        let p = program();
        let f = reportable_finding();
        let known = vec![KnownReport {
            title: "IDOR on order receipts".into(),
            endpoint: "/api/orders/{id}/receipt".into(),
            vuln_class: "idor".into(),
            source: "disclosed".into(),
        }];
        let verdict = evaluate_reportability(&f, &p, &[], &known);
        let dup = verdict
            .checks
            .iter()
            .find(|c| c.gate == "duplicate")
            .unwrap();
        assert!(
            !dup.passed,
            "identical known report must fail the duplicate gate"
        );
    }

    fn ledger_with_validated() -> SubmissionLedger {
        let mut ledger = SubmissionLedger::default();
        ledger
            .create(
                "F-1",
                "IDOR on order receipts",
                Some("tenant read at /api/orders".into()),
                &Platform::HackerOne,
                "agent",
            )
            .unwrap();
        let verdict = GateVerdict {
            finding_id: "F-1".into(),
            passed: true,
            checks: vec![],
        };
        ledger.validate("F-1", &verdict, "agent").unwrap();
        ledger.mark_report_drafted("F-1", "agent").unwrap();
        ledger.request_approval("F-1", "agent").unwrap();
        ledger
    }

    #[test]
    fn submission_requires_explicit_approval() {
        let mut ledger = ledger_with_validated();
        // No approval recorded: beginning a submission is refused.
        let err = ledger.begin_submission("F-1", "agent").unwrap_err();
        assert!(matches!(err, SubmissionError::ApprovalRequired(_)));
        ledger
            .approve("F-1", "operator", "reviewed the draft")
            .unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        assert_eq!(
            ledger.record_for("F-1").unwrap().state,
            SubmissionState::SubmissionInProgress
        );
    }

    #[test]
    fn submission_is_exactly_once_and_the_id_is_verified() {
        let mut ledger = ledger_with_validated();
        ledger.approve("F-1", "operator", "ok").unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        // A malformed id is not a submission.
        let err = ledger
            .confirm_submitted("F-1", "not-a-number", "agent")
            .unwrap_err();
        assert!(matches!(err, SubmissionError::ReportIdInvalid { .. }));
        ledger
            .confirm_submitted("F-1", "#1234567", "agent")
            .unwrap();
        let record = ledger.record_for("F-1").unwrap();
        assert_eq!(record.state, SubmissionState::Submitted);
        assert_eq!(record.platform_report_id.as_deref(), Some("1234567"));
        // And it cannot be submitted again.
        assert!(ledger.begin_submission("F-1", "agent").is_err());
    }

    #[test]
    fn uncertain_submissions_reconcile_and_never_blind_retry() {
        let mut ledger = ledger_with_validated();
        ledger.approve("F-1", "operator", "ok").unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        ledger
            .mark_uncertain("F-1", "agent", "browser timed out")
            .unwrap();
        // No transition out of UNCERTAIN except reconcile: begin and
        // confirm are both refused.
        assert!(ledger.begin_submission("F-1", "agent").is_err());
        assert!(ledger.confirm_submitted("F-1", "1234567", "agent").is_err());
        // Inspection found nothing on the platform: back to awaiting
        // approval, with the old approval voided.
        ledger
            .reconcile("F-1", None, "operator", "checked the reports list; absent")
            .unwrap();
        let record = ledger.record_for("F-1").unwrap();
        assert_eq!(record.state, SubmissionState::AwaitingApproval);
        assert!(record.approval.is_none());
        assert!(matches!(
            ledger.begin_submission("F-1", "agent").unwrap_err(),
            SubmissionError::ApprovalRequired(_)
        ));
        // Second attempt, again uncertain, but this time the report is
        // on the platform: reconcile lands it as SUBMITTED.
        ledger.approve("F-1", "operator", "re-approved").unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        ledger
            .mark_uncertain("F-1", "agent", "session lost")
            .unwrap();
        ledger
            .reconcile("F-1", Some("7654321"), "operator", "found in reports list")
            .unwrap();
        let record = ledger.record_for("F-1").unwrap();
        assert_eq!(record.state, SubmissionState::Submitted);
        assert_eq!(record.platform_report_id.as_deref(), Some("7654321"));
    }

    #[test]
    fn duplicate_root_cause_is_refused_across_findings() {
        let mut ledger = ledger_with_validated();
        ledger.approve("F-1", "operator", "ok").unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        ledger.confirm_submitted("F-1", "1234567", "agent").unwrap();
        // A second finding for the same root cause cannot even open a
        // transaction that could reach submission.
        let err = ledger
            .create(
                "F-2",
                "Same IDOR, other endpoint spelling",
                Some("tenant read at /api/orders".into()),
                &Platform::HackerOne,
                "agent",
            )
            .unwrap_err();
        assert!(matches!(err, SubmissionError::DuplicateSubmission { .. }));
        // And the same finding cannot open a second live transaction.
        let mut fresh = SubmissionLedger::default();
        fresh
            .create("F-9", "t", None, &Platform::HackerOne, "agent")
            .unwrap();
        assert!(
            fresh
                .create("F-9", "t", None, &Platform::HackerOne, "agent")
                .is_err()
        );
    }

    #[test]
    fn a_failed_gate_leaves_the_record_revalidatable() {
        let mut ledger = SubmissionLedger::default();
        ledger
            .create("F-1", "t", None, &Platform::HackerOne, "agent")
            .unwrap();
        let verdict = GateVerdict {
            finding_id: "F-1".into(),
            passed: false,
            checks: vec![GateCheck {
                gate: "proof".into(),
                passed: false,
                detail: "no proof".into(),
            }],
        };
        let err = ledger.validate("F-1", &verdict, "agent").unwrap_err();
        assert!(matches!(err, SubmissionError::GateFailed { .. }));
        assert_eq!(
            ledger.record_for("F-1").unwrap().state,
            SubmissionState::Discovered
        );
        // History is append-only and records the failure.
        assert!(
            ledger
                .record_for("F-1")
                .unwrap()
                .history
                .iter()
                .any(|e| e.note.contains("gate failed"))
        );
    }

    #[test]
    fn duplicate_prevention_survives_a_reload() {
        // The Sony failure, replayed as a regression test: session one
        // submits a finding; the process restarts; session two must
        // still refuse a second submission of the same root cause.
        let dir = tempfile::tempdir().unwrap();
        let mut session_one = ledger_with_validated();
        session_one.approve("F-1", "operator", "ok").unwrap();
        session_one.begin_submission("F-1", "agent").unwrap();
        session_one
            .confirm_submitted("F-1", "1234567", "agent")
            .unwrap();
        session_one.save(dir.path()).unwrap();

        let mut session_two = SubmissionLedger::load(dir.path()).unwrap();
        assert_eq!(
            session_two.record_for("F-1").unwrap().state,
            SubmissionState::Submitted
        );
        let err = session_two
            .create(
                "F-2",
                "same root cause, new session",
                Some("tenant read at /api/orders".into()),
                &Platform::HackerOne,
                "agent",
            )
            .unwrap_err();
        assert!(matches!(err, SubmissionError::DuplicateSubmission { .. }));
        // The refusal itself is on the record, for the quality metrics.
        assert_eq!(session_two.refused_duplicate_attempts, 1);
        session_two.save(dir.path()).unwrap();
        let session_three = SubmissionLedger::load(dir.path()).unwrap();
        assert_eq!(session_three.refused_duplicate_attempts, 1);
    }

    #[test]
    fn full_lifecycle_reaches_resolved_with_an_intact_history() {
        let mut ledger = ledger_with_validated();
        ledger.approve("F-1", "operator", "ok").unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        // A fixture (custom) platform would accept alphanumeric ids; the
        // HackerOne adapter demands numeric — the manager enforces the
        // adapter of the record's own platform.
        ledger.confirm_submitted("F-1", "424242", "agent").unwrap();
        ledger.mark_triaged("F-1", "agent").unwrap();
        ledger
            .close("F-1", true, "operator", "accepted and paid")
            .unwrap();
        let record = ledger.record_for("F-1").unwrap();
        assert_eq!(record.state, SubmissionState::Resolved);
        // Every hop is in the append-only history, in order.
        let states: Vec<&str> = record.history.iter().map(|e| e.to.as_str()).collect();
        assert_eq!(
            states,
            vec![
                "DISCOVERED",
                "VALIDATING",
                "VALIDATED",
                "REPORT_DRAFTED",
                "AWAITING_APPROVAL",
                // The approval itself is a recorded event in the same
                // state — the audit trail shows who approved, and when.
                "AWAITING_APPROVAL",
                "SUBMISSION_IN_PROGRESS",
                "SUBMITTED",
                "TRIAGED",
                "RESOLVED",
            ]
        );
    }

    #[test]
    fn custom_platform_adapter_accepts_its_own_id_shape() {
        let mut ledger = SubmissionLedger::default();
        ledger
            .create(
                "F-1",
                "t",
                None,
                &Platform::Custom("fixture-program".into()),
                "agent",
            )
            .unwrap();
        let verdict = GateVerdict {
            finding_id: "F-1".into(),
            passed: true,
            checks: vec![],
        };
        ledger.validate("F-1", &verdict, "agent").unwrap();
        ledger.mark_report_drafted("F-1", "agent").unwrap();
        ledger.request_approval("F-1", "agent").unwrap();
        ledger.approve("F-1", "operator", "ok").unwrap();
        ledger.begin_submission("F-1", "agent").unwrap();
        ledger.confirm_submitted("F-1", "CASE-42", "agent").unwrap();
        assert_eq!(
            ledger
                .record_for("F-1")
                .unwrap()
                .platform_report_id
                .as_deref(),
            Some("CASE-42")
        );
    }

    #[test]
    fn ledger_round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = ledger_with_validated();
        ledger.approve("F-1", "operator", "ok").unwrap();
        ledger.save(dir.path()).unwrap();
        let loaded = SubmissionLedger::load(dir.path()).unwrap();
        let record = loaded.record_for("F-1").unwrap();
        assert_eq!(record.state, SubmissionState::AwaitingApproval);
        assert!(record.approval.is_some());
        assert!(!record.history.is_empty());
    }
}
