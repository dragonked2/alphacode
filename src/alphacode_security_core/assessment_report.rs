//! Structured assessment output: confirmed findings, unverified leads,
//! informational observations, ruled-out claims, inconclusive tests, and a
//! coverage matrix.
//!
//! The failure this replaces is the "everything tested" report that mixes
//! unverified observations with confirmed vulnerabilities in one list, so a
//! reader cannot tell what was actually demonstrated. [`AssessmentReport::add`]
//! routes every candidate strictly by its [`EvidenceConfidence`]:
//!
//! * only `Confirmed` (with a P1–P4 priority) enters **Confirmed Vulnerabilities**;
//! * `StrongEvidence` becomes an **Unverified Security Lead** naming the
//!   missing evidence;
//! * `Informational` becomes an **Informational Observation**;
//! * `FalsePositive` becomes a **Ruled-Out Vulnerability**;
//! * `Inconclusive` becomes an **Inconclusive Test**.
//!
//! The confirmed count is `confirmed.len()` and nothing else.

use serde::{Deserialize, Serialize};

use super::bugcrowd::BugcrowdPriority;
use super::confidence::EvidenceConfidence;

/// One coverage-matrix row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageRow {
    pub category: String,
    pub tested: bool,
    pub verified: bool,
    pub result: String,
    pub confidence: EvidenceConfidence,
}

/// A candidate result submitted to the report. The report decides which
/// section it belongs in from its confidence level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedCandidate {
    pub title: String,
    pub endpoint: String,
    pub vulnerability_type: String,
    pub confidence: EvidenceConfidence,
    /// Priority assessed for a confirmed finding. Ignored for non-confirmed
    /// candidates.
    pub priority: BugcrowdPriority,
    #[serde(default)]
    pub demonstrated_impact: String,
    #[serde(default)]
    pub missing_evidence: Vec<String>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmedFinding {
    pub title: String,
    pub endpoint: String,
    pub vulnerability_type: String,
    pub priority: BugcrowdPriority,
    pub demonstrated_impact: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnverifiedLead {
    pub title: String,
    pub endpoint: String,
    pub vulnerability_type: String,
    pub confidence: EvidenceConfidence,
    pub missing_evidence: Vec<String>,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuledOutTest {
    pub title: String,
    pub endpoint: String,
    pub vulnerability_type: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InconclusiveTest {
    pub title: String,
    pub endpoint: String,
    pub vulnerability_type: String,
    pub blocker: String,
}

/// Where [`AssessmentReport::add`] routed a candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Confirmed,
    UnverifiedLead,
    Informational,
    RuledOut,
    Inconclusive,
}

/// The consolidated assessment report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssessmentReport {
    pub target: String,
    pub scope: Vec<String>,
    pub assessment_date: String,
    pub coverage: Vec<CoverageRow>,
    pub confirmed: Vec<ConfirmedFinding>,
    pub unverified: Vec<UnverifiedLead>,
    pub informational: Vec<String>,
    pub ruled_out: Vec<RuledOutTest>,
    pub inconclusive: Vec<InconclusiveTest>,
}

impl AssessmentReport {
    pub fn new(target: impl Into<String>, assessment_date: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            scope: Vec::new(),
            assessment_date: assessment_date.into(),
            coverage: Vec::new(),
            confirmed: Vec::new(),
            unverified: Vec::new(),
            informational: Vec::new(),
            ruled_out: Vec::new(),
            inconclusive: Vec::new(),
        }
    }

    pub fn with_scope(mut self, scope: Vec<String>) -> Self {
        self.scope = scope;
        self
    }

    pub fn add_coverage(&mut self, row: CoverageRow) {
        self.coverage.push(row);
    }

    /// Route one candidate into the section its confidence justifies.
    ///
    /// A candidate whose confidence is `Confirmed` but whose priority is P5
    /// ("no demonstrated impact") is not placed in the confirmed section: the
    /// two fields contradict each other, and the report resolves the
    /// contradiction conservatively as informational.
    pub fn add(&mut self, candidate: ReportedCandidate) -> Section {
        match candidate.confidence {
            EvidenceConfidence::Confirmed if candidate.priority.is_confirmed_vulnerability() => {
                self.confirmed.push(ConfirmedFinding {
                    title: candidate.title,
                    endpoint: candidate.endpoint,
                    vulnerability_type: candidate.vulnerability_type,
                    priority: candidate.priority,
                    demonstrated_impact: candidate.demonstrated_impact,
                    notes: candidate.notes,
                });
                Section::Confirmed
            }
            EvidenceConfidence::Confirmed => {
                self.informational.push(format!(
                    "{} ({}) — confirmed evidence but no demonstrated security impact (P5); \
                     reported as informational{}",
                    candidate.title,
                    candidate.endpoint,
                    if candidate.notes.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", candidate.notes.trim())
                    }
                ));
                Section::Informational
            }
            EvidenceConfidence::StrongEvidence => {
                self.unverified.push(UnverifiedLead {
                    title: candidate.title,
                    endpoint: candidate.endpoint,
                    vulnerability_type: candidate.vulnerability_type,
                    confidence: candidate.confidence,
                    missing_evidence: candidate.missing_evidence,
                    notes: candidate.notes,
                });
                Section::UnverifiedLead
            }
            EvidenceConfidence::Informational => {
                self.informational.push(format!(
                    "{} ({}){}",
                    candidate.title,
                    candidate.endpoint,
                    if candidate.notes.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", candidate.notes.trim())
                    }
                ));
                Section::Informational
            }
            EvidenceConfidence::FalsePositive => {
                self.ruled_out.push(RuledOutTest {
                    title: candidate.title,
                    endpoint: candidate.endpoint,
                    vulnerability_type: candidate.vulnerability_type,
                    reason: if candidate.notes.trim().is_empty() {
                        candidate.missing_evidence.join("; ")
                    } else {
                        candidate.notes
                    },
                });
                Section::RuledOut
            }
            EvidenceConfidence::Inconclusive => {
                self.inconclusive.push(InconclusiveTest {
                    title: candidate.title,
                    endpoint: candidate.endpoint,
                    vulnerability_type: candidate.vulnerability_type,
                    blocker: if candidate.missing_evidence.is_empty() {
                        candidate.notes
                    } else {
                        candidate.missing_evidence.join("; ")
                    },
                });
                Section::Inconclusive
            }
        }
    }

    /// Number of confirmed vulnerabilities. Only entries that passed the
    /// confirmed-and-P1-to-P4 gate are present in `confirmed`.
    pub fn confirmed_count(&self) -> usize {
        self.confirmed.len()
    }

    /// A machine-readable, confirmed-findings-first view for downstream
    /// consumers (CLI `--json`, the submission pipeline, a browser dashboard).
    ///
    /// The confirmed array is the only thing a triage consumer should count;
    /// the other buckets are present so a reader can tell "tested and clean"
    /// (ruled_out) from "not reached" (inconclusive) from "needs work"
    /// (unverified). No candidate is promoted by render: a lead stays a lead.
    pub fn to_json(&self) -> serde_json::Value {
        let confirmed: Vec<serde_json::Value> = {
            let mut sorted: Vec<&ConfirmedFinding> = self.confirmed.iter().collect();
            sorted.sort_by(|a, b| {
                a.priority
                    .rank()
                    .cmp(&b.priority.rank())
                    .then_with(|| a.title.cmp(&b.title))
            });
            sorted
                .into_iter()
                .map(|finding| {
                    serde_json::json!({
                        "title": finding.title,
                        "endpoint": finding.endpoint,
                        "vulnerability_type": finding.vulnerability_type,
                        "priority": finding.priority.as_str(),
                        "demonstrated_impact": finding.demonstrated_impact,
                        "notes": finding.notes,
                    })
                })
                .collect()
        };
        serde_json::json!({
            "target": self.target,
            "scope": self.scope,
            "assessment_date": self.assessment_date,
            "confirmed_count": self.confirmed_count(),
            "confirmed": confirmed,
            "unverified_leads": self.unverified.iter().map(|lead| serde_json::json!({
                "title": lead.title,
                "endpoint": lead.endpoint,
                "vulnerability_type": lead.vulnerability_type,
                "confidence": lead.confidence.as_str(),
                "missing_evidence": lead.missing_evidence,
            })).collect::<Vec<_>>(),
            "informational": self.informational,
            "ruled_out": self.ruled_out.iter().map(|test| serde_json::json!({
                "title": test.title,
                "endpoint": test.endpoint,
                "vulnerability_type": test.vulnerability_type,
                "reason": test.reason,
            })).collect::<Vec<_>>(),
            "inconclusive": self.inconclusive.iter().map(|test| serde_json::json!({
                "title": test.title,
                "endpoint": test.endpoint,
                "vulnerability_type": test.vulnerability_type,
                "blocker": test.blocker,
            })).collect::<Vec<_>>(),
            "coverage": self.coverage.iter().map(|row| serde_json::json!({
                "category": row.category,
                "tested": row.tested,
                "verified": row.verified,
                "result": row.result,
                "confidence": row.confidence.as_str(),
            })).collect::<Vec<_>>(),
        })
    }

    /// The confirmed findings rendered as the submit-ready short list: a
    /// caller that only wants "what do I file" reads this and nothing else.
    pub fn confirmed_markdown(&self) -> String {
        if self.confirmed.is_empty() {
            return format!(
                "# Confirmed Findings — {}\n\n_No confirmed vulnerabilities. \
                 See the unverified/informational/ruled-out sections of the full \
                 assessment for what was tested and what remains open._\n",
                self.target
            );
        }
        let mut out = format!(
            "# Confirmed Findings — {}\n\n{} confirmed vulnerabilit{}.\n\n",
            self.target,
            self.confirmed.len(),
            if self.confirmed.len() == 1 {
                "y"
            } else {
                "ies"
            },
        );
        let mut sorted: Vec<&ConfirmedFinding> = self.confirmed.iter().collect();
        sorted.sort_by(|a, b| a.priority.rank().cmp(&b.priority.rank()));
        for (index, finding) in sorted.iter().enumerate() {
            out.push_str(&format!(
                "{}. [{}] {} — {}\n",
                index + 1,
                finding.priority.as_str(),
                finding.title,
                finding.endpoint
            ));
            out.push_str(&format!("   - Type: {}\n", finding.vulnerability_type));
            out.push_str(&format!(
                "   - Demonstrated impact: {}\n",
                if finding.demonstrated_impact.trim().is_empty() {
                    "not recorded"
                } else {
                    finding.demonstrated_impact.trim()
                }
            ));
            if !finding.notes.trim().is_empty() {
                out.push_str(&format!("   - Notes: {}\n", finding.notes.trim()));
            }
        }
        out
    }

    /// Render the assessment in the standard sectioned format.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# Security Assessment — {}\n\n", self.target));

        out.push_str("## Executive Summary\n\n");
        out.push_str(&format!("- **Target:** {}\n", self.target));
        out.push_str(&format!(
            "- **Scope:** {}\n",
            if self.scope.is_empty() {
                "not recorded".to_string()
            } else {
                self.scope.join(", ")
            }
        ));
        out.push_str(&format!(
            "- **Assessment date:** {}\n",
            self.assessment_date
        ));
        let tested = self.coverage.iter().filter(|r| r.tested).count();
        let verified_rows = self.coverage.iter().filter(|r| r.verified).count();
        out.push_str(&format!(
            "- **Testing coverage:** {} categories recorded, {} tested, {} with a verified result\n",
            self.coverage.len(),
            tested,
            verified_rows
        ));
        out.push_str(&format!(
            "- **Confirmed vulnerability count:** {}\n",
            self.confirmed_count()
        ));
        out.push_str(&format!(
            "- **Unverified leads:** {}\n",
            self.unverified.len()
        ));
        out.push_str(&format!(
            "- **Informational observations:** {}\n",
            self.informational.len()
        ));
        out.push_str(&format!(
            "- **Ruled-out tests:** {}\n",
            self.ruled_out.len()
        ));
        out.push_str(&format!(
            "- **Inconclusive tests:** {}\n\n",
            self.inconclusive.len()
        ));

        out.push_str("## Confirmed Vulnerabilities\n\n");
        if self.confirmed.is_empty() {
            out.push_str("_No confirmed vulnerabilities._\n\n");
        } else {
            let mut confirmed: Vec<&ConfirmedFinding> = self.confirmed.iter().collect();
            // P1 first; within a priority, findings with demonstrated impact
            // first; ties keep insertion order (stable sort).
            confirmed.sort_by(|a, b| {
                a.priority.rank().cmp(&b.priority.rank()).then_with(|| {
                    let a_has = !a.demonstrated_impact.trim().is_empty();
                    let b_has = !b.demonstrated_impact.trim().is_empty();
                    b_has.cmp(&a_has)
                })
            });
            for (index, finding) in confirmed.iter().enumerate() {
                out.push_str(&format!(
                    "### {}. [{}] {}\n\n",
                    index + 1,
                    finding.priority.as_str(),
                    finding.title
                ));
                out.push_str(&format!("- **Endpoint:** {}\n", finding.endpoint));
                out.push_str(&format!(
                    "- **Vulnerability type:** {}\n",
                    finding.vulnerability_type
                ));
                out.push_str(&format!("- **Priority:** {}\n", finding.priority.as_str()));
                out.push_str(&format!(
                    "- **Demonstrated impact:** {}\n",
                    if finding.demonstrated_impact.trim().is_empty() {
                        "not recorded"
                    } else {
                        finding.demonstrated_impact.trim()
                    }
                ));
                if !finding.notes.trim().is_empty() {
                    out.push_str(&format!("- **Notes:** {}\n", finding.notes.trim()));
                }
                out.push('\n');
            }
        }

        out.push_str("## Unverified Security Leads\n\n");
        if self.unverified.is_empty() {
            out.push_str("_No unverified leads._\n\n");
        } else {
            for lead in &self.unverified {
                out.push_str(&format!(
                    "- **{}** ({}, {}) — confidence: {}. Missing evidence: {}\n",
                    lead.title,
                    lead.endpoint,
                    lead.vulnerability_type,
                    lead.confidence.as_str(),
                    if lead.missing_evidence.is_empty() {
                        "not specified".to_string()
                    } else {
                        lead.missing_evidence.join("; ")
                    }
                ));
            }
            out.push('\n');
        }

        out.push_str("## Informational Observations\n\n");
        if self.informational.is_empty() {
            out.push_str("_No informational observations._\n\n");
        } else {
            for observation in &self.informational {
                out.push_str(&format!("- {observation}\n"));
            }
            out.push('\n');
        }

        out.push_str("## Ruled-Out Vulnerabilities\n\n");
        if self.ruled_out.is_empty() {
            out.push_str("_No ruled-out tests._\n\n");
        } else {
            for test in &self.ruled_out {
                out.push_str(&format!(
                    "- **{}** ({}, {}) — {}\n",
                    test.title, test.endpoint, test.vulnerability_type, test.reason
                ));
            }
            out.push('\n');
        }

        out.push_str("## Inconclusive Tests\n\n");
        if self.inconclusive.is_empty() {
            out.push_str("_No inconclusive tests._\n\n");
        } else {
            for test in &self.inconclusive {
                out.push_str(&format!(
                    "- **{}** ({}, {}) — blocker: {}\n",
                    test.title, test.endpoint, test.vulnerability_type, test.blocker
                ));
            }
            out.push('\n');
        }

        out.push_str("## Coverage Matrix\n\n");
        out.push_str("| Vulnerability Category | Tested | Verified | Result | Confidence |\n");
        out.push_str("|---|---|---|---|---|\n");
        for row in &self.coverage {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                row.category,
                if row.tested { "Yes" } else { "No" },
                if row.verified { "Yes" } else { "No" },
                row.result,
                row.confidence.as_str()
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        title: &str,
        confidence: EvidenceConfidence,
        priority: BugcrowdPriority,
    ) -> ReportedCandidate {
        ReportedCandidate {
            title: title.to_string(),
            endpoint: "/graphql".to_string(),
            vulnerability_type: "graphql".to_string(),
            confidence,
            priority,
            demonstrated_impact: String::new(),
            missing_evidence: vec!["owner marker not observed".to_string()],
            notes: String::new(),
        }
    }

    #[test]
    fn strong_evidence_is_never_counted_or_sectioned_as_confirmed() {
        let mut report = AssessmentReport::new("api.example.test", "2026-12-16");
        let section = report.add(candidate(
            "Introspection schema exposure",
            EvidenceConfidence::StrongEvidence,
            BugcrowdPriority::P5,
        ));
        assert_eq!(section, Section::UnverifiedLead);
        assert_eq!(report.confirmed_count(), 0);
        let markdown = report.render_markdown();
        let confirmed_section = markdown
            .split("## Confirmed Vulnerabilities")
            .nth(1)
            .unwrap()
            .split("## Unverified Security Leads")
            .next()
            .unwrap();
        assert!(confirmed_section.contains("_No confirmed vulnerabilities._"));
        assert!(!confirmed_section.contains("Introspection schema exposure"));
        assert!(markdown.contains("## Unverified Security Leads"));
        assert!(markdown.contains("owner marker not observed"));
    }

    #[test]
    fn every_confidence_routes_to_the_right_section() {
        let mut report = AssessmentReport::new("target", "2026-12-16");
        assert_eq!(
            report.add(candidate(
                "c1",
                EvidenceConfidence::Confirmed,
                BugcrowdPriority::P2
            )),
            Section::Confirmed
        );
        assert_eq!(
            report.add(candidate(
                "c2",
                EvidenceConfidence::StrongEvidence,
                BugcrowdPriority::P5
            )),
            Section::UnverifiedLead
        );
        assert_eq!(
            report.add(candidate(
                "c3",
                EvidenceConfidence::Informational,
                BugcrowdPriority::P5
            )),
            Section::Informational
        );
        assert_eq!(
            report.add(candidate(
                "c4",
                EvidenceConfidence::FalsePositive,
                BugcrowdPriority::P5
            )),
            Section::RuledOut
        );
        assert_eq!(
            report.add(candidate(
                "c5",
                EvidenceConfidence::Inconclusive,
                BugcrowdPriority::P5
            )),
            Section::Inconclusive
        );
        assert_eq!(report.confirmed_count(), 1);
        assert_eq!(report.unverified.len(), 1);
        assert_eq!(report.informational.len(), 1);
        assert_eq!(report.ruled_out.len(), 1);
        assert_eq!(report.inconclusive.len(), 1);
    }

    #[test]
    fn confirmed_but_p5_is_downgraded_to_informational() {
        let mut report = AssessmentReport::new("target", "2026-12-16");
        let section = report.add(candidate(
            "No-impact observation",
            EvidenceConfidence::Confirmed,
            BugcrowdPriority::P5,
        ));
        assert_eq!(section, Section::Informational);
        assert_eq!(report.confirmed_count(), 0);
    }

    #[test]
    fn confirmed_findings_sort_by_priority_then_impact_presence() {
        let mut report = AssessmentReport::new("target", "2026-12-16");
        let mut low = candidate("low", EvidenceConfidence::Confirmed, BugcrowdPriority::P4);
        low.demonstrated_impact = "minor info".into();
        let mut medium = candidate(
            "medium",
            EvidenceConfidence::Confirmed,
            BugcrowdPriority::P3,
        );
        medium.demonstrated_impact = "cross-account read".into();
        let mut critical = candidate(
            "critical",
            EvidenceConfidence::Confirmed,
            BugcrowdPriority::P1,
        );
        critical.demonstrated_impact = "mass account takeover".into();
        report.add(low);
        report.add(medium);
        report.add(critical);
        let markdown = report.render_markdown();
        let p1 = markdown.find("[P1] critical").unwrap();
        let p3 = markdown.find("[P3] medium").unwrap();
        let p4 = markdown.find("[P4] low").unwrap();
        assert!(p1 < p3 && p3 < p4, "{markdown}");
        assert_eq!(report.confirmed_count(), 3);
        // Confirmed section appears before unverified leads.
        assert!(
            markdown.find("## Confirmed Vulnerabilities").unwrap()
                < markdown.find("## Unverified Security Leads").unwrap()
        );
    }

    #[test]
    fn coverage_matrix_renders_every_row() {
        let mut report = AssessmentReport::new("target", "2026-12-16");
        report.add_coverage(CoverageRow {
            category: "IDOR/BOLA".into(),
            tested: true,
            verified: false,
            result: "authorization enforced".into(),
            confidence: EvidenceConfidence::FalsePositive,
        });
        report.add_coverage(CoverageRow {
            category: "SSRF".into(),
            tested: true,
            verified: true,
            result: "server callback observed".into(),
            confidence: EvidenceConfidence::Confirmed,
        });
        let markdown = report.render_markdown();
        assert!(
            markdown.contains("| IDOR/BOLA | Yes | No | authorization enforced | false_positive |")
        );
        assert!(markdown.contains("| SSRF | Yes | Yes | server callback observed | confirmed |"));
    }

    #[test]
    fn json_export_keeps_leads_out_of_the_confirmed_count() {
        let mut report = AssessmentReport::new("api.example.test", "2026-12-16");
        report.add(candidate(
            "Confirmed price tampering",
            EvidenceConfidence::Confirmed,
            BugcrowdPriority::P2,
        ));
        report.add(candidate(
            "Unverified IDOR hint",
            EvidenceConfidence::StrongEvidence,
            BugcrowdPriority::P5,
        ));
        let json = report.to_json();
        assert_eq!(json["confirmed_count"], 1);
        assert_eq!(json["confirmed"].as_array().unwrap().len(), 1);
        assert_eq!(json["confirmed"][0]["title"], "Confirmed price tampering");
        // The lead appears only in its own bucket.
        assert_eq!(json["unverified_leads"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn confirmed_markdown_is_empty_when_nothing_is_confirmed() {
        let mut report = AssessmentReport::new("target", "2026-12-16");
        report.add(candidate(
            "Lead only",
            EvidenceConfidence::StrongEvidence,
            BugcrowdPriority::P5,
        ));
        let md = report.confirmed_markdown();
        assert!(md.contains("No confirmed vulnerabilities"));
        assert!(!md.contains("Lead only"));
    }

    #[test]
    fn confirmed_markdown_orders_by_priority() {
        let mut report = AssessmentReport::new("target", "2026-12-16");
        report.add(candidate(
            "Low one",
            EvidenceConfidence::Confirmed,
            BugcrowdPriority::P4,
        ));
        report.add(candidate(
            "High one",
            EvidenceConfidence::Confirmed,
            BugcrowdPriority::P1,
        ));
        let md = report.confirmed_markdown();
        assert!(md.find("High one").unwrap() < md.find("Low one").unwrap());
        assert!(md.contains("2 confirmed vulnerabilities"));
    }
}
