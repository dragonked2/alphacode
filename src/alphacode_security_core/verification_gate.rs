//! Verification gate — the mandatory questions a finding must answer before
//! it can be treated as a confirmed vulnerability.
//!
//! The gate separates four concepts the engine must never conflate:
//! **observation**, **security weakness**, **vulnerability**, and **confirmed
//! impact**. A finding that cannot answer the gate's questions is classified
//! as unverified, inconclusive, informational, or not-a-vulnerability —
//! never as a confirmed finding, and missing answers are never invented.
//!
//! Answers are facts recorded from evidence: the exact request, the exact
//! response or state change, the legitimate control test, the attacker
//! capability demonstrated, and whether the result is attributable to the
//! target or is expected application functionality.

use serde::{Deserialize, Serialize};

use super::confidence::EvidenceConfidence;

/// The concrete answers to the verification questions, as recorded from
/// evidence. Empty strings mean "not established", never "assumed".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRecord {
    /// What security boundary is affected.
    #[serde(default)]
    pub security_boundary: String,
    /// What authorization or security control should exist.
    #[serde(default)]
    pub expected_control: String,
    /// The exact request that demonstrates the weakness.
    #[serde(default)]
    pub demonstrating_request: String,
    /// The response or state change that proves the weakness.
    #[serde(default)]
    pub demonstrating_response: String,
    /// The legitimate control test that was performed.
    #[serde(default)]
    pub control_test: String,
    /// Whether the result can be independently reproduced.
    #[serde(default)]
    pub independently_reproducible: bool,
    /// What an attacker can actually accomplish (demonstrated, not guessed).
    #[serde(default)]
    pub attacker_capability: String,
    /// Whether the result is attributable to the tested target (not a tool
    /// failure, timeout, parser exception, or unrelated environment).
    #[serde(default)]
    pub attributable_to_target: bool,
    /// Whether the behavior is expected application functionality.
    #[serde(default)]
    pub expected_functionality: bool,
    /// The behavior is understood but has no demonstrated security impact.
    #[serde(default)]
    pub informational_only: bool,
    /// A concrete proof artifact (cross-actor object, callback, extracted
    /// data, state change) backs the claimed impact.
    #[serde(default)]
    pub evidence_confirmed_by_artifact: bool,
}

/// The gate's classification of one candidate result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    /// Security impact was demonstrated end to end.
    ConfirmedImpact,
    /// A boundary violation was demonstrated but the security consequence
    /// still needs confirmation.
    Vulnerability,
    /// A security control appears missing or incorrectly implemented; the
    /// violation has not been demonstrated.
    SecurityWeakness,
    /// Required evidence answers are missing.
    Unverified,
    /// The test could not decide: auth barrier, tool failure, environment.
    Inconclusive,
    /// Behavior is understood and has no demonstrated security impact.
    Informational,
    /// The behavior is expected functionality or the claim was disproven.
    NotAVulnerability,
}

impl VerificationOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ConfirmedImpact => "confirmed_impact",
            Self::Vulnerability => "vulnerability",
            Self::SecurityWeakness => "security_weakness",
            Self::Unverified => "unverified",
            Self::Inconclusive => "inconclusive",
            Self::Informational => "informational",
            Self::NotAVulnerability => "not_a_vulnerability",
        }
    }

    /// Map the verification outcome onto the evidence-confidence taxonomy.
    /// Only a demonstrated end-to-end impact is `Confirmed`.
    pub fn confidence(&self) -> EvidenceConfidence {
        match self {
            Self::ConfirmedImpact => EvidenceConfidence::Confirmed,
            Self::Vulnerability | Self::SecurityWeakness => EvidenceConfidence::StrongEvidence,
            Self::Unverified | Self::Inconclusive => EvidenceConfidence::Inconclusive,
            Self::Informational => EvidenceConfidence::Informational,
            Self::NotAVulnerability => EvidenceConfidence::FalsePositive,
        }
    }

    /// Only a confirmed impact is a confirmed vulnerability.
    pub fn is_confirmed(&self) -> bool {
        matches!(self, Self::ConfirmedImpact)
    }
}

/// Evaluate the verification record. Missing answers stay missing.
pub fn evaluate(record: &VerificationRecord) -> VerificationOutcome {
    let has = |value: &str| !value.trim().is_empty();

    // A tool failure, timeout, or other non-target artifact is not a
    // vulnerability and cannot be promoted to a weakness either.
    if !record.attributable_to_target {
        return VerificationOutcome::Inconclusive;
    }
    if record.expected_functionality {
        return VerificationOutcome::NotAVulnerability;
    }
    if record.informational_only && !has(&record.attacker_capability) {
        return VerificationOutcome::Informational;
    }
    if !has(&record.demonstrating_request) || !has(&record.demonstrating_response) {
        return VerificationOutcome::Unverified;
    }
    if !has(&record.security_boundary) || !has(&record.expected_control) {
        return VerificationOutcome::Unverified;
    }
    // The defect is observed, but without a control test or independent
    // reproduction it is a weakness, not a demonstrated violation.
    if !has(&record.control_test) || !record.independently_reproducible {
        return VerificationOutcome::SecurityWeakness;
    }
    if !has(&record.attacker_capability) || !record.evidence_confirmed_by_artifact {
        return VerificationOutcome::Vulnerability;
    }
    VerificationOutcome::ConfirmedImpact
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete_record() -> VerificationRecord {
        VerificationRecord {
            security_boundary: "tenant isolation between account A and account B".into(),
            expected_control: "object-level authorization on GraphQL field billingEmail".into(),
            demonstrating_request: "POST /graphql {\"query\":\"{ order(id: \\\"A-1\\\") { billingEmail } }\"} as account B".into(),
            demonstrating_response: "200 with account A's billingEmail marker".into(),
            control_test: "same query for B's own order returns B's email only; A's object is denied in the REST control".into(),
            independently_reproducible: true,
            attacker_capability: "read another tenant's billing email for any known order id".into(),
            attributable_to_target: true,
            expected_functionality: false,
            informational_only: false,
            evidence_confirmed_by_artifact: true,
        }
    }

    #[test]
    fn complete_evidence_confirms_impact() {
        let outcome = evaluate(&complete_record());
        assert_eq!(outcome, VerificationOutcome::ConfirmedImpact);
        assert!(outcome.is_confirmed());
        assert_eq!(outcome.confidence(), EvidenceConfidence::Confirmed);
    }

    #[test]
    fn missing_control_test_is_only_a_security_weakness() {
        let mut record = complete_record();
        record.control_test.clear();
        let outcome = evaluate(&record);
        assert_eq!(outcome, VerificationOutcome::SecurityWeakness);
        assert!(!outcome.is_confirmed());
        assert_eq!(outcome.confidence(), EvidenceConfidence::StrongEvidence);
    }

    #[test]
    fn unreproducible_result_is_not_confirmed() {
        let mut record = complete_record();
        record.independently_reproducible = false;
        assert_eq!(evaluate(&record), VerificationOutcome::SecurityWeakness);
    }

    #[test]
    fn claimed_capability_without_proof_artifact_is_not_confirmed() {
        let mut record = complete_record();
        record.evidence_confirmed_by_artifact = false;
        let outcome = evaluate(&record);
        assert_eq!(outcome, VerificationOutcome::Vulnerability);
        assert!(!outcome.is_confirmed());
    }

    #[test]
    fn missing_request_or_response_is_unverified() {
        let mut no_request = complete_record();
        no_request.demonstrating_request.clear();
        assert_eq!(evaluate(&no_request), VerificationOutcome::Unverified);

        let mut no_response = complete_record();
        no_response.demonstrating_response.clear();
        assert_eq!(evaluate(&no_response), VerificationOutcome::Unverified);

        let mut no_boundary = complete_record();
        no_boundary.security_boundary.clear();
        assert_eq!(evaluate(&no_boundary), VerificationOutcome::Unverified);
    }

    #[test]
    fn unattributable_result_is_inconclusive_not_a_vulnerability() {
        let mut record = complete_record();
        record.attributable_to_target = false;
        let outcome = evaluate(&record);
        assert_eq!(outcome, VerificationOutcome::Inconclusive);
        assert!(!outcome.is_confirmed());
    }

    #[test]
    fn expected_functionality_is_not_a_vulnerability() {
        let mut record = complete_record();
        record.expected_functionality = true;
        let outcome = evaluate(&record);
        assert_eq!(outcome, VerificationOutcome::NotAVulnerability);
        assert_eq!(outcome.confidence(), EvidenceConfidence::FalsePositive);
    }

    #[test]
    fn understood_behavior_without_impact_is_informational() {
        let mut record = complete_record();
        record.informational_only = true;
        record.attacker_capability.clear();
        let outcome = evaluate(&record);
        assert_eq!(outcome, VerificationOutcome::Informational);
        assert_eq!(outcome.confidence(), EvidenceConfidence::Informational);
    }

    #[test]
    fn record_round_trips_through_json() {
        let record = complete_record();
        let json = serde_json::to_string(&record).unwrap();
        let back: VerificationRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, record);
    }
}
