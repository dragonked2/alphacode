//! Reporting transformation evaluation suite.
//!
//! A diverse set of synthetic findings — across vulnerability classes,
//! technologies-neutral shapes, complexity levels, and evidence
//! conditions (strong, weak, missing, inconclusive, low-impact,
//! high-impact, nuanced severity, duplicate risk) — run against the
//! reporting engine's public API. The engine never sees fixture text as
//! logic input: every fixture is built from the same structured types a
//! real hunt produces, and assertions are on the engine's behavior
//! (severity derivation, rendering shape, review verdicts), never on
//! fixture-specific strings in the output beyond the fixture's own data.
//!
//! Run with: `cargo test --test reporting_eval`

use alphacode::alphacode_security_core::{
    CvssInputs, Finding, FindingAnalysis, FindingReport, ImpactDescription, ProofObject,
    ReportReview, ReproductionSteps, Severity, SeverityAssessment, SeverityAssessmentInput,
    SeverityEvidenceTier as EvidenceTier, VulnerabilityClass, category_natural_severity,
};

fn assess_input(
    class: &VulnerabilityClass,
    tier: EvidenceTier,
    impact: &str,
    cvss_in: Option<CvssInputs>,
) -> SeverityAssessmentInput {
    SeverityAssessmentInput {
        evidence_tier: tier,
        category_suggested_severity: Some(category_natural_severity(class)),
        underlying_defect: "synthetic fixture defect".into(),
        preconditions: vec!["synthetic precondition".into()],
        demonstrated_behavior: "synthetic demonstrated behavior".into(),
        demonstrated_impact: impact.into(),
        hypothetical_impacts: Vec::new(),
        mitigations: Vec::new(),
        rationale_basis: "eval fixture".into(),
        cvss: cvss_in,
        program_policy_context: None,
        candidate_title: None,
        candidate_endpoint: None,
        candidate_class: None,
        known_reports: Vec::new(),
        program_policy: None,
    }
}

/// Category independence: at an identical evidence posture, the class
/// must not change the proposed severity. Before the transformation,
/// the category anchor set the proposal, so these fixtures proposed
/// High / Medium / Medium for the same evidence.
#[test]
fn identical_evidence_proposes_identical_severity_across_categories() {
    let classes = [
        VulnerabilityClass::CommandInjection,
        VulnerabilityClass::OpenRedirect,
        VulnerabilityClass::InformationDisclosure,
        VulnerabilityClass::Csrf,
    ];
    let proposals: Vec<Severity> = classes
        .iter()
        .map(|class| {
            SeverityAssessment::assess(&assess_input(
                class,
                EvidenceTier::Reproduced,
                "a local consequence was demonstrated",
                None,
            ))
            .proposed
        })
        .collect();
    assert!(
        proposals.iter().all(|p| *p == proposals[0]),
        "same evidence must propose the same severity across categories, got {proposals:?}"
    );
    assert_eq!(proposals[0], Severity::Medium);
}

/// Evidence sensitivity: one class, four evidence postures, four
/// distinct ratings — severity tracks the evidence, not the label.
#[test]
fn severity_tracks_evidence_tier_for_one_category() {
    let class = VulnerabilityClass::SqlInjection;
    let pattern = SeverityAssessment::assess(&assess_input(
        &class,
        EvidenceTier::PatternObserved,
        "",
        None,
    ));
    let traced =
        SeverityAssessment::assess(&assess_input(&class, EvidenceTier::PathTraced, "", None));
    let reproduced = SeverityAssessment::assess(&assess_input(
        &class,
        EvidenceTier::Reproduced,
        "a canary row was returned",
        None,
    ));
    let validated = SeverityAssessment::assess(&assess_input(
        &class,
        EvidenceTier::ImpactValidated,
        "another tenant's records were read end to end",
        None,
    ));
    assert_eq!(pattern.proposed, Severity::Low);
    assert_eq!(traced.proposed, Severity::Low);
    assert_eq!(reproduced.proposed, Severity::Medium);
    assert_eq!(validated.proposed, Severity::High);
}

/// Nuanced severity: a validated cross-tenant read of a single record
/// class, with complete CVSS metrics recorded, is scored by the
/// computed number (4.3, Medium) — not by the category's reputation.
#[test]
fn computed_cvss_lowers_an_anchor_pleasing_rating() {
    let assessment = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::IdorBola,
        EvidenceTier::ImpactValidated,
        "one other account's record readable",
        Some(CvssInputs {
            attack_vector: Some("network".into()),
            attack_complexity: Some("low".into()),
            privileges_required: Some("low".into()),
            user_interaction: Some("none".into()),
            scope: Some("unchanged".into()),
            confidentiality: Some("low".into()),
            integrity: Some("none".into()),
            availability: Some("none".into()),
        }),
    ));
    let score = assessment.cvss.as_ref().and_then(|c| c.score()).unwrap();
    assert!((score - 4.3).abs() < 0.051, "score {score}");
    assert_eq!(assessment.proposed, Severity::Medium);
    assert!(
        assessment.rationale.contains("4.3"),
        "rationale must show the computed score: {}",
        assessment.rationale
    );
}

/// High impact, fully scored: validated impact plus a computed
/// Critical-band CVSS is the only road to Critical.
#[test]
fn critical_requires_validated_impact_and_a_computed_critical_score() {
    let scored = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::Ssrf,
        EvidenceTier::ImpactValidated,
        "internal service responses readable from the internet-facing endpoint",
        Some(CvssInputs {
            attack_vector: Some("network".into()),
            attack_complexity: Some("low".into()),
            privileges_required: Some("none".into()),
            user_interaction: Some("none".into()),
            scope: Some("unchanged".into()),
            confidentiality: Some("high".into()),
            integrity: Some("high".into()),
            availability: Some("high".into()),
        }),
    ));
    assert_eq!(scored.proposed, Severity::Critical);

    // Same tier and impact text, no recorded metrics: High, with the
    // missing metrics named as the evidence still needed.
    let unscored = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::Ssrf,
        EvidenceTier::ImpactValidated,
        "internal service responses readable from the internet-facing endpoint",
        None,
    ));
    assert_eq!(unscored.proposed, Severity::High);
    assert!(
        unscored
            .evidence_needed_for_higher
            .iter()
            .any(|e| e.contains("CVSS")),
        "{:?}",
        unscored.evidence_needed_for_higher
    );
}

/// Adaptive rendering: a minimal finding renders short and names its
/// gaps once; the legacy renderer keeps the fixed skeleton (the
/// before/after contrast this transformation is measured against).
#[test]
fn adaptive_rendering_scales_with_the_finding() {
    let assessment = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::InformationDisclosure,
        EvidenceTier::PatternObserved,
        "",
        None,
    ));
    let mut finding = Finding::new(
        "eval-min".into(),
        "Version string disclosed".into(),
        VulnerabilityClass::InformationDisclosure,
        "synthetic-target".into(),
    );
    finding.endpoint = Some("https://synthetic.invalid/".into());
    let report = FindingReport::from_finding(&finding, "fixture", assessment, "", "");

    let adaptive = report.render_adaptive();
    let legacy = report.render();
    assert!(adaptive.len() < legacy.len());
    assert!(!adaptive.contains("## Technical details"));
    assert!(adaptive.contains("## Not established"));
    assert!(adaptive.contains("## Severity rationale"));
    assert!(legacy.contains("## Technical details"));
}

/// A complete, honest report passes review; the same report with its
/// evidence removed, its impact inflated with speculative language,
/// and its remediation deleted does not — and the review names each
/// problem with its fix.
#[test]
fn review_distinguishes_a_ready_report_from_an_inflated_one() {
    let assessment = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::IdorBola,
        EvidenceTier::Reproduced,
        "the second account read the first account's record",
        None,
    ));
    let mut finding = Finding::new(
        "eval-review".into(),
        "Cross-account record read".into(),
        VulnerabilityClass::IdorBola,
        "synthetic-target".into(),
    );
    finding.endpoint = Some("https://synthetic.invalid/records/1".into());
    finding.reproduction = Some(ReproductionSteps {
        preconditions: vec!["two synthetic accounts".into()],
        steps: vec![
            "authenticate as account B".into(),
            "request account A's record".into(),
        ],
        expected_behavior: "access denied".into(),
        actual_behavior: "the record was returned".into(),
        success_indicator: "canary value present in the response".into(),
    });
    finding.impact = Some(ImpactDescription {
        confidentiality: Some("one other account's record readable".into()),
        integrity: None,
        availability: None,
        business_impact: None,
        affected_users: None,
        data_sensitivity: Some("internal".into()),
    });
    let analysis = FindingAnalysis::build(&finding, &assessment);

    let mut good = FindingReport::from_finding(
        &finding,
        "fixture",
        assessment.clone(),
        "summary: one account read another account's record",
        "EVD-1: captured exchange pair",
    );
    good.remediation = "enforce the ownership check on the record read path".into();
    good.demonstrated_impact = "the second account read the first account's record".into();
    let review = ReportReview::review_report(&good, &analysis);
    assert_eq!(
        review.readiness,
        alphacode::alphacode_security_core::Readiness::Ready,
        "issues: {:?}",
        review.issues
    );

    let mut bad = good.clone();
    bad.evidence_and_logs = String::new();
    bad.demonstrated_impact = "this could potentially allow reading every record".into();
    bad.remediation = String::new();
    let review = ReportReview::review_report(&bad, &analysis);
    assert_eq!(
        review.readiness,
        alphacode::alphacode_security_core::Readiness::NotReady
    );
    let checks: Vec<&str> = review.issues.iter().map(|i| i.check).collect();
    assert!(checks.contains(&"evidence_linked"), "{checks:?}");
    assert!(checks.contains(&"impact_not_speculative"), "{checks:?}");
    assert!(checks.contains(&"remediation_present"), "{checks:?}");
}

/// A draft that claims more severity than the assessment supports is
/// blocked, with the assessed severity named.
#[test]
fn review_blocks_a_draft_that_inflates_severity() {
    let assessment = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::OpenRedirect,
        EvidenceTier::Reproduced,
        "browser redirected to an attacker-controlled origin",
        None,
    ));
    let finding = Finding::new(
        "eval-draft".into(),
        "Open redirect".into(),
        VulnerabilityClass::OpenRedirect,
        "synthetic-target".into(),
    );
    let analysis = FindingAnalysis::build(&finding, &assessment);
    let review = ReportReview::review_draft(
        "# Open redirect\n\nSeverity: Critical\n\nThe redirect was observed.\n",
        &analysis,
        &assessment,
    );
    assert_eq!(
        review.readiness,
        alphacode::alphacode_security_core::Readiness::NotReady
    );
    assert!(
        review
            .issues
            .iter()
            .any(|i| i.check == "severity_matches_assessment")
    );
}

/// Inconclusive evidence condition: a proof object with no captured
/// exchange is self-inconsistent, the analysis carries the defect, and
/// the review surfaces it instead of letting the report sail through.
#[test]
fn inconclusive_proof_is_surfaced_by_analysis_and_review() {
    let assessment = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::Xss,
        EvidenceTier::Reproduced,
        "script executed in the page",
        None,
    ));
    let mut finding = Finding::new(
        "eval-inconclusive".into(),
        "Reflected script injection".into(),
        VulnerabilityClass::Xss,
        "synthetic-target".into(),
    );
    finding.proof = Some(ProofObject::new("eval-inconclusive"));
    let analysis = FindingAnalysis::build(&finding, &assessment);
    assert!(analysis.evidence.has_proof);
    assert!(
        !analysis.evidence.proof_defects.is_empty(),
        "a proof with no exchange must report defects"
    );

    let report = FindingReport::from_finding(&finding, "fixture", assessment, "s", "EVD-1");
    let review = ReportReview::review_report(&report, &analysis);
    assert!(
        review
            .issues
            .iter()
            .any(|i| i.check == "proof_self_consistent"),
        "{:?}",
        review.issues
    );
}

/// Missing-evidence condition: the analysis of a bare observation
/// names concrete missing evidence rather than a generic caveat.
#[test]
fn missing_evidence_is_named_concretely() {
    let assessment = SeverityAssessment::assess(&assess_input(
        &VulnerabilityClass::SqlInjection,
        EvidenceTier::PatternObserved,
        "",
        None,
    ));
    let finding = Finding::new(
        "eval-missing".into(),
        "Possible injection point".into(),
        VulnerabilityClass::SqlInjection,
        "synthetic-target".into(),
    );
    let analysis = FindingAnalysis::build(&finding, &assessment);
    assert_eq!(
        analysis.impact_standing,
        alphacode::alphacode_security_core::ImpactStanding::NotEstablished
    );
    assert!(
        analysis
            .missing_evidence
            .iter()
            .any(|e| e.contains("reproduction")),
        "{:?}",
        analysis.missing_evidence
    );
    assert!(
        analysis
            .limitations
            .iter()
            .any(|l| l.contains("no structured proof")),
        "{:?}",
        analysis.limitations
    );
}

/// Duplicate condition: a candidate matching a known report in the
/// same run carries a duplicate-risk note in its rationale; severity
/// itself is unchanged by the risk.
#[test]
fn duplicate_risk_is_priced_without_changing_severity() {
    let mut input = assess_input(
        &VulnerabilityClass::IdorBola,
        EvidenceTier::ImpactValidated,
        "another account's record read end to end",
        None,
    );
    input.candidate_title = Some("Cross-account record read".into());
    input.candidate_endpoint = Some("https://synthetic.invalid/records/1".into());
    input.candidate_class = Some("idor_bola".into());
    input.known_reports = vec![
        alphacode::alphacode_security_core::duplicate_risk::KnownReport {
            title: "Cross-account record read".into(),
            endpoint: "https://synthetic.invalid/records/{id}".into(),
            vuln_class: "idor_bola".into(),
            source: "this_run".into(),
        },
    ];
    let assessment = SeverityAssessment::assess(&input);
    assert!(assessment.duplicate_risk.is_some());
    assert!(assessment.rationale.contains("Duplicate risk"));
    assert_eq!(assessment.proposed, Severity::High);
}
