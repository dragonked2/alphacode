//! Evidence adjudication for SSRF observations.
//!
//! A parameter that accepts a URL is not SSRF. SSRF is demonstrated when the
//! *target server* actually performs the request — proven by a researcher
//! callback from the target's egress carrying a token only the injected URL
//! contained, or by an internal resource's response body returned through
//! the target. A callback that came from the researcher's own browser is
//! client-side behavior and a false positive.
//!
//! Like [`super::graphql_evidence`], the adjudicator consumes observed facts
//! only and returns an [`EvidenceConfidence`].

use serde::{Deserialize, Serialize};

use super::confidence::EvidenceConfidence;

/// Where an out-of-band callback originated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallbackOrigin {
    /// The target server's network egress.
    TargetServer,
    /// The tester's browser or local client (client-side request).
    ClientBrowser,
    /// Origin could not be attributed.
    Unknown,
}

/// The concrete facts captured by one SSRF probe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsrFObservation {
    pub parameter: String,
    /// The application accepted the injected URL (did not reject it).
    pub value_accepted: bool,
    pub callback_received: bool,
    pub callback_origin: CallbackOrigin,
    /// The callback carried a token that only the injected URL contained.
    pub callback_token_matched: bool,
    /// The callback reached researcher infrastructure from the target's
    /// network, not from the tester's machine.
    pub callback_from_target_egress: bool,
    /// Client-side behavior (browser/JS fetching the URL) was ruled out.
    pub client_side_behavior_ruled_out: bool,
    /// The target's own HTTP response contained content fetched from an
    /// internal resource.
    pub internal_response_body: Option<String>,
    pub internal_response_from_target: bool,
}

impl Default for SsrFObservation {
    fn default() -> Self {
        Self {
            parameter: String::new(),
            value_accepted: false,
            callback_received: false,
            callback_origin: CallbackOrigin::Unknown,
            callback_token_matched: false,
            callback_from_target_egress: false,
            client_side_behavior_ruled_out: false,
            internal_response_body: None,
            internal_response_from_target: false,
        }
    }
}

/// The SSRF claim the evidence supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SsrFClaim {
    ServerSideRequestExecution,
    InternalResourceDisclosure,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsrFAssessment {
    pub confidence: EvidenceConfidence,
    pub claim: Option<SsrFClaim>,
    pub demonstrated_impact: Option<String>,
    pub reasoning: String,
    pub missing_evidence: Vec<String>,
}

impl SsrFAssessment {
    fn new(
        confidence: EvidenceConfidence,
        claim: Option<SsrFClaim>,
        reasoning: impl Into<String>,
    ) -> Self {
        Self {
            confidence,
            claim,
            demonstrated_impact: None,
            reasoning: reasoning.into(),
            missing_evidence: Vec::new(),
        }
    }

    fn impact(mut self, impact: impl Into<String>) -> Self {
        self.demonstrated_impact = Some(impact.into());
        self
    }

    fn missing(mut self, evidence: impl Into<String>) -> Self {
        self.missing_evidence.push(evidence.into());
        self
    }

    pub fn is_confirmed(&self) -> bool {
        self.confidence.is_confirmed() && self.claim.is_some()
    }
}

/// Adjudicate one SSRF probe from its observed facts.
pub fn adjudicate(o: &SsrFObservation) -> SsrFAssessment {
    use EvidenceConfidence as C;

    // A callback that the researcher's own browser produced is not SSRF.
    if o.callback_received && o.callback_origin == CallbackOrigin::ClientBrowser {
        return SsrFAssessment::new(
            C::FalsePositive,
            None,
            format!(
                "The callback for parameter \"{}\" originated from the researcher's browser/client. \
                 That is client-side behavior, not a server-side request.",
                o.parameter
            ),
        );
    }

    // An internal resource body returned by the target itself is direct proof.
    if o.internal_response_from_target
        && let Some(body) = &o.internal_response_body
        && !body.trim().is_empty()
    {
        return SsrFAssessment::new(
            C::Confirmed,
            Some(SsrFClaim::InternalResourceDisclosure),
            format!(
                "The target's response for parameter \"{}\" returned content from an internal \
                 resource ({} bytes), proving the server performed the request.",
                o.parameter,
                body.len()
            ),
        )
        .impact(format!(
            "the target server fetched an internal resource via \"{}\" and returned its contents",
            o.parameter
        ));
    }

    if o.callback_received {
        if o.callback_origin == CallbackOrigin::TargetServer
            && o.callback_token_matched
            && o.callback_from_target_egress
            && o.client_side_behavior_ruled_out
        {
            return SsrFAssessment::new(
                C::Confirmed,
                Some(SsrFClaim::ServerSideRequestExecution),
                format!(
                    "A researcher callback carrying the injected token arrived from the target \
                     server's egress for parameter \"{}\", with client-side behavior ruled out. \
                     Server-side request execution is demonstrated.",
                    o.parameter
                ),
            )
            .impact(format!(
                "the target server makes attacker-controlled outbound requests via \"{}\"",
                o.parameter
            ));
        }
        if o.callback_origin == CallbackOrigin::Unknown
            || !o.callback_from_target_egress
            || !o.client_side_behavior_ruled_out
        {
            return SsrFAssessment::new(
                C::StrongEvidence,
                Some(SsrFClaim::ServerSideRequestExecution),
                format!(
                    "A callback was received for parameter \"{}\", but its origin could not be \
                     attributed to the target server (or client-side behavior was not ruled out). \
                     Confirm the request came from the target's egress before reporting.",
                    o.parameter
                ),
            )
            .missing("callback source attribution to the target's server egress and a control ruling out client-side fetches");
        }
        return SsrFAssessment::new(
            C::StrongEvidence,
            Some(SsrFClaim::ServerSideRequestExecution),
            format!(
                "A callback arrived from the target server for parameter \"{}\", but it did not \
                 carry the injected token. Prove causation before reporting.",
                o.parameter
            ),
        )
        .missing("a callback carrying the token that was unique to the injected URL");
    }

    if !o.value_accepted {
        return SsrFAssessment::new(
            C::Informational,
            None,
            format!(
                "The application rejected the URL in parameter \"{}\"; no server-side request \
                 behavior was observed.",
                o.parameter
            ),
        );
    }

    SsrFAssessment::new(
        C::Informational,
        None,
        format!(
            "Parameter \"{}\" accepts a URL, but no server-side callback or internal-response body \
             was observed. Acceptance of a URL is not SSRF.",
            o.parameter
        ),
    )
    .missing("a researcher callback attributable to the target server or an internal resource body in the response")
}

/// The SSRF regression fixture from the Swapcard corpus: a server-side
/// callback confirms the test, while client-side behavior does not.
pub fn server_side_callback_fixture() -> SsrFObservation {
    SsrFObservation {
        parameter: "avatarUrl".into(),
        value_accepted: true,
        callback_received: true,
        callback_origin: CallbackOrigin::TargetServer,
        callback_token_matched: true,
        callback_from_target_egress: true,
        client_side_behavior_ruled_out: true,
        internal_response_body: None,
        internal_response_from_target: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_side_callback_confirmed() {
        let assessment = adjudicate(&server_side_callback_fixture());
        assert_eq!(assessment.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(
            assessment.claim,
            Some(SsrFClaim::ServerSideRequestExecution)
        );
        assert!(assessment.is_confirmed());
    }

    #[test]
    fn client_side_callback_is_a_false_positive() {
        let mut observation = server_side_callback_fixture();
        observation.callback_origin = CallbackOrigin::ClientBrowser;
        let assessment = adjudicate(&observation);
        assert_eq!(assessment.confidence, EvidenceConfidence::FalsePositive);
        assert_eq!(assessment.claim, None);
        assert!(!assessment.is_confirmed());
    }

    #[test]
    fn url_acceptance_alone_is_informational() {
        let observation = SsrFObservation {
            parameter: "avatarUrl".into(),
            value_accepted: true,
            ..Default::default()
        };
        let assessment = adjudicate(&observation);
        assert_eq!(assessment.confidence, EvidenceConfidence::Informational);
        assert_eq!(assessment.claim, None);
    }

    #[test]
    fn unattributed_callback_is_strong_evidence_not_confirmed() {
        let mut observation = server_side_callback_fixture();
        observation.callback_origin = CallbackOrigin::Unknown;
        let assessment = adjudicate(&observation);
        assert_eq!(assessment.confidence, EvidenceConfidence::StrongEvidence);
        assert!(!assessment.is_confirmed());
        assert!(!assessment.missing_evidence.is_empty());
    }

    #[test]
    fn callback_without_matching_token_is_not_confirmed() {
        let mut observation = server_side_callback_fixture();
        observation.callback_token_matched = false;
        let assessment = adjudicate(&observation);
        assert_eq!(assessment.confidence, EvidenceConfidence::StrongEvidence);
        assert!(!assessment.is_confirmed());
    }

    #[test]
    fn internal_resource_body_confirms() {
        let observation = SsrFObservation {
            parameter: "url".into(),
            value_accepted: true,
            internal_response_body: Some("ami-id: i-123456".into()),
            internal_response_from_target: true,
            ..Default::default()
        };
        let assessment = adjudicate(&observation);
        assert_eq!(assessment.confidence, EvidenceConfidence::Confirmed);
        assert_eq!(
            assessment.claim,
            Some(SsrFClaim::InternalResourceDisclosure)
        );
    }

    #[test]
    fn rejected_url_is_informational() {
        let observation = SsrFObservation {
            parameter: "url".into(),
            value_accepted: false,
            ..Default::default()
        };
        let assessment = adjudicate(&observation);
        assert_eq!(assessment.confidence, EvidenceConfidence::Informational);
        assert_eq!(assessment.claim, None);
    }
}
