//! Platform-ready vulnerability submission report renderer.
//!
//! Produces the concise structure expected by Bugcrowd, HackerOne, and
//! YesWeHack: a priority-tagged title, header metadata, and nine sections
//! from Summary through Evidence. The renderer is fail-closed:
//!
//! * a non-confirmed finding cannot be rendered as a submission report;
//! * a P5 priority contradicts a confirmed finding and is rejected;
//! * missing mandatory sections are listed as errors rather than left as an
//!   empty template or filled with invented prose.
//!
//! Every field is supplied by the caller from recorded evidence. Nothing in
//! this module synthesizes HTTP requests, responses, or impact statements;
//! absent proof is reported as absent.

use serde::{Deserialize, Serialize};

use super::bugcrowd::BugcrowdPriority;
use super::confidence::EvidenceConfidence;

/// All facts needed to render one vulnerability submission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionInput {
    pub title: String,
    pub target: String,
    pub affected_endpoint: String,
    pub vulnerability_type: String,
    pub priority: BugcrowdPriority,
    pub confidence: EvidenceConfidence,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_roles: Vec<String>,
    /// Whether an authenticated session is required to exploit the finding.
    pub authentication_required: bool,
    /// Plain-language description of the violated security boundary.
    pub summary: String,
    /// Underlying technical reason. State whether it is confirmed or inferred.
    pub root_cause: String,
    /// True when the root cause was confirmed from evidence (e.g. an error
    /// trace, response behavior), false when inferred from observed effects.
    pub root_cause_confirmed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preconditions: Vec<String>,
    /// Numbered reproduction steps, including exact method, endpoint,
    /// headers, body, and authentication context.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reproduction_steps: Vec<String>,
    pub expected_behavior: String,
    pub actual_behavior: String,
    /// Minimal sanitized working requests/responses. Never fabricate these.
    pub proof_of_concept: String,
    /// What an attacker can actually accomplish, tied to demonstrated evidence.
    pub demonstrated_impact: String,
    /// Why the finding qualifies for its priority, separating theoretical
    /// from demonstrated impact.
    pub severity_justification: String,
    pub remediation: String,
    /// Evidence list: sanitized request/response pairs, screenshots,
    /// timestamps, reproducibility notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

/// Why a submission could not be rendered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmissionError {
    /// The evidence does not justify a confirmed submission.
    Unconfirmed { confidence: EvidenceConfidence },
    /// A P5 (informational) priority contradicts a confirmed submission.
    InformationalPriority,
    /// Mandatory sections or header fields are missing.
    Incomplete(Vec<&'static str>),
}

impl std::fmt::Display for SubmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unconfirmed { confidence } => write!(
                f,
                "cannot render a submission report: evidence confidence is {} (only `confirmed` \
                 evidence may be submitted as a confirmed vulnerability)",
                confidence.as_str()
            ),
            Self::InformationalPriority => write!(
                f,
                "cannot render a confirmed submission with priority P5 (informational); resolve \
                 the confidence/priority contradiction before reporting"
            ),
            Self::Incomplete(items) => write!(
                f,
                "submission report is incomplete; missing or empty: {}",
                items.join(", ")
            ),
        }
    }
}

impl std::error::Error for SubmissionError {}

/// Render the submission report, refusing unconfirmed or incomplete input.
pub fn render_submission(input: &SubmissionInput) -> Result<String, SubmissionError> {
    if !input.confidence.is_confirmed() {
        return Err(SubmissionError::Unconfirmed {
            confidence: input.confidence,
        });
    }
    if !input.priority.is_confirmed_vulnerability() {
        return Err(SubmissionError::InformationalPriority);
    }

    let non_empty = |value: &str| !value.trim().is_empty();
    let mut missing: Vec<&'static str> = Vec::new();
    if !non_empty(&input.title) {
        missing.push("Title");
    }
    if !non_empty(&input.target) {
        missing.push("Target");
    }
    if !non_empty(&input.affected_endpoint) {
        missing.push("Affected Endpoint");
    }
    if !non_empty(&input.vulnerability_type) {
        missing.push("Vulnerability Type");
    }
    if !non_empty(&input.summary) {
        missing.push("1. Summary");
    }
    if !non_empty(&input.root_cause) {
        missing.push("2. Root Cause");
    }
    if !non_empty(&input.expected_behavior) {
        missing.push("4. Expected behavior");
    }
    if !non_empty(&input.actual_behavior) {
        missing.push("4. Actual behavior");
    }
    if input.reproduction_steps.is_empty() {
        missing.push("4. Reproduction Steps");
    }
    if !non_empty(&input.proof_of_concept) {
        missing.push("5. Proof of Concept");
    }
    if !non_empty(&input.demonstrated_impact) {
        missing.push("6. Security Impact");
    }
    if !non_empty(&input.severity_justification) {
        missing.push("7. Severity Justification");
    }
    if !non_empty(&input.remediation) {
        missing.push("8. Remediation");
    }
    if !missing.is_empty() {
        return Err(SubmissionError::Incomplete(missing));
    }

    let mut out = String::new();
    out.push_str(&format!(
        "# [{}] {}\n\n",
        input.priority.as_str(),
        input.title.trim()
    ));

    out.push_str(&format!("**Target:** {}\n", input.target.trim()));
    out.push_str(&format!(
        "**Affected Endpoint:** {}\n",
        input.affected_endpoint.trim()
    ));
    out.push_str(&format!(
        "**Vulnerability Type:** {}\n",
        input.vulnerability_type.trim()
    ));
    out.push_str(&format!(
        "**Priority:** {} — {}\n",
        input.priority.as_str(),
        input.priority.description()
    ));
    out.push_str(&format!("**Confidence:** {}\n", input.confidence.as_str()));
    out.push_str(&format!(
        "**Authentication Required:** {}\n",
        if input.authentication_required {
            "Yes"
        } else {
            "No"
        }
    ));
    let roles = input
        .affected_roles
        .iter()
        .map(|role| role.trim())
        .filter(|role| !role.is_empty())
        .collect::<Vec<_>>();
    out.push_str(&format!(
        "**Affected User Roles:** {}\n\n",
        if roles.is_empty() {
            "not specified".to_string()
        } else {
            roles.join(", ")
        }
    ));

    out.push_str("### 1. Summary\n\n");
    out.push_str(input.summary.trim());
    out.push_str("\n\n");

    out.push_str("### 2. Root Cause\n\n");
    if input.root_cause_confirmed {
        out.push_str(input.root_cause.trim());
    } else {
        out.push_str("_Inferred from observed behavior; implementation details were not directly verified._\n\n");
        out.push_str(input.root_cause.trim());
    }
    out.push_str("\n\n");

    out.push_str("### 3. Preconditions\n\n");
    if input.preconditions.is_empty() {
        out.push_str("- None beyond the stated authentication requirements.\n\n");
    } else {
        for item in &input.preconditions {
            out.push_str(&format!("- {}\n", item.trim()));
        }
        out.push('\n');
    }

    out.push_str("### 4. Reproduction Steps\n\n");
    for (index, step) in input.reproduction_steps.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", index + 1, step.trim()));
    }
    out.push('\n');
    out.push_str(&format!(
        "**Expected behavior:** {}\n\n",
        input.expected_behavior.trim()
    ));
    out.push_str(&format!(
        "**Actual behavior:** {}\n\n",
        input.actual_behavior.trim()
    ));

    out.push_str("### 5. Proof of Concept\n\n");
    out.push_str(input.proof_of_concept.trim());
    out.push_str("\n\n");

    out.push_str("### 6. Security Impact\n\n");
    out.push_str(input.demonstrated_impact.trim());
    out.push_str("\n\n");

    out.push_str("### 7. Severity Justification\n\n");
    out.push_str(input.severity_justification.trim());
    out.push_str("\n\n");

    out.push_str("### 8. Remediation\n\n");
    out.push_str(input.remediation.trim());
    out.push_str("\n\n");

    out.push_str("### 9. Evidence\n\n");
    if input.evidence.is_empty() {
        out.push_str("- No separate evidence artifacts were listed.\n");
    } else {
        for item in &input.evidence {
            out.push_str(&format!("- {}\n", item.trim()));
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_input() -> SubmissionInput {
        SubmissionInput {
            title: "Cross-tenant GraphQL field read on billingEmail".into(),
            target: "api.example.test".into(),
            affected_endpoint: "POST https://api.example.test/graphql".into(),
            vulnerability_type: "IDOR/BOLA (GraphQL field-level authorization)".into(),
            priority: BugcrowdPriority::P2,
            confidence: EvidenceConfidence::Confirmed,
            affected_roles: vec!["authenticated customer".into()],
            authentication_required: true,
            summary: "Account B can read account A's billing email through the order GraphQL \
                      field because field-level authorization only checks authentication."
                .into(),
            root_cause: "The billingEmail resolver checks that a session exists but not that the \
                         session's tenant owns the requested order."
                .into(),
            root_cause_confirmed: false,
            preconditions: vec![
                "A valid session for account B".into(),
                "The order identifier of an account A object".into(),
            ],
            reproduction_steps: vec![
                "Authenticate as account B and obtain the session cookie.".into(),
                "Send POST /graphql with query `{ order(id: \"A-ORDER\") { billingEmail } }`.".into(),
                "Observe account A's billing email marker in the response.".into(),
            ],
            expected_behavior: "The resolver denies access to orders owned by another tenant."
                .into(),
            actual_behavior: "The resolver returns account A's billingEmail value to account B."
                .into(),
            proof_of_concept: "Request:\n```http\nPOST /graphql HTTP/1.1\nHost: api.example.test\n\
                               Cookie: session=B_SESSION\n\n{\"query\":\"{ order(id: \\\"A-ORDER\\\") \
                               { billingEmail } }\"}\n```\nResponse (sanitized):\n```json\n\
                               {\"data\":{\"order\":{\"billingEmail\":\"a***@example.test\"}}}\n```"
                .into(),
            demonstrated_impact: "Any authenticated customer can read the billing email of any \
                                  other tenant's order by supplying its order id."
                .into(),
            severity_justification: "Demonstrated cross-tenant confidentiality impact with low \
                                     privileges; P2 because the impact is scoped to one \
                                     object per request rather than a bulk dump."
                .into(),
            remediation: "Enforce object-level authorization in the billingEmail resolver by \
                          loading the order scoped to the caller's tenant."
                .into(),
            evidence: vec![
                "Sanitized request/response pair captured 2026-12-16T10:15:30Z".into(),
                "Reproduced 3/3 times".into(),
            ],
        }
    }

    #[test]
    fn unconfirmed_finding_is_refused() {
        for confidence in [
            EvidenceConfidence::StrongEvidence,
            EvidenceConfidence::Inconclusive,
            EvidenceConfidence::Informational,
            EvidenceConfidence::FalsePositive,
        ] {
            let mut input = valid_input();
            input.confidence = confidence;
            let err = render_submission(&input).unwrap_err();
            assert!(matches!(err, SubmissionError::Unconfirmed { .. }));
            assert!(err.to_string().contains(confidence.as_str()));
        }
    }

    #[test]
    fn confirmed_with_p5_priority_is_refused_as_contradictory() {
        let mut input = valid_input();
        input.priority = BugcrowdPriority::P5;
        assert_eq!(
            render_submission(&input).unwrap_err(),
            SubmissionError::InformationalPriority
        );
    }

    #[test]
    fn missing_sections_are_listed_not_fabricated() {
        let mut input = valid_input();
        input.demonstrated_impact.clear();
        input.proof_of_concept.clear();
        input.reproduction_steps.clear();
        let err = render_submission(&input).unwrap_err();
        let SubmissionError::Incomplete(items) = err else {
            panic!("expected incomplete error, got {err:?}");
        };
        assert!(items.contains(&"4. Reproduction Steps"));
        assert!(items.contains(&"5. Proof of Concept"));
        assert!(items.contains(&"6. Security Impact"));
    }

    #[test]
    fn valid_input_renders_the_mandatory_structure() {
        let report = render_submission(&valid_input()).unwrap();
        assert!(report.starts_with("# [P2] Cross-tenant GraphQL field read on billingEmail\n"));
        for header in [
            "**Target:** api.example.test",
            "**Affected Endpoint:** POST https://api.example.test/graphql",
            "**Vulnerability Type:**",
            "**Priority:** P2",
            "**Confidence:** confirmed",
            "**Authentication Required:** Yes",
            "**Affected User Roles:** authenticated customer",
        ] {
            assert!(
                report.contains(header),
                "missing header: {header}\n{report}"
            );
        }
        let headings = [
            "### 1. Summary",
            "### 2. Root Cause",
            "### 3. Preconditions",
            "### 4. Reproduction Steps",
            "### 5. Proof of Concept",
            "### 6. Security Impact",
            "### 7. Severity Justification",
            "### 8. Remediation",
            "### 9. Evidence",
        ];
        let mut last = 0;
        for heading in headings {
            let pos = report
                .find(heading)
                .unwrap_or_else(|| panic!("missing section {heading}\n{report}"));
            assert!(pos >= last, "section out of order: {heading}");
            last = pos;
        }
        assert!(report.contains("**Expected behavior:**"));
        assert!(report.contains("**Actual behavior:**"));
        assert!(report.contains("1. Authenticate as account B"));
    }

    #[test]
    fn inferred_root_cause_is_labelled_as_inferred() {
        let report = render_submission(&valid_input()).unwrap();
        assert!(report.contains("_Inferred from observed behavior"));

        let mut confirmed = valid_input();
        confirmed.root_cause_confirmed = true;
        let report = render_submission(&confirmed).unwrap();
        assert!(!report.contains("_Inferred from observed behavior"));
    }

    #[test]
    fn input_round_trips_through_json() {
        let input = valid_input();
        let json = serde_json::to_string(&input).unwrap();
        let back: SubmissionInput = serde_json::from_str(&json).unwrap();
        assert_eq!(back, input);
    }
}
