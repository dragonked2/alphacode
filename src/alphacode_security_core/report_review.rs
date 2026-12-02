//! Structured finding analysis and deterministic report review.
//!
//! The severity engine scores a finding; this module is what makes a
//! *report* trustworthy. It has two halves:
//!
//! * [`FindingAnalysis`] — the structured understanding of a finding,
//!   built from the finding's own record (proof, reproduction, impact,
//!   assessment) before any prose is written. Every field is derived
//!   from recorded evidence; anything the record does not establish is
//!   carried as an explicit gap, never filled in from the vulnerability
//!   category's usual story.
//!
//! * [`ReportReview`] — a deterministic quality review over a rendered
//!   or drafted report. It checks the things a triager checks: claims
//!   linked to evidence, reproduction a stranger can follow, severity
//!   that matches the assessment, demonstrated impact free of speculative
//!   language, remediation that addresses the demonstrated weakness, and
//!   internal consistency. Its readiness verdict measures exactly those
//!   checks — completeness and consistency over the report's own
//!   evidence — and nothing else. It is not a prediction of program
//!   acceptance and it never invents content to make a report pass.

use serde::{Deserialize, Serialize};

use super::finding::{Finding, Severity};
use super::severity::{FindingReport, SeverityAssessment};

/// How a claimed consequence stands against the recorded evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactStanding {
    /// Observed end to end in the recorded evidence.
    Demonstrated,
    /// Follows from demonstrated behavior without new assumptions, but
    /// was not itself observed.
    ReasonablePotential,
    /// Requires an additional unproven step.
    Speculative,
    /// No consequence has been established.
    NotEstablished,
}

/// What the recorded evidence does and does not establish about the
/// proof attached to a finding.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EvidenceSummary {
    /// A structured proof object is attached to the finding.
    pub has_proof: bool,
    /// The proof carries a captured test exchange.
    pub has_test_exchange: bool,
    /// A baseline/control comparison was captured.
    pub has_baseline: bool,
    /// The proof names the exact observable that constitutes the effect.
    pub has_effect: bool,
    /// Defects the proof's own self-check reports (missing exchange,
    /// undistinguished effect, ...). Empty means the proof is
    /// self-consistent; session cross-checking remains the gate's job.
    pub proof_defects: Vec<String>,
}

/// Whether the finding can be reproduced from its own record.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reproducibility {
    pub steps_recorded: usize,
    pub preconditions_recorded: usize,
    pub expected_recorded: bool,
    pub actual_recorded: bool,
}

impl Reproducibility {
    /// Steps, preconditions and an expected/actual pair: the minimum a
    /// stranger needs to re-run the finding.
    pub fn is_complete(&self) -> bool {
        self.steps_recorded > 0 && self.expected_recorded && self.actual_recorded
    }
}

/// The structured understanding of one finding, derived entirely from
/// its record. This is the object report prose is written from and the
/// object the review checks prose against.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FindingAnalysis {
    pub finding_id: String,
    /// The behavior that was discovered, as an observation.
    pub discovered_behavior: String,
    /// Component / endpoint the behavior was observed on.
    pub affected_component: String,
    /// The underlying weakness, in the record's own terms (the class is
    /// a routing label; the defect text is the substance).
    pub underlying_weakness: String,
    /// Standard classification label, for routing only.
    pub classification: String,
    /// Conditions the evidence shows are required (auth context,
    /// recorded preconditions).
    pub conditions: Vec<String>,
    /// What the tester actually demonstrated, end to end.
    pub demonstrated_capability: String,
    /// The demonstrated impact text, when impact was established.
    pub demonstrated_impact: Option<String>,
    /// Standing of the impact claim overall.
    pub impact_standing: ImpactStanding,
    /// Consequences recorded as plausible but unverified.
    pub unverified_consequences: Vec<String>,
    /// Material limitations: untested scope, open benign explanations,
    /// anything the record flags as not established.
    pub limitations: Vec<String>,
    pub evidence: EvidenceSummary,
    pub reproducibility: Reproducibility,
    /// Concrete evidence that would raise confidence / severity.
    pub missing_evidence: Vec<String>,
    /// Assessed severity and the confidence recorded on the finding —
    /// two separate axes, carried separately on purpose.
    pub assessed_severity: Severity,
    pub recorded_confidence: String,
}

impl FindingAnalysis {
    /// Build the analysis from a finding and its severity assessment.
    /// Nothing is inferred from the vulnerability class beyond its
    /// routing label: a field the record leaves empty stays empty here
    /// and shows up in `missing_evidence` or `limitations` instead.
    pub fn build(finding: &Finding, assessment: &SeverityAssessment) -> Self {
        let mut conditions = Vec::new();
        if !finding.auth_context.is_empty() && finding.auth_context != "unknown" {
            conditions.push(format!("auth context: {}", finding.auth_context));
        }
        if let Some(repro) = &finding.reproduction {
            conditions.extend(repro.preconditions.iter().cloned());
        }

        let (evidence, proof_observed) = match &finding.proof {
            Some(proof) => {
                let verdict = proof.verify();
                (
                    EvidenceSummary {
                        has_proof: true,
                        has_test_exchange: proof.test_exchange.is_some(),
                        has_baseline: proof.baseline.is_some(),
                        has_effect: proof.effect.is_some(),
                        proof_defects: verdict.defects.iter().map(|d| format!("{d:?}")).collect(),
                    },
                    Some(proof.observed_behavior.clone()),
                )
            }
            None => (EvidenceSummary::default(), None),
        };

        let reproducibility = match &finding.reproduction {
            Some(repro) => Reproducibility {
                steps_recorded: repro.steps.len(),
                preconditions_recorded: repro.preconditions.len(),
                expected_recorded: !repro.expected_behavior.trim().is_empty(),
                actual_recorded: !repro.actual_behavior.trim().is_empty(),
            },
            None => Reproducibility::default(),
        };

        let demonstrated_impact = {
            let text = assessment.demonstrated_impact.trim();
            if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            }
        };
        let impact_standing = if demonstrated_impact.is_some() {
            ImpactStanding::Demonstrated
        } else if !assessment.hypothetical_impacts.is_empty() {
            ImpactStanding::Speculative
        } else {
            ImpactStanding::NotEstablished
        };

        let mut limitations = Vec::new();
        if !evidence.has_proof {
            limitations.push(
                "no structured proof is attached; the finding rests on its notes alone".to_string(),
            );
        }
        if !reproducibility.is_complete() {
            limitations.push(
                "reproduction is incomplete in the record (steps, expected or actual result \
                 missing), so independent reproduction is not yet possible"
                    .to_string(),
            );
        }
        limitations.extend(
            assessment
                .hypothetical_impacts
                .iter()
                .map(|h| format!("unverified: {h}")),
        );

        Self {
            finding_id: finding.id.clone(),
            discovered_behavior: proof_observed
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| assessment.demonstrated_behavior.clone()),
            affected_component: finding
                .endpoint
                .clone()
                .unwrap_or_else(|| finding.target.clone()),
            underlying_weakness: assessment.underlying_defect.clone(),
            classification: finding.vuln_class.as_str().into_owned(),
            conditions,
            demonstrated_capability: assessment.demonstrated_behavior.clone(),
            demonstrated_impact,
            impact_standing,
            unverified_consequences: assessment.hypothetical_impacts.clone(),
            limitations,
            evidence,
            reproducibility,
            missing_evidence: assessment.evidence_needed_for_higher.clone(),
            assessed_severity: assessment.proposed.clone(),
            recorded_confidence: finding.confidence.as_str().to_string(),
        }
    }

    /// One-paragraph summary of the analysis, for list views and report
    /// headers. States only what the analysis established.
    pub fn headline(&self) -> String {
        let impact = match &self.demonstrated_impact {
            Some(text) => format!(" Demonstrated impact: {text}"),
            None => " No impact has been demonstrated yet.".to_string(),
        };
        format!(
            "{} on {} — assessed {} (confidence {}).{}",
            self.classification,
            self.affected_component,
            self.assessed_severity.as_str(),
            self.recorded_confidence,
            impact
        )
    }
}

/// How much a review issue matters for readiness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSeverity {
    /// Worth fixing; does not block readiness.
    Minor,
    /// Must be resolved or explicitly accepted by the user.
    Major,
    /// The report must not be submitted with this unresolved.
    Blocker,
}

/// One specific, actionable review finding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewIssue {
    /// Stable check identifier (e.g. `reproduction_complete`).
    pub check: &'static str,
    pub severity: IssueSeverity,
    /// What is wrong, in terms of this report's own content.
    pub message: String,
    /// The concrete correction.
    pub suggested_fix: String,
}

/// Whether a report is ready to submit, as measured by the review's
/// checks — completeness and consistency over the report's own
/// evidence. It is not a prediction of program acceptance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    Ready,
    ReadyWithNotes,
    NotReady,
}

/// The outcome of reviewing one report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportReview {
    pub readiness: Readiness,
    pub issues: Vec<ReviewIssue>,
    /// What the verdict measures, stated so the number-free verdict is
    /// never mistaken for a quality score or an acceptance prediction.
    pub explanation: String,
}

const READINESS_EXPLANATION: &str = "Readiness measures only the review's checks: every load-bearing \
claim linked to evidence, reproduction a stranger can follow, severity equal to the assessed \
severity, demonstrated impact stated without speculative language, remediation addressing the \
demonstrated weakness, and no internal contradictions. It says nothing about whether a program \
will accept the report.";

/// Hedging markers that turn a statement into a hypothesis. Finding one
/// inside *demonstrated*-impact text means the report is presenting an
/// unverified consequence as established. These are generic English
/// constructions, not vulnerability-specific content.
const SPECULATIVE_MARKERS: &[&str] = &[
    "could potentially",
    "potentially allow",
    "potentially lead",
    "may allow",
    "may lead to",
    "might allow",
    "might lead to",
    "could allow",
    "could lead to",
    "would allow an attacker",
    "in theory",
    "theoretically",
];

impl ReportReview {
    /// Review a structured report (the form the engine renders).
    pub fn review_report(report: &FindingReport, analysis: &FindingAnalysis) -> Self {
        let mut issues = Vec::new();
        let sev = &report.severity_assessment;

        // Evidence linkage: a report without its evidence is a claim.
        if report.evidence_and_logs.trim().is_empty() {
            issues.push(ReviewIssue {
                check: "evidence_linked",
                severity: IssueSeverity::Blocker,
                message: "the report carries no evidence or logs; its claims cannot be checked"
                    .to_string(),
                suggested_fix: "attach the captured exchanges / tool output by evidence ID"
                    .to_string(),
            });
        }
        for defect in &analysis.evidence.proof_defects {
            issues.push(ReviewIssue {
                check: "proof_self_consistent",
                severity: IssueSeverity::Major,
                message: format!("the attached proof fails its own consistency check: {defect}"),
                suggested_fix: "repair the proof object so the named observable is present and \
                                distinguished from the control"
                    .to_string(),
            });
        }

        // Reproducibility.
        if report.reproduction_steps.is_empty() {
            issues.push(ReviewIssue {
                check: "reproduction_complete",
                severity: IssueSeverity::Blocker,
                message: "the report has no reproduction steps".to_string(),
                suggested_fix: "record the ordered steps from the actual test, with the \
                                prerequisites a stranger needs"
                    .to_string(),
            });
        }
        if report.actual_result.trim().is_empty() || report.expected_result.trim().is_empty() {
            issues.push(ReviewIssue {
                check: "expected_vs_actual",
                severity: IssueSeverity::Major,
                message: "expected and actual results are not both recorded, so the reader \
                          cannot tell what the correct behavior would have been"
                    .to_string(),
                suggested_fix: "state the expected (correct) behavior and the observed \
                                behavior side by side"
                    .to_string(),
            });
        }

        // Impact accuracy.
        if let Some(marker) = speculative_marker_in(&report.demonstrated_impact) {
            issues.push(ReviewIssue {
                check: "impact_not_speculative",
                severity: IssueSeverity::Major,
                message: format!(
                    "the demonstrated-impact text uses speculative language (\"{marker}\"); \
                     unverified consequences must not be stated as demonstrated impact"
                ),
                suggested_fix: "move the unverified consequence to the limitations / \
                                unverified-consequences list, or demonstrate it and record \
                                the evidence"
                    .to_string(),
            });
        }
        if report.demonstrated_impact.trim().is_empty() && sev.proposed > Severity::Medium {
            issues.push(ReviewIssue {
                check: "severity_supported",
                severity: IssueSeverity::Blocker,
                message: format!(
                    "the report proposes {} but records no demonstrated impact; severity \
                     measures demonstrated impact",
                    sev.proposed.as_str()
                ),
                suggested_fix: "demonstrate the impact and record it, or lower the proposed \
                                severity to what the evidence supports"
                    .to_string(),
            });
        }

        // Limitations disclosure.
        if !sev.hypothetical_impacts.is_empty() && report.limitations.is_empty() {
            issues.push(ReviewIssue {
                check: "limitations_disclosed",
                severity: IssueSeverity::Major,
                message: "the assessment records unverified consequences but the report \
                          discloses no limitations"
                    .to_string(),
                suggested_fix: "carry the unverified consequences into the report's \
                                limitations so the reader can weigh them"
                    .to_string(),
            });
        }

        // Remediation quality: present, and not a restatement of the defect.
        if report.remediation.trim().is_empty() {
            issues.push(ReviewIssue {
                check: "remediation_present",
                severity: IssueSeverity::Major,
                message: "the report gives no remediation".to_string(),
                suggested_fix: "recommend the correction that addresses the demonstrated \
                                weakness in the affected component"
                    .to_string(),
            });
        } else if report.remediation.trim() == sev.underlying_defect.trim()
            || report.remediation.trim() == report.title.trim()
        {
            issues.push(ReviewIssue {
                check: "remediation_specific",
                severity: IssueSeverity::Major,
                message: "the remediation restates the problem instead of recommending a \
                          correction"
                    .to_string(),
                suggested_fix: "state the concrete change that removes the demonstrated \
                                weakness, and why it works"
                    .to_string(),
            });
        }

        // Summary discipline.
        if report.summary.trim().is_empty() {
            issues.push(ReviewIssue {
                check: "summary_present",
                severity: IssueSeverity::Minor,
                message: "the report has no summary".to_string(),
                suggested_fix: "add one short paragraph: what, where, demonstrated effect"
                    .to_string(),
            });
        } else if report.summary.trim() == report.title.trim() {
            issues.push(ReviewIssue {
                check: "summary_not_title",
                severity: IssueSeverity::Minor,
                message: "the summary repeats the title verbatim and adds no information"
                    .to_string(),
                suggested_fix: "summarize the demonstrated behavior and effect in prose"
                    .to_string(),
            });
        }

        Self::from_issues(issues)
    }

    /// Review a free-text draft (the form a model-written report takes)
    /// against the structured analysis and assessment. Checks the draft's
    /// severity claims against the assessed severity and scans its
    /// impact language; structural checks belong to `review_report`.
    pub fn review_draft(
        draft: &str,
        analysis: &FindingAnalysis,
        assessment: &SeverityAssessment,
    ) -> Self {
        let mut issues = Vec::new();

        // Explicit severity claims (a labelled severity field, or a
        // heading leading with the band) must equal the assessed
        // severity. Prose that merely mentions severity or a band — a
        // rationale quoting the category anchor, say — is not a claim
        // and is not flagged.
        for line in draft.lines().take(40) {
            let Some(claimed) = claimed_severity(line) else {
                continue;
            };
            if claimed != assessment.proposed {
                issues.push(ReviewIssue {
                    check: "severity_matches_assessment",
                    severity: IssueSeverity::Blocker,
                    message: format!(
                        "the draft claims {} severity but the assessment supports {}; \
                         severity comes from the evidence, not from preference",
                        claimed.as_str(),
                        assessment.proposed.as_str()
                    ),
                    suggested_fix: "state the assessed severity and show the assessment's \
                                    reasoning; if the evidence supports more, record that \
                                    evidence and re-assess"
                        .to_string(),
                });
            }
        }

        // Speculative language anywhere in the draft is a note to verify
        // labelling — the same language inside a demonstrated-impact
        // claim is the structured check's job.
        if let Some(marker) = speculative_marker_in(draft) {
            issues.push(ReviewIssue {
                check: "speculative_language_labelled",
                severity: IssueSeverity::Minor,
                message: format!(
                    "the draft uses speculative language (\"{marker}\"); every consequence \
                     stated with it must be labelled as potential or unverified, never as \
                     demonstrated impact (analysis impact standing: {:?})",
                    analysis.impact_standing
                ),
                suggested_fix: "label the consequence as potential/unverified, or demonstrate \
                                it and record the evidence"
                    .to_string(),
            });
        }

        // The draft must not claim evidence the analysis does not have.
        if !analysis.evidence.has_proof && draft.to_lowercase().contains("proof") {
            issues.push(ReviewIssue {
                check: "evidence_claim_backed",
                severity: IssueSeverity::Major,
                message: "the draft refers to proof but no structured proof is attached to \
                          the finding"
                    .to_string(),
                suggested_fix: "attach the proof object, or remove the reference and record \
                                the gap in limitations"
                    .to_string(),
            });
        }

        Self::from_issues(issues)
    }

    fn from_issues(issues: Vec<ReviewIssue>) -> Self {
        let readiness = if issues.iter().any(|i| i.severity == IssueSeverity::Blocker) {
            Readiness::NotReady
        } else if issues.iter().any(|i| i.severity == IssueSeverity::Major) {
            Readiness::ReadyWithNotes
        } else {
            Readiness::Ready
        };
        Self {
            readiness,
            issues,
            explanation: READINESS_EXPLANATION.to_string(),
        }
    }

    /// Render the review as a markdown section for a report or session.
    pub fn render_markdown(&self) -> String {
        let mut out = String::from("## Report quality review\n\n");
        out.push_str(&format!("**Readiness: {:?}**\n\n", self.readiness));
        out.push_str(&format!("{}\n\n", self.explanation));
        if self.issues.is_empty() {
            out.push_str("No issues raised by the review checks.\n");
        }
        for issue in &self.issues {
            out.push_str(&format!(
                "- **{:?} — {}**: {} Fix: {}\n",
                issue.severity, issue.check, issue.message, issue.suggested_fix
            ));
        }
        out
    }
}

fn band_of(token: &str) -> Option<Severity> {
    match token {
        "critical" => Some(Severity::Critical),
        "high" => Some(Severity::High),
        "medium" => Some(Severity::Medium),
        "low" => Some(Severity::Low),
        _ => None,
    }
}

/// The severity a single line explicitly claims, if it claims one:
/// a heading leading with the band ("# Critical: ..."), or a labelled
/// field ("Severity: High", "Proposed severity — high").
fn claimed_severity(line: &str) -> Option<Severity> {
    let lower = line.to_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if line.trim_start().starts_with('#')
        && let Some(band) = tokens.first().and_then(|t| band_of(t))
    {
        return Some(band);
    }
    let pos = tokens.iter().position(|t| *t == "severity")?;
    tokens[pos + 1..].iter().find_map(|t| band_of(t))
}

/// The first speculative marker found in `text`, if any.
fn speculative_marker_in(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    SPECULATIVE_MARKERS
        .iter()
        .find(|marker| lower.contains(**marker))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_security_core::finding::VulnerabilityClass;
    use crate::alphacode_security_core::severity::{EvidenceTier, SeverityAssessmentInput};

    fn assessment(impact: &str) -> SeverityAssessment {
        SeverityAssessment::assess(&SeverityAssessmentInput {
            evidence_tier: EvidenceTier::Reproduced,
            category_suggested_severity: None,
            underlying_defect: "missing ownership check".into(),
            preconditions: Vec::new(),
            demonstrated_behavior: "second account read the record".into(),
            demonstrated_impact: impact.into(),
            hypothetical_impacts: Vec::new(),
            mitigations: Vec::new(),
            rationale_basis: "fixture".into(),
            cvss: None,
            program_policy_context: None,
            candidate_title: None,
            candidate_endpoint: None,
            candidate_class: None,
            known_reports: Vec::new(),
            program_policy: None,
        })
    }

    fn bare_report(assessment: SeverityAssessment) -> FindingReport {
        FindingReport {
            title: "t".into(),
            summary: String::new(),
            affected_component: "c".into(),
            revision: "r".into(),
            technical_details: String::new(),
            vulnerable_code_path: String::new(),
            preconditions: vec![],
            reproduction_steps: vec![],
            actual_result: String::new(),
            expected_result: String::new(),
            evidence_and_logs: String::new(),
            demonstrated_impact: String::new(),
            limitations: vec![],
            remediation: String::new(),
            regression_test_result: String::new(),
            severity_assessment: assessment,
            scope_considerations: String::new(),
        }
    }

    #[test]
    fn an_empty_report_is_not_ready_and_says_why() {
        let assessment = assessment("");
        let finding = Finding::new(
            "f".into(),
            "t".into(),
            VulnerabilityClass::IdorBola,
            "target".into(),
        );
        let analysis = FindingAnalysis::build(&finding, &assessment);
        let review = ReportReview::review_report(&bare_report(assessment), &analysis);
        assert_eq!(review.readiness, Readiness::NotReady);
        assert!(
            review.issues.iter().any(|i| i.check == "evidence_linked"),
            "{:?}",
            review.issues
        );
        assert!(
            review
                .issues
                .iter()
                .any(|i| i.check == "reproduction_complete")
        );
    }

    #[test]
    fn speculative_language_in_demonstrated_impact_is_flagged() {
        let assessment = assessment("this could potentially allow reading every record");
        let finding = Finding::new(
            "f".into(),
            "t".into(),
            VulnerabilityClass::IdorBola,
            "target".into(),
        );
        let analysis = FindingAnalysis::build(&finding, &assessment);
        let mut report = bare_report(assessment);
        report.demonstrated_impact = "this could potentially allow reading every record".into();
        report.evidence_and_logs = "EVD-1".into();
        report.reproduction_steps = vec!["step".into()];
        report.actual_result = "a".into();
        report.expected_result = "e".into();
        report.remediation = "enforce ownership on read".into();
        report.summary = "summary".into();
        let review = ReportReview::review_report(&report, &analysis);
        assert!(
            review
                .issues
                .iter()
                .any(|i| i.check == "impact_not_speculative"),
            "{:?}",
            review.issues
        );
    }

    #[test]
    fn a_draft_claiming_more_than_the_assessment_is_blocked() {
        let assessment = assessment("one record read");
        let finding = Finding::new(
            "f".into(),
            "t".into(),
            VulnerabilityClass::IdorBola,
            "target".into(),
        );
        let analysis = FindingAnalysis::build(&finding, &assessment);
        let review =
            ReportReview::review_draft("# Finding\n\nSeverity: Critical\n", &analysis, &assessment);
        assert_eq!(review.readiness, Readiness::NotReady);
        assert!(
            review
                .issues
                .iter()
                .any(|i| i.check == "severity_matches_assessment")
        );
    }
}
