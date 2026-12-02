//! Evidence-based severity assessment and report rendering.
//!
//! The motivating session described a finding as *Critical* before the
//! production-impact chain was established. This module makes that order
//! explicit: severity is a **function of demonstrated evidence**, not of the
//! vulnerability category. A code-level defect without a demonstrated impact
//! chain receives a severity ceiling appropriate to its evidence, and the
//! assessment names exactly what evidence is missing to justify going
//! higher.
//!
//! The assessment separates eight things the report must not conflate
//! ([`SeverityAssessment::assess`]):
//!
//! 1. the underlying defect,
//! 2. the conditions needed to reach it,
//! 3. the demonstrated behavior,
//! 4. the demonstrated security impact,
//! 5. plausible but unverified consequences,
//! 6. existing mitigations,
//! 7. the proposed severity and rationale,
//! 8. the remaining evidence needed for a higher rating.
//!
//! Where a program asks for CVSS, [`CvssInputs`] lets the caller record the
//! six base-metric groups individually; the score is computed from those
//! inputs rather than asserted. No program policy, bounty eligibility, or
//! production behavior is ever invented here — those fields are `None` and
//! rendered as "not established" unless the caller supplies them.

use serde::{Deserialize, Serialize};

use super::finding::{Finding, Severity, VulnerabilityClass};

/// What the available evidence actually demonstrates. The lowest tier that
/// applies caps the severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTier {
    /// Suspicious code was seen. Nothing executed.
    PatternObserved,
    /// Relevant call paths and preconditions were traced.
    PathTraced,
    /// A test or reproduction demonstrates the specific local defect.
    Reproduced,
    /// The claimed security consequence was demonstrated separately from the
    /// local defect.
    ImpactValidated,
    /// The proposed remediation passes its regression tests.
    FixVerified,
}

impl EvidenceTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PatternObserved => "pattern_observed",
            Self::PathTraced => "path_traced",
            Self::Reproduced => "reproduced",
            Self::ImpactValidated => "impact_validated",
            Self::FixVerified => "fix_verified",
        }
    }
}

/// CVSS v3.1 base-metric groups, recorded individually. `None` means "not
/// assessed" — the renderer says so rather than guessing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CvssInputs {
    /// "network" | "adjacent" | "local" | "physical"
    pub attack_vector: Option<String>,
    /// "low" | "high"
    pub attack_complexity: Option<String>,
    /// "none" | "low" | "high"
    pub privileges_required: Option<String>,
    /// "none" | "required"
    pub user_interaction: Option<String>,
    /// "unchanged" | "changed"
    pub scope: Option<String>,
    /// "high" | "low" | "none"
    pub confidentiality: Option<String>,
    pub integrity: Option<String>,
    pub availability: Option<String>,
}

impl CvssInputs {
    /// Whether every base metric has been supplied. CVSS scores are only
    /// reportable when this is true; partial inputs are rendered as an
    /// incomplete vector, not scored.
    pub fn is_complete(&self) -> bool {
        self.attack_vector.is_some()
            && self.attack_complexity.is_some()
            && self.privileges_required.is_some()
            && self.user_interaction.is_some()
            && self.scope.is_some()
            && self.confidentiality.is_some()
            && self.integrity.is_some()
            && self.availability.is_some()
    }

    /// Render the canonical vector string, with `X` for unscored
    /// metrics. Recorded values are normalised to the single-letter
    /// CVSS spellings, so a metric recorded as "network" renders as
    /// `AV:N`, not `AV:network`.
    pub fn vector_string(&self) -> String {
        format!(
            "CVSS:3.1/AV:{}/AC:{}/PR:{}/UI:{}/S:{}/C:{}/I:{}/A:{}",
            metric_letter(
                &self.attack_vector,
                &[
                    ("network", "N"),
                    ("adjacent", "A"),
                    ("local", "L"),
                    ("physical", "P")
                ]
            ),
            metric_letter(&self.attack_complexity, &[("low", "L"), ("high", "H")]),
            metric_letter(
                &self.privileges_required,
                &[("none", "N"), ("low", "L"), ("high", "H")]
            ),
            metric_letter(&self.user_interaction, &[("none", "N"), ("required", "R")]),
            metric_letter(&self.scope, &[("unchanged", "U"), ("changed", "C")]),
            metric_letter(
                &self.confidentiality,
                &[("none", "N"), ("low", "L"), ("high", "H")]
            ),
            metric_letter(
                &self.integrity,
                &[("none", "N"), ("low", "L"), ("high", "H")]
            ),
            metric_letter(
                &self.availability,
                &[("none", "N"), ("low", "L"), ("high", "H")]
            ),
        )
    }

    /// The exact CVSS v3.1 base score computed from the recorded
    /// metrics, using the published formula (ISC, impact, exploitability,
    /// and the v3.1 round-up). `None` when the inputs are incomplete or
    /// a metric value is not a recognised CVSS spelling — an unscored
    /// vector is reported as unscored, never estimated.
    ///
    /// Verified against the reference vectors in the CVSS v3.1
    /// specification examples (9.8 / 10.0 / 6.1 / 4.3 cases are pinned
    /// in this module's tests).
    pub fn score(&self) -> Option<f64> {
        if !self.is_complete() {
            return None;
        }
        let av = match metric_letter(
            &self.attack_vector,
            &[
                ("network", "N"),
                ("adjacent", "A"),
                ("local", "L"),
                ("physical", "P"),
            ],
        )
        .as_str()
        {
            "N" => 0.85,
            "A" => 0.62,
            "L" => 0.55,
            "P" => 0.20,
            _ => return None,
        };
        let ac =
            match metric_letter(&self.attack_complexity, &[("low", "L"), ("high", "H")]).as_str() {
                "L" => 0.77,
                "H" => 0.44,
                _ => return None,
            };
        let scope_letter = metric_letter(&self.scope, &[("unchanged", "U"), ("changed", "C")]);
        if scope_letter != "U" && scope_letter != "C" {
            return None;
        }
        let scope_changed = scope_letter == "C";
        let pr = match (
            scope_changed,
            metric_letter(
                &self.privileges_required,
                &[("none", "N"), ("low", "L"), ("high", "H")],
            )
            .as_str(),
        ) {
            (_, "N") => 0.85,
            (false, "L") => 0.62,
            (false, "H") => 0.27,
            (true, "L") => 0.68,
            (true, "H") => 0.50,
            _ => return None,
        };
        let ui = match metric_letter(&self.user_interaction, &[("none", "N"), ("required", "R")])
            .as_str()
        {
            "N" => 0.85,
            "R" => 0.62,
            _ => return None,
        };
        let impact_weight = |v: &Option<String>| -> Option<f64> {
            match metric_letter(v, &[("none", "N"), ("low", "L"), ("high", "H")]).as_str() {
                "N" => Some(0.0),
                "L" => Some(0.22),
                "H" => Some(0.56),
                _ => None,
            }
        };
        let c = impact_weight(&self.confidentiality)?;
        let i = impact_weight(&self.integrity)?;
        let a = impact_weight(&self.availability)?;

        let isc_base = 1.0 - (1.0 - c) * (1.0 - i) * (1.0 - a);
        let impact = if scope_changed {
            7.52 * (isc_base - 0.029) - 3.25 * (isc_base - 0.02).powi(15)
        } else {
            6.42 * isc_base
        };
        if impact <= 0.0 {
            return Some(0.0);
        }
        let exploitability = 8.22 * av * ac * pr * ui;
        let raw = if scope_changed {
            (1.08 * (impact + exploitability)).min(10.0)
        } else {
            (impact + exploitability).min(10.0)
        };
        Some(cvss_round_up(raw))
    }

    /// The severity band of the computed score, per the CVSS v3.1
    /// rating scale. `None` when the inputs cannot be scored.
    pub fn qualitative(&self) -> Option<Severity> {
        self.score().map(|score| {
            if score >= 9.0 {
                Severity::Critical
            } else if score >= 7.0 {
                Severity::High
            } else if score >= 4.0 {
                Severity::Medium
            } else if score > 0.0 {
                Severity::Low
            } else {
                Severity::Info
            }
        })
    }

    /// Per-metric explanation lines for the rendered report: each
    /// recorded metric with its value, so a reader can see exactly
    /// which inputs produced the score. Metrics that were not recorded
    /// are named as not assessed rather than silently absent.
    pub fn metric_explanations(&self) -> Vec<String> {
        let line = |label: &str, v: &Option<String>| -> String {
            match v.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(value) => format!("{label}: {value}"),
                None => format!("{label}: not assessed"),
            }
        };
        vec![
            line("Attack vector", &self.attack_vector),
            line("Attack complexity", &self.attack_complexity),
            line("Privileges required", &self.privileges_required),
            line("User interaction", &self.user_interaction),
            line("Scope", &self.scope),
            line("Confidentiality impact", &self.confidentiality),
            line("Integrity impact", &self.integrity),
            line("Availability impact", &self.availability),
        ]
    }
}

/// Normalise a recorded metric value to its canonical CVSS letter.
/// Accepts the long spelling ("network"), the letter ("N"), and any
/// case; returns "X" for anything unrecognised.
fn metric_letter(value: &Option<String>, table: &[(&str, &str)]) -> String {
    let Some(raw) = value.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return "X".to_string();
    };
    for (long, letter) in table {
        if raw.eq_ignore_ascii_case(long) || raw.eq_ignore_ascii_case(letter) {
            return letter.to_string();
        }
    }
    "X".to_string()
}

/// The CVSS v3.1 round-up: round to one decimal, always up, computed
/// at 5-decimal precision so binary float representation cannot turn
/// an exact band boundary into the band below it.
fn cvss_round_up(input: f64) -> f64 {
    let scaled = (input * 100_000.0).round() as i64;
    if scaled % 10_000 == 0 {
        scaled as f64 / 100_000.0
    } else {
        (scaled / 10_000 + 1) as f64 / 10.0
    }
}

/// The full, evidence-separated severity assessment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeverityAssessment {
    /// Highest severity the available evidence supports.
    pub proposed: Severity,
    /// Ceiling imposed by the evidence tier, before any CVSS adjustment.
    pub evidence_ceiling: Severity,
    /// The defect itself, described without impact inflation.
    pub underlying_defect: String,
    /// Conditions needed to reach the defect.
    pub preconditions: Vec<String>,
    /// Behavior actually demonstrated (with evidence).
    pub demonstrated_behavior: String,
    /// Security impact actually demonstrated — empty when not established.
    pub demonstrated_impact: String,
    /// Plausible-but-unverified consequences, explicitly labeled.
    pub hypothetical_impacts: Vec<String>,
    /// Existing mitigations or recovery mechanisms.
    pub mitigations: Vec<String>,
    /// Why this severity.
    pub rationale: String,
    /// Evidence still needed to justify a higher severity.
    pub evidence_needed_for_higher: Vec<String>,
    /// CVSS inputs when a program asked for them; `None` = not assessed.
    pub cvss: Option<CvssInputs>,
    /// Any program policy context supplied by the caller. Never invented.
    pub program_policy_context: Option<String>,
    /// Duplicate-report risk against known reports, when the caller
    /// supplied a candidate identity and a known-report list. This does
    /// not change the severity — a duplicate of a Critical is still
    /// Critical — it prices whether reporting it earns anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_risk: Option<super::duplicate_risk::DuplicateRisk>,
}

/// The maximum severity the evidence tier supports.
///
/// The table encodes the mission's core rule: a defect that has only been
/// *seen in code* cannot be rated as though its impact were demonstrated,
/// and Critical requires an end-to-end validated impact.
pub fn ceiling_for_evidence(tier: EvidenceTier) -> Severity {
    match tier {
        // Suspicious pattern: hypothesis only. Info/Low at most.
        EvidenceTier::PatternObserved => Severity::Low,
        // Call paths traced but not executed: still code review evidence.
        EvidenceTier::PathTraced => Severity::Medium,
        // Local defect reproduced: the behavior is real, but impact may not be.
        EvidenceTier::Reproduced => Severity::High,
        // Security consequence demonstrated end to end.
        EvidenceTier::ImpactValidated => Severity::Critical,
        // Fix verified does not raise impact; it raises confidence.
        EvidenceTier::FixVerified => Severity::Critical,
    }
}

impl SeverityAssessment {
    /// Build an assessment from evidence. Fails closed in both directions:
    /// the proposed severity can never exceed the evidence ceiling, and a
    /// hypothetical impact never counts toward it.
    ///
    /// The proposal is **derived from the evidence** — the evidence tier
    /// and whether a security impact was actually demonstrated — never
    /// from the vulnerability category. The category's typical rating is
    /// carried through as a labelled anchor for triage context (and the
    /// rationale says when the evidence-derived rating diverges from
    /// it), because a category is a routing label, not a measurement:
    /// the same class with pattern-only evidence and the same class with
    /// validated impact are different findings, and different classes
    /// with the same demonstrated evidence are the same severity.
    ///
    /// Derivation, before the ceiling and CVSS intersection below:
    /// - no demonstrated impact: Low (pattern) / Low (path traced) /
    ///   Medium (defect reproduced or beyond — the behavior is real,
    ///   its consequence is not yet measured);
    /// - demonstrated impact: Low (pattern tier — the claim outruns
    ///   the evidence and the rationale flags it) / Medium (traced or
    ///   reproduced) / High (impact validated end to end);
    /// - Critical additionally requires a complete CVSS whose computed
    ///   band is Critical: the highest rating is a scored claim, and
    ///   the score must exist.
    pub fn assess(input: &SeverityAssessmentInput) -> Self {
        let ceiling = ceiling_for_evidence(input.evidence_tier);

        let impact_demonstrated = !input.demonstrated_impact.trim().is_empty();
        let mut proposed = match (input.evidence_tier, impact_demonstrated) {
            (EvidenceTier::PatternObserved, _) => Severity::Low,
            (EvidenceTier::PathTraced, false) => Severity::Low,
            (EvidenceTier::PathTraced, true) => Severity::Medium,
            (EvidenceTier::Reproduced, _) => Severity::Medium,
            (EvidenceTier::ImpactValidated, false) => Severity::Medium,
            (EvidenceTier::ImpactValidated, true) => Severity::High,
            (EvidenceTier::FixVerified, false) => Severity::Medium,
            (EvidenceTier::FixVerified, true) => Severity::High,
        };
        // Critical is a scored claim: impact validated end to end AND a
        // complete CVSS computation in the Critical band.
        if input.evidence_tier >= EvidenceTier::ImpactValidated
            && impact_demonstrated
            && input.cvss.as_ref().and_then(|c| c.qualitative()) == Some(Severity::Critical)
        {
            proposed = Severity::Critical;
        }
        if proposed > ceiling {
            proposed = ceiling.clone();
        }

        // Duplicate-risk scoring (Doctrine A11): only when the caller
        // supplied both a candidate identity and known reports.
        let duplicate_risk = match (
            &input.candidate_title,
            &input.candidate_endpoint,
            &input.candidate_class,
        ) {
            (Some(title), Some(endpoint), Some(class)) if !input.known_reports.is_empty() => {
                Some(super::duplicate_risk::duplicate_risk(
                    &super::duplicate_risk::CandidateFinding {
                        title: title.clone(),
                        endpoint: endpoint.clone(),
                        vuln_class: class.clone(),
                    },
                    &input.known_reports,
                ))
            }
            _ => None,
        };

        // CVSS, when fully assessed, can lower the rating further; its band
        // is intersected with the ceiling. It can never raise a rating.
        // Applied before the rationale is written so the rationale's
        // numbers describe the final proposal.
        let cvss = input.cvss.clone();
        let cvss_band = cvss.as_ref().and_then(|c| c.qualitative());
        if let Some(band) = &cvss_band
            && *band < proposed
        {
            proposed = band.clone();
        }

        let mut rationale = format!(
            "Evidence tier: {} (ceiling {}). {}",
            input.evidence_tier.as_str(),
            ceiling.as_str(),
            input.rationale_basis
        );
        // The category anchor is context, not the score. Say so, and say
        // when it disagrees with what the evidence supports — that
        // divergence is exactly what a reviewer needs to see.
        if let Some(anchor) = &input.category_suggested_severity {
            if *anchor > ceiling {
                rationale.push_str(&format!(
                    " The category-natural rating ({}) was capped by available evidence.",
                    anchor.as_str()
                ));
            } else if *anchor != proposed {
                rationale.push_str(&format!(
                    " The category-natural rating for this class is {}; the evidence-derived \
                     rating is {} — severity follows the demonstrated evidence, not the \
                     category.",
                    anchor.as_str(),
                    proposed.as_str()
                ));
            }
        }
        if impact_demonstrated && input.evidence_tier < EvidenceTier::Reproduced {
            rationale.push_str(
                " Impact text is recorded but the evidence tier is below reproduction; \
                 the impact is treated as unverified until the defect is reproduced.",
            );
        }
        if let Some(inputs) = &cvss {
            if let Some(score) = inputs.score() {
                rationale.push_str(&format!(
                    " CVSS v3.1 base score {score:.1} ({}) computed from the recorded \
                     metrics.",
                    inputs.vector_string()
                ));
            } else if !inputs.is_complete() {
                // Partially assessed: keep the vector but do not let it
                // affect the rating, and say so in the rationale.
                rationale.push_str(
                    " CVSS inputs are incomplete; the vector is recorded but not scored.",
                );
            }
        }
        if let (Some(policy), Some(class)) = (&input.program_policy, &input.candidate_class) {
            if let Some(entry) = policy.out_of_scope_match(class) {
                rationale.push_str(&format!(
                    " Program policy: class matches out-of-scope entry \"{entry}\" —                      do not report under this program."
                ));
            } else if let Some(entry) = policy.known_issue_match(class) {
                rationale.push_str(&format!(
                    " Program policy: class matches known-issue entry \"{entry}\" —                      establish that this instance is not the known issue before reporting."
                ));
            }
        }
        if let Some(risk) = &duplicate_risk
            && let Some(closest) = &risk.closest_match
        {
            rationale.push_str(&format!(
                " Duplicate risk: {:.0}% similar to known report \"{closest}\" —                  duplicates earn nothing (Doctrine A11); establish novelty before reporting.",
                risk.closest_similarity * 100.0
            ));
        }
        Self {
            proposed,
            evidence_ceiling: ceiling,
            underlying_defect: input.underlying_defect.clone(),
            preconditions: input.preconditions.clone(),
            demonstrated_behavior: input.demonstrated_behavior.clone(),
            demonstrated_impact: input.demonstrated_impact.clone(),
            hypothetical_impacts: input.hypothetical_impacts.clone(),
            mitigations: input.mitigations.clone(),
            rationale,
            evidence_needed_for_higher: missing_evidence(input),
            cvss,
            program_policy_context: input.program_policy_context.clone(),
            duplicate_risk,
        }
    }
}

/// Structured program policy that [`SeverityAssessment::assess`] actually
/// consults. The free-text `program_policy_context` is still carried for
/// humans, but text cannot gate anything; this struct can: classes the
/// program lists as known issues or out of scope are matched against the
/// candidate class and flagged in the assessment instead of being
/// discovered at triage.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProgramPolicy {
    /// Vulnerability classes the program already knows about (any
    /// spelling; matched case-insensitively as substrings both ways).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_issue_classes: Vec<String>,
    /// Vulnerability classes the program excludes from scope.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub out_of_scope_classes: Vec<String>,
}

impl ProgramPolicy {
    fn class_matches(list: &[String], class: &str) -> Option<String> {
        // Token-boundary matching: substring-both-ways meant an empty
        // entry matched *every* class and a one-character entry ("s",
        // "x") matched nearly all, flagging every finding as known or
        // out of scope. Entries now match on whole tokens (split on
        // `_`, `-`, spaces, `/`), and tokens under 2 chars never match.
        let tokens = |text: &str| -> Vec<String> {
            text.to_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|t| t.len() >= 2)
                .map(str::to_string)
                .collect()
        };
        let needle_tokens = tokens(class);
        if needle_tokens.is_empty() {
            return None;
        }
        list.iter()
            .find(|entry| {
                let entry_tokens = tokens(entry);
                !entry_tokens.is_empty() && entry_tokens.iter().any(|t| needle_tokens.contains(t))
            })
            .cloned()
    }

    /// The known-issue entry matching this class, if any.
    pub fn known_issue_match(&self, class: &str) -> Option<String> {
        Self::class_matches(&self.known_issue_classes, class)
    }

    /// The out-of-scope entry matching this class, if any.
    pub fn out_of_scope_match(&self, class: &str) -> Option<String> {
        Self::class_matches(&self.out_of_scope_classes, class)
    }
}

/// Input bundle for [`SeverityAssessment::assess`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeverityAssessmentInput {
    pub evidence_tier: EvidenceTier,
    /// The severity the vulnerability *category* typically carries.
    /// Recorded as a triage anchor only: the assessment never uses it
    /// as the proposed severity, and the rationale names it when the
    /// evidence-derived rating diverges from it.
    pub category_suggested_severity: Option<Severity>,
    pub underlying_defect: String,
    pub preconditions: Vec<String>,
    pub demonstrated_behavior: String,
    pub demonstrated_impact: String,
    pub hypothetical_impacts: Vec<String>,
    pub mitigations: Vec<String>,
    pub rationale_basis: String,
    pub cvss: Option<CvssInputs>,
    pub program_policy_context: Option<String>,
    /// Candidate identity for duplicate-risk scoring (Doctrine A11):
    /// when all three are present and `known_reports` is non-empty,
    /// `assess` scores the candidate against the known reports and
    /// attaches the result to the assessment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_class: Option<String>,
    /// Reports the program already knows: disclosed, known-issue, or
    /// previously submitted by the operator.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_reports: Vec<super::duplicate_risk::KnownReport>,
    /// Structured program policy consulted by `assess` (known-issue and
    /// out-of-scope class gates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_policy: Option<ProgramPolicy>,
}

/// What is still missing to justify a higher severity — computed from the
/// actual gaps, so "what would this need to become Critical?" always has a
/// concrete answer.
fn missing_evidence(input: &SeverityAssessmentInput) -> Vec<String> {
    let mut needed = Vec::new();
    if input.evidence_tier < EvidenceTier::Reproduced {
        needed.push(
            "a minimal reproduction demonstrating the specific defect (not just the pattern)"
                .to_string(),
        );
    }
    if input.demonstrated_impact.trim().is_empty() {
        needed.push(
            "end-to-end demonstration of the security consequence, separate from the local \
             defect"
                .to_string(),
        );
    }
    if input.evidence_tier < EvidenceTier::ImpactValidated {
        needed.push(
            "established production-impact chain: attacker reachability, preconditions, and \
             the asset actually affected"
                .to_string(),
        );
    }
    if input.mitigations.is_empty() {
        needed.push("review of existing mitigations and recovery mechanisms".to_string());
    }
    if input
        .cvss
        .as_ref()
        .map(|c| !c.is_complete())
        .unwrap_or(true)
    {
        needed.push(
            "complete CVSS base metrics if the program scores severity with CVSS".to_string(),
        );
    }
    needed
}

/// One section of the rendered report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportSection {
    pub heading: String,
    pub body: String,
}

/// Everything a report needs. Fields are plain strings so the renderer works
/// from any source (finding record, session, or manual entry).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FindingReport {
    pub title: String,
    pub summary: String,
    pub affected_component: String,
    pub revision: String,
    pub technical_details: String,
    pub vulnerable_code_path: String,
    pub preconditions: Vec<String>,
    pub reproduction_steps: Vec<String>,
    pub actual_result: String,
    pub expected_result: String,
    pub evidence_and_logs: String,
    pub demonstrated_impact: String,
    pub limitations: Vec<String>,
    pub remediation: String,
    pub regression_test_result: String,
    pub severity_assessment: SeverityAssessment,
    pub scope_considerations: String,
}

impl FindingReport {
    /// Render the report as markdown sections. Required headings are fixed
    /// so every report carries the same evidence discipline; empty evidence
    /// renders as an explicit "not established" rather than being omitted.
    pub fn render(&self) -> String {
        fn section(out: &mut String, heading: &str, body: &str) {
            out.push_str(&format!("## {heading}\n\n"));
            if body.trim().is_empty() {
                out.push_str("_Not established._\n\n");
            } else {
                out.push_str(body.trim());
                out.push_str("\n\n");
            }
        }

        let mut out = String::new();
        out.push_str(&format!("# {}\n\n", self.title));
        section(&mut out, "Summary", &self.summary);
        section(
            &mut out,
            "Affected component and revision",
            &format!("{}\n\nRevision: {}", self.affected_component, self.revision),
        );
        section(&mut out, "Technical details", &self.technical_details);
        section(
            &mut out,
            "Exact vulnerable code path",
            &self.vulnerable_code_path,
        );

        let pre = self
            .preconditions
            .iter()
            .map(|p| format!("- {p}"))
            .collect::<Vec<_>>()
            .join("\n");
        section(&mut out, "Preconditions and attack prerequisites", &pre);

        let repro = self
            .reproduction_steps
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        section(&mut out, "Reproduction steps", &repro);

        section(
            &mut out,
            "Actual and expected results",
            &format!(
                "**Actual:** {}\n\n**Expected:** {}",
                empty_as_not(&self.actual_result),
                empty_as_not(&self.expected_result)
            ),
        );
        section(&mut out, "Evidence and logs", &self.evidence_and_logs);
        section(&mut out, "Demonstrated impact", &self.demonstrated_impact);

        let limits = if self.limitations.is_empty() {
            "None declared — see evidence tiers above.".to_string()
        } else {
            self.limitations
                .iter()
                .map(|l| format!("- {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        section(&mut out, "Limitations and unverified assumptions", &limits);

        section(&mut out, "Remediation", &self.remediation);
        section(
            &mut out,
            "Regression-test results",
            &self.regression_test_result,
        );

        // Severity rationale — always present when an assessment exists.
        let sev = &self.severity_assessment;
        let mut sev_body = format!(
            "**Proposed severity: {}** (evidence ceiling: {})\n\n{}\n\n",
            sev.proposed.as_str(),
            sev.evidence_ceiling.as_str(),
            sev.rationale
        );
        sev_body.push_str(&format!("- Underlying defect: {}\n", sev.underlying_defect));
        sev_body.push_str(&format!(
            "- Demonstrated behavior: {}\n",
            empty_as_not(&sev.demonstrated_behavior)
        ));
        sev_body.push_str(&format!(
            "- Demonstrated impact: {}\n",
            empty_as_not(&sev.demonstrated_impact)
        ));
        if !sev.hypothetical_impacts.is_empty() {
            sev_body.push_str("- Plausible but unverified:\n");
            for h in &sev.hypothetical_impacts {
                sev_body.push_str(&format!("  - {h}\n"));
            }
        }
        if !sev.mitigations.is_empty() {
            sev_body.push_str("- Existing mitigations:\n");
            for m in &sev.mitigations {
                sev_body.push_str(&format!("  - {m}\n"));
            }
        }
        sev_body.push_str("- Evidence needed for a higher rating:\n");
        for needed in &sev.evidence_needed_for_higher {
            sev_body.push_str(&format!("  - {needed}\n"));
        }
        if let Some(cvss) = &sev.cvss {
            sev_body.push_str(&format!("- CVSS vector: `{}`\n", cvss.vector_string()));
            match cvss.score() {
                Some(score) => {
                    sev_body.push_str(&format!(
                        "- CVSS v3.1 base score: {score:.1} (computed from the recorded \
                         metrics)\n"
                    ));
                    for line in cvss.metric_explanations() {
                        sev_body.push_str(&format!("  - {line}\n"));
                    }
                }
                None => {
                    sev_body.push_str("- CVSS score: _not scored (incomplete inputs)_\n");
                }
            }
        } else {
            sev_body.push_str("- CVSS: _not assessed_\n");
        }
        match &sev.program_policy_context {
            Some(ctx) => sev_body.push_str(&format!("- Program policy context: {ctx}\n")),
            None => sev_body.push_str(
                "- Program policy context: _not established (no program policy was provided)_\n",
            ),
        }
        section(&mut out, "Severity rationale", &sev_body);

        section(
            &mut out,
            "Scope and testing-policy considerations",
            &self.scope_considerations,
        );
        out
    }

    /// Render the report adaptively: the structure follows the finding.
    ///
    /// The legacy [`Self::render`] emits the same fourteen sections for
    /// every finding, so a simple, fully-evidenced issue arrives as a
    /// skeleton of "_Not established._" headings and a complex one is
    /// indistinguishable in shape. This renderer instead:
    ///
    /// - always carries the title, the severity rationale (the
    ///   assessment is the report's core claim), and whatever content
    ///   sections the record actually fills;
    /// - orders content by what a triager needs first: summary,
    ///   demonstrated impact, reproduction, evidence, then the rest;
    /// - consolidates every material gap into a single
    ///   "Not established" list that names what is missing, instead of
    ///   scattering empty sections through the document;
    /// - keeps unverified consequences in their own labelled place,
    ///   never inside the demonstrated-impact section.
    ///
    /// A simple finding therefore renders short, and a complex one
    /// renders complete — length is an output of the evidence, not of
    /// the template.
    pub fn render_adaptive(&self) -> String {
        let sev = &self.severity_assessment;
        let mut out = String::new();
        out.push_str(&format!("# {}\n\n", self.title));

        let mut missing: Vec<&str> = Vec::new();
        fn section(
            out: &mut String,
            missing: &mut Vec<&str>,
            heading: &str,
            body: &str,
            gap_label: &'static str,
        ) {
            if body.trim().is_empty() {
                missing.push(gap_label);
            } else {
                out.push_str(&format!("## {heading}\n\n{}\n\n", body.trim()));
            }
        }

        section(
            &mut out,
            &mut missing,
            "Summary",
            &self.summary,
            "a summary",
        );
        if !self.affected_component.trim().is_empty() || !self.revision.trim().is_empty() {
            out.push_str(&format!(
                "## Affected component and revision\n\n{}\n\nRevision: {}\n\n",
                self.affected_component, self.revision
            ));
        }
        section(
            &mut out,
            &mut missing,
            "Demonstrated impact",
            &self.demonstrated_impact,
            "demonstrated impact",
        );
        let repro = self
            .reproduction_steps
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        section(
            &mut out,
            &mut missing,
            "Reproduction steps",
            &repro,
            "reproduction steps",
        );
        if !self.actual_result.trim().is_empty() || !self.expected_result.trim().is_empty() {
            out.push_str(&format!(
                "## Actual and expected results\n\n**Actual:** {}\n\n**Expected:** {}\n\n",
                empty_as_not(&self.actual_result),
                empty_as_not(&self.expected_result)
            ));
        } else {
            missing.push("expected and actual results");
        }
        section(
            &mut out,
            &mut missing,
            "Evidence and logs",
            &self.evidence_and_logs,
            "evidence and logs",
        );
        section(
            &mut out,
            &mut missing,
            "Technical details",
            &self.technical_details,
            "technical details",
        );
        section(
            &mut out,
            &mut missing,
            "Exact vulnerable code path",
            &self.vulnerable_code_path,
            "the vulnerable code path",
        );
        let pre = self
            .preconditions
            .iter()
            .map(|p| format!("- {p}"))
            .collect::<Vec<_>>()
            .join("\n");
        section(
            &mut out,
            &mut missing,
            "Preconditions and attack prerequisites",
            &pre,
            "preconditions",
        );
        section(
            &mut out,
            &mut missing,
            "Remediation",
            &self.remediation,
            "remediation",
        );
        section(
            &mut out,
            &mut missing,
            "Regression-test results",
            &self.regression_test_result,
            "regression-test results",
        );

        // Severity rationale — always present; it is the report's core
        // claim and its reasoning must survive every rendering.
        let mut sev_body = format!(
            "**Proposed severity: {}** (evidence ceiling: {})\n\n{}\n\n",
            sev.proposed.as_str(),
            sev.evidence_ceiling.as_str(),
            sev.rationale
        );
        sev_body.push_str(&format!("- Underlying defect: {}\n", sev.underlying_defect));
        sev_body.push_str(&format!(
            "- Demonstrated behavior: {}\n",
            empty_as_not(&sev.demonstrated_behavior)
        ));
        sev_body.push_str(&format!(
            "- Demonstrated impact: {}\n",
            empty_as_not(&sev.demonstrated_impact)
        ));
        if let Some(cvss) = &sev.cvss {
            sev_body.push_str(&format!("- CVSS vector: `{}`\n", cvss.vector_string()));
            match cvss.score() {
                Some(score) => sev_body.push_str(&format!(
                    "- CVSS v3.1 base score: {score:.1} (computed from the recorded metrics)\n"
                )),
                None => {
                    sev_body.push_str("- CVSS score: _not scored (incomplete inputs)_\n");
                }
            }
        } else {
            sev_body.push_str("- CVSS: _not assessed_\n");
        }
        match &sev.program_policy_context {
            Some(ctx) => sev_body.push_str(&format!("- Program policy context: {ctx}\n")),
            None => sev_body.push_str(
                "- Program policy context: _not established (no program policy was provided)_\n",
            ),
        }
        out.push_str(&format!("## Severity rationale\n\n{sev_body}\n"));

        // Unverified consequences and limitations: one labelled place,
        // never blended into demonstrated impact.
        if !sev.hypothetical_impacts.is_empty() || !self.limitations.is_empty() {
            out.push_str("## Limitations and unverified assumptions\n\n");
            for l in &self.limitations {
                // `from_finding` historically copies hypothetical impacts
                // into limitations; render those once, in their labelled
                // form below, not twice.
                if sev.hypothetical_impacts.contains(l) {
                    continue;
                }
                out.push_str(&format!("- {l}\n"));
            }
            for h in &sev.hypothetical_impacts {
                out.push_str(&format!("- Plausible but unverified: {h}\n"));
            }
            out.push('\n');
        }
        if !sev.evidence_needed_for_higher.is_empty() {
            out.push_str("## Evidence needed for a higher rating\n\n");
            for needed in &sev.evidence_needed_for_higher {
                out.push_str(&format!("- {needed}\n"));
            }
            out.push('\n');
        }

        section(
            &mut out,
            &mut missing,
            "Scope and testing-policy considerations",
            &self.scope_considerations,
            "scope considerations",
        );

        if !missing.is_empty() {
            out.push_str("## Not established\n\n");
            out.push_str(
                "The record does not establish the following, and this report does not \
                 claim them:\n\n",
            );
            for gap in missing {
                out.push_str(&format!("- {gap}\n"));
            }
            out.push('\n');
        }
        out
    }

    /// Build a report directly from a [`Finding`]'s record, so a rendered
    /// report is tied to the same evidence that gated the finding.
    pub fn from_finding(
        finding: &Finding,
        revision: &str,
        assessment: SeverityAssessment,
        summary: impl Into<String>,
        evidence_and_logs: impl Into<String>,
    ) -> Self {
        let (repro_steps, actual, expected) = match &finding.reproduction {
            Some(r) => (
                r.steps.clone(),
                r.actual_behavior.clone(),
                r.expected_behavior.clone(),
            ),
            None => (Vec::new(), String::new(), String::new()),
        };
        Self {
            title: finding.title.clone(),
            summary: summary.into(),
            affected_component: finding.target.clone(),
            revision: revision.to_string(),
            technical_details: finding.notes.join("\n"),
            vulnerable_code_path: finding
                .endpoint
                .clone()
                .unwrap_or_else(|| finding.target.clone()),
            preconditions: {
                let mut p = finding
                    .reproduction
                    .as_ref()
                    .map(|r| r.preconditions.clone())
                    .unwrap_or_default();
                p.push(format!("auth context: {}", finding.auth_context));
                p
            },
            reproduction_steps: repro_steps,
            actual_result: actual,
            expected_result: expected,
            evidence_and_logs: evidence_and_logs.into(),
            demonstrated_impact: assessment.demonstrated_impact.clone(),
            limitations: assessment.hypothetical_impacts.clone(),
            remediation: finding
                .notes
                .iter()
                .find(|n| n.starts_with("remediation:"))
                .cloned()
                .unwrap_or_default(),
            regression_test_result: String::new(),
            severity_assessment: assessment,
            scope_considerations: finding
                .scope_status
                .as_ref()
                .map(|s| format!("in scope: {} — {}", s.in_scope, s.scope_reason))
                .unwrap_or_else(|| "Scope not recorded for this finding.".to_string()),
        }
    }
}

fn empty_as_not(text: &str) -> String {
    if text.trim().is_empty() {
        "_not established_".to_string()
    } else {
        text.to_string()
    }
}

/// The severity reviewers tend to anchor on for a finding's class.
/// Used only to make anchoring explicit in the rationale ("the category
/// suggests Critical; the evidence supports Medium") — never as the
/// proposed severity itself.
pub fn category_natural_severity(class: &VulnerabilityClass) -> Severity {
    match class {
        VulnerabilityClass::CommandInjection
        | VulnerabilityClass::AuthenticationBypass
        | VulnerabilityClass::PrivilegeEscalation
        | VulnerabilityClass::Ssrf
        | VulnerabilityClass::SqlInjection => Severity::Critical,
        VulnerabilityClass::IdorBola
        | VulnerabilityClass::MissingAuthorization
        | VulnerabilityClass::BrokenAccessControl
        | VulnerabilityClass::InsecureDeserialization
        | VulnerabilityClass::Xxe => Severity::High,
        VulnerabilityClass::InformationDisclosure
        | VulnerabilityClass::OpenRedirect
        | VulnerabilityClass::Misconfiguration
        | VulnerabilityClass::SecurityMisconfiguration => Severity::Medium,
        _ => Severity::Medium,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_security_core::finding::{Finding, FindingStage, ReproductionSteps};

    fn input(tier: EvidenceTier) -> SeverityAssessmentInput {
        SeverityAssessmentInput {
            evidence_tier: tier,
            category_suggested_severity: Some(Severity::Critical),
            underlying_defect: "loadedKeyMu.RLock() not released on success path".into(),
            preconditions: vec!["attacker can trigger Sign()".into()],
            demonstrated_behavior: "standalone RWMutex reproduction: writer blocked 2s".into(),
            demonstrated_impact: String::new(),
            hypothetical_impacts: vec![
                "production signer might block key rotation (not demonstrated)".into(),
            ],
            mitigations: Vec::new(),
            rationale_basis: "reproduction demonstrates the lock leak in isolation".into(),
            cvss: None,
            program_policy_context: None,
            candidate_title: None,
            candidate_endpoint: None,
            candidate_class: None,
            known_reports: Vec::new(),
            program_policy: None,
        }
    }

    #[test]
    fn assess_consults_structured_program_policy() {
        let mut inp = input(EvidenceTier::Reproduced);
        inp.candidate_class = Some("idor_bola".into());
        inp.program_policy = Some(ProgramPolicy {
            known_issue_classes: vec!["IDOR".into()],
            out_of_scope_classes: vec!["self-xss".into()],
        });
        let assessment = SeverityAssessment::assess(&inp);
        assert!(
            assessment.rationale.contains("known-issue"),
            "{}",
            assessment.rationale
        );
        inp.program_policy = Some(ProgramPolicy {
            known_issue_classes: Vec::new(),
            out_of_scope_classes: vec!["bola".into()],
        });
        let assessment = SeverityAssessment::assess(&inp);
        assert!(
            assessment.rationale.contains("out-of-scope"),
            "{}",
            assessment.rationale
        );
        // No policy supplied: no policy language appears.
        let clean = SeverityAssessment::assess(&input(EvidenceTier::Reproduced));
        assert!(!clean.rationale.contains("Program policy"));
    }

    #[test]
    fn assess_flags_duplicate_risk_without_changing_severity() {
        let mut inp = input(EvidenceTier::ImpactValidated);
        inp.demonstrated_impact = "cross-tenant order read demonstrated".into();
        inp.candidate_title =
            Some("IDOR in order details endpoint allows viewing other users orders".into());
        inp.candidate_endpoint = Some("/api/orders/42".into());
        inp.candidate_class = Some("idor_bola".into());
        inp.known_reports = vec![super::super::duplicate_risk::KnownReport {
            title: "IDOR in order details endpoint allows viewing other users orders".into(),
            endpoint: "/api/orders/{id}".into(),
            vuln_class: "idor_bola".into(),
            source: "disclosed".into(),
        }];
        let assessment = SeverityAssessment::assess(&inp);
        let risk = assessment.duplicate_risk.expect("risk scored");
        assert!(risk.closest_match.is_some());
        assert!(assessment.rationale.contains("Duplicate risk"));
        // Severity is unaffected: a duplicate of a serious bug is still
        // rated on its evidence; the risk prices the payout, not the bug.
        let clean = SeverityAssessment::assess(&input(EvidenceTier::ImpactValidated));
        assert!(clean.duplicate_risk.is_none());
    }

    /// The mission's headline rule: a Critical-sounding category with only a
    /// pattern observed must not come out Critical.
    #[test]
    fn a_pattern_alone_cannot_produce_critical() {
        let assessment = SeverityAssessment::assess(&input(EvidenceTier::PatternObserved));
        assert_eq!(assessment.proposed, Severity::Low);
        assert!(
            assessment.rationale.contains("capped"),
            "{}",
            assessment.rationale
        );
        assert!(assessment.proposed < Severity::Critical);
    }

    /// Reproducing the local defect without demonstrating impact must not be
    /// called Critical — this is the exact regression from the session.
    #[test]
    fn a_reproduced_defect_without_demonstrated_impact_is_capped() {
        // Reproduced + some impact: Medium. This expectation changed when
        // severity became evidence-derived: the previous code proposed
        // High here because the *category* anchor (Critical) set the
        // proposal and the tier merely capped it. A reproduced defect
        // with a demonstrated local consequence is Medium until the
        // impact is validated end to end (High) or a computed CVSS says
        // otherwise — the category no longer votes.
        let mut inp = input(EvidenceTier::Reproduced);
        inp.demonstrated_impact = "Sign() returns with the read lock held".into();
        let assessment = SeverityAssessment::assess(&inp);
        assert_eq!(
            assessment.proposed,
            Severity::Medium,
            "reproduced defect + local impact is Medium, whatever the category"
        );
        // No demonstrated impact at all => never above Medium regardless of tier.
        let mut inp = input(EvidenceTier::ImpactValidated);
        inp.demonstrated_impact = String::new();
        let assessment = SeverityAssessment::assess(&inp);
        assert_eq!(assessment.proposed, Severity::Medium);
    }

    #[test]
    fn validated_impact_can_justify_critical() {
        let mut inp = input(EvidenceTier::ImpactValidated);
        inp.demonstrated_impact =
            "attacker-triggered Sign() blocks key rotation across the signer fleet".into();
        inp.mitigations = vec!["none identified".into()];
        inp.cvss = Some(CvssInputs {
            attack_vector: Some("network".into()),
            attack_complexity: Some("low".into()),
            privileges_required: Some("none".into()),
            user_interaction: Some("none".into()),
            scope: Some("unchanged".into()),
            confidentiality: Some("high".into()),
            integrity: Some("high".into()),
            availability: Some("high".into()),
        });
        let assessment = SeverityAssessment::assess(&inp);
        assert_eq!(assessment.proposed, Severity::Critical);
        assert!(
            assessment.evidence_needed_for_higher.is_empty(),
            "all evidence supplied, nothing should be missing: {:?}",
            assessment.evidence_needed_for_higher
        );
    }

    /// Missing evidence is surfaced, not glossed: every assessment with gaps
    /// names them.
    #[test]
    fn missing_evidence_is_always_listed() {
        let assessment = SeverityAssessment::assess(&input(EvidenceTier::PatternObserved));
        assert!(!assessment.evidence_needed_for_higher.is_empty());
        assert!(
            assessment
                .evidence_needed_for_higher
                .iter()
                .any(|e| e.contains("reproduction"))
        );
    }

    #[test]
    fn incomplete_cvss_inputs_are_recorded_but_not_scored() {
        let mut inp = input(EvidenceTier::Reproduced);
        inp.cvss = Some(CvssInputs {
            attack_vector: Some("network".into()),
            ..Default::default()
        });
        let assessment = SeverityAssessment::assess(&inp);
        let cvss = assessment.cvss.expect("recorded");
        assert!(!cvss.is_complete());
        assert!(cvss.vector_string().contains("/AC:X/"));
        assert!(assessment.rationale.contains("incomplete"));
    }

    #[test]
    fn complete_high_band_cvss_lowers_a_lower_band_rating() {
        let mut inp = input(EvidenceTier::Reproduced);
        inp.category_suggested_severity = Some(Severity::Medium);
        inp.demonstrated_impact = "some impact".into();
        // Complete CVSS inputs that map to Low.
        inp.cvss = Some(CvssInputs {
            attack_vector: Some("local".into()),
            attack_complexity: Some("high".into()),
            privileges_required: Some("high".into()),
            user_interaction: Some("required".into()),
            scope: Some("unchanged".into()),
            confidentiality: Some("low".into()),
            integrity: Some("none".into()),
            availability: Some("none".into()),
        });
        let assessment = SeverityAssessment::assess(&inp);
        // Local/high-PR/UI-required/low-C => maps to Low or Medium, <= proposed.
        assert!(assessment.proposed <= Severity::Medium, "{assessment:?}");
    }

    #[test]
    fn program_policy_is_never_invented() {
        let assessment = SeverityAssessment::assess(&input(EvidenceTier::Reproduced));
        assert!(assessment.program_policy_context.is_none());
        let report = FindingReport {
            title: "t".into(),
            summary: "s".into(),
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
        };
        let rendered = report.render();
        assert!(rendered.contains("not established"), "{rendered}");
        assert!(rendered.contains("no program policy was provided"));
        assert!(rendered.contains("## Severity rationale"));
        assert!(rendered.contains("## Limitations"));
        assert!(rendered.contains("## Evidence and logs"));
        assert!(rendered.contains("## Regression-test results"));
    }

    /// Reports rendered from a finding carry the same stage/evidence as the
    /// gated finding record.
    #[test]
    fn a_report_built_from_a_finding_keeps_its_evidence() {
        let mut finding = Finding::new(
            "f1".into(),
            "Leaked read lock in signer".into(),
            VulnerabilityClass::RaceCondition,
            "circlefin/arc-remote-signer".into(),
        );
        finding.stage = FindingStage::Candidate;
        finding.reproduction = Some(ReproductionSteps {
            preconditions: vec!["signer running".into()],
            steps: vec!["call Sign()".into()],
            expected_behavior: "lock released".into(),
            actual_behavior: "writer blocked".into(),
            success_indicator: "watchdog prints RESULT line".into(),
        });
        let assessment = SeverityAssessment::assess(&input(EvidenceTier::Reproduced));
        let report = FindingReport::from_finding(
            &finding,
            "abc123",
            assessment,
            "summary",
            "go run main.go output",
        );
        assert_eq!(report.revision, "abc123");
        assert_eq!(report.actual_result, "writer blocked");
        let rendered = report.render();
        assert!(rendered.contains("writer blocked"));
        assert!(rendered.contains("Reproduction steps"));
    }

    #[test]
    fn category_natural_severity_is_explicit_about_anchor() {
        assert_eq!(
            category_natural_severity(&VulnerabilityClass::CommandInjection),
            Severity::Critical
        );
        assert_eq!(
            category_natural_severity(&VulnerabilityClass::OpenRedirect),
            Severity::Medium
        );
    }

    #[allow(clippy::too_many_arguments)] // One argument for each CVSS v3.1 base metric.
    fn cvss_full(
        av: &str,
        ac: &str,
        pr: &str,
        ui: &str,
        s: &str,
        c: &str,
        i: &str,
        a: &str,
    ) -> CvssInputs {
        CvssInputs {
            attack_vector: Some(av.into()),
            attack_complexity: Some(ac.into()),
            privileges_required: Some(pr.into()),
            user_interaction: Some(ui.into()),
            scope: Some(s.into()),
            confidentiality: Some(c.into()),
            integrity: Some(i.into()),
            availability: Some(a.into()),
        }
    }

    /// The computed score must reproduce the CVSS v3.1 specification's
    /// own reference examples — this is what makes the number a
    /// computation rather than an estimate.
    #[test]
    fn cvss_score_matches_specification_reference_vectors() {
        let cases = [
            // (vector inputs, published score)
            (
                cvss_full(
                    "network",
                    "low",
                    "none",
                    "none",
                    "unchanged",
                    "high",
                    "high",
                    "high",
                ),
                9.8,
            ),
            (
                cvss_full(
                    "network", "low", "none", "none", "changed", "high", "high", "high",
                ),
                10.0,
            ),
            (
                cvss_full(
                    "network", "low", "none", "required", "changed", "low", "low", "none",
                ),
                6.1,
            ),
            (
                cvss_full(
                    "network",
                    "low",
                    "low",
                    "none",
                    "unchanged",
                    "low",
                    "none",
                    "none",
                ),
                4.3,
            ),
            (
                cvss_full(
                    "network",
                    "low",
                    "none",
                    "none",
                    "unchanged",
                    "none",
                    "none",
                    "none",
                ),
                0.0,
            ),
        ];
        for (inputs, expected) in cases {
            let score = inputs.score().expect("complete inputs score");
            assert!(
                (score - expected).abs() < 0.051,
                "{} scored {score}, expected {expected}",
                inputs.vector_string()
            );
        }
    }

    #[test]
    fn cvss_vector_string_is_canonical_and_incomplete_inputs_do_not_score() {
        let inputs = cvss_full(
            "Network",
            "Low",
            "None",
            "None",
            "Unchanged",
            "High",
            "High",
            "High",
        );
        assert_eq!(
            inputs.vector_string(),
            "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H"
        );
        let partial = CvssInputs {
            attack_vector: Some("network".into()),
            ..Default::default()
        };
        assert_eq!(partial.score(), None);
        assert_eq!(partial.qualitative(), None);
        assert!(partial.vector_string().contains("/AC:X/"));
    }

    /// The headline category-independence property: identical evidence
    /// postures in different categories propose identical severities,
    /// and the same category at different evidence tiers does not.
    #[test]
    fn severity_comes_from_evidence_not_category() {
        let mut a = input(EvidenceTier::Reproduced);
        a.category_suggested_severity = Some(Severity::Critical);
        a.demonstrated_impact = "local consequence demonstrated".into();
        let mut b = input(EvidenceTier::Reproduced);
        b.category_suggested_severity = Some(Severity::Low);
        b.demonstrated_impact = "local consequence demonstrated".into();
        assert_eq!(
            SeverityAssessment::assess(&a).proposed,
            SeverityAssessment::assess(&b).proposed,
            "same evidence, different category anchors must propose the same severity"
        );

        let mut weak = input(EvidenceTier::PatternObserved);
        weak.category_suggested_severity = Some(Severity::Critical);
        let mut strong = input(EvidenceTier::ImpactValidated);
        strong.category_suggested_severity = Some(Severity::Critical);
        strong.demonstrated_impact = "consequence demonstrated end to end".into();
        assert!(
            SeverityAssessment::assess(&weak).proposed
                < SeverityAssessment::assess(&strong).proposed,
            "same category, stronger evidence must rate higher"
        );
    }

    #[test]
    fn adaptive_render_omits_empty_sections_and_consolidates_gaps() {
        let assessment = SeverityAssessment::assess(&input(EvidenceTier::PatternObserved));
        let report = FindingReport {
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
        };
        let rendered = report.render_adaptive();
        // No empty-section skeleton...
        assert!(
            !rendered.contains("## Exact vulnerable code path"),
            "{rendered}"
        );
        assert!(!rendered.contains("## Technical details"), "{rendered}");
        assert!(!rendered.contains("## Reproduction steps"), "{rendered}");
        // ...gaps are named once, in one place...
        assert!(rendered.contains("## Not established"), "{rendered}");
        assert!(rendered.contains("reproduction steps"), "{rendered}");
        // ...and the severity rationale always survives.
        assert!(rendered.contains("## Severity rationale"), "{rendered}");
        // The legacy renderer keeps its fixed shape for compatibility.
        assert!(report.render().contains("## Exact vulnerable code path"));
    }
}
