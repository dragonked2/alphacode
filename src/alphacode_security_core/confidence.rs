//! Evidence confidence taxonomy — the single vocabulary every adjudicator,
//! severity engine, and report renderer uses to say how much the evidence
//! actually establishes.
//!
//! The distinction this module enforces is the one behind most triage
//! rejections: an *observation* or a *weakness* is not a *vulnerability*, and
//! a vulnerability whose impact was not reproduced is not a *confirmed* one.
//! Only [`EvidenceConfidence::Confirmed`] counts as a confirmed
//! vulnerability. Everything else is a lead, a note, or a disproven claim —
//! and none of those may be promoted by severity, priority, or report
//! formatting into the confirmed section.

use serde::{Deserialize, Serialize};

use super::verification_quality::VerificationState;

/// How strongly the recorded evidence supports a security claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceConfidence {
    /// Reproducible security impact was demonstrated (unauthorized access,
    /// modification, disclosure, or another concrete consequence).
    Confirmed,
    /// A specific security weakness was demonstrated, but the security
    /// impact still needs confirmation.
    StrongEvidence,
    /// Evidence is insufficient to decide either way (blocked by
    /// authentication, tool failure, missing prerequisite, ...).
    Inconclusive,
    /// The behavior is understood but has no demonstrated security impact
    /// (standard protocol behavior, configuration note, hardening gap).
    Informational,
    /// The security claim was disproven by a control test or by the
    /// evidence showing the control worked as intended.
    FalsePositive,
}

impl EvidenceConfidence {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::StrongEvidence => "strong_evidence",
            Self::Inconclusive => "inconclusive",
            Self::Informational => "informational",
            Self::FalsePositive => "false_positive",
        }
    }

    /// Whether this confidence level may be reported as a confirmed
    /// vulnerability. `StrongEvidence` is deliberately excluded: it is a
    /// promising lead, not a verified finding.
    pub fn is_confirmed(&self) -> bool {
        matches!(self, Self::Confirmed)
    }

    /// Whether the finding belongs in the confirmed-vulnerability count.
    /// Alias of [`Self::is_confirmed`] with an explicit name for
    /// counting/reporting code.
    pub fn counts_as_vulnerability(&self) -> bool {
        self.is_confirmed()
    }

    /// Map a multidimensional [`VerificationState`] onto the confidence
    /// taxonomy. `Disputed` is inconclusive rather than false-positive:
    /// contradictory evidence is not proof that the claim was disproven.
    pub fn from_verification_state(state: &VerificationState) -> Self {
        match state {
            VerificationState::VerifiedReportable => Self::Confirmed,
            VerificationState::StrongCandidate => Self::StrongEvidence,
            VerificationState::WeakCandidate
            | VerificationState::InsufficientEvidence
            | VerificationState::Disputed
            | VerificationState::AssumptionHeavy => Self::Inconclusive,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_confirmed_counts_as_a_vulnerability() {
        for level in [
            EvidenceConfidence::StrongEvidence,
            EvidenceConfidence::Inconclusive,
            EvidenceConfidence::Informational,
            EvidenceConfidence::FalsePositive,
        ] {
            assert!(!level.is_confirmed(), "{level:?} must not be confirmed");
            assert!(!level.counts_as_vulnerability());
        }
        assert!(EvidenceConfidence::Confirmed.is_confirmed());
        assert!(EvidenceConfidence::Confirmed.counts_as_vulnerability());
    }

    #[test]
    fn verification_state_mapping_never_promotes_disputed_to_disproven_or_confirmed() {
        assert_eq!(
            EvidenceConfidence::from_verification_state(&VerificationState::VerifiedReportable),
            EvidenceConfidence::Confirmed
        );
        assert_eq!(
            EvidenceConfidence::from_verification_state(&VerificationState::StrongCandidate),
            EvidenceConfidence::StrongEvidence
        );
        for state in [
            VerificationState::WeakCandidate,
            VerificationState::InsufficientEvidence,
            VerificationState::Disputed,
            VerificationState::AssumptionHeavy,
        ] {
            assert_eq!(
                EvidenceConfidence::from_verification_state(&state),
                EvidenceConfidence::Inconclusive
            );
        }
    }

    #[test]
    fn round_trips_through_json() {
        let encoded = serde_json::to_string(&EvidenceConfidence::StrongEvidence).unwrap();
        assert_eq!(encoded, "\"strong_evidence\"");
        let decoded: EvidenceConfidence = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, EvidenceConfidence::StrongEvidence);
    }
}
