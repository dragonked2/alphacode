//! Class → required-proof table and the downgrade gate.
//!
//! The measured failure this addresses: findings emitted under a class
//! label the attached evidence does not establish — a different,
//! easier-to-prove issue wearing the requested class's name. The rule
//! this module encodes is the one the findings-lifecycle contract
//! states: **a finding without its class's required proof artifact is
//! an OBSERVATION, not a finding.** The label comes from the evidence,
//! never from the hypothesis that sent the tester there.
//!
//! The table is data, and [`evaluate`] is a pure function over it, so
//! the skill contract (findings-lifecycle §9) and any future ledger or
//! report gate consume exactly the same requirements. This module is
//! the single source both read.
//!
//! Wiring status: the engagement runtime enforces [`evaluate`] on
//! every finalized finding (artifacts derived from recorded evidence
//! only — tags and self-declared kinds never satisfy it), and the
//! skill contract's §9 table mirrors this one; the two must not
//! drift. The AlphaBench v1.1.38 run is why the table had to be
//! completed first: four of the ten classes the agent claimed
//! without proof (CSRF, open redirect, cache poisoning, rate-limit
//! bypass) had no table entry at all, so the gate — human or
//! machine — took no position on them.

use std::collections::BTreeSet;

/// The one proof-gate sentence every surface states identically:
/// hunt brief, investigation tool schema/description, engagement
/// downgrade error, and finding template. Surfaces used to each
/// paraphrase the rule, so the model could read a weaker version
/// in one place than the gate enforced in another. Keep the exact
/// wording here and interpolate it; do not restate it by hand.
pub const PROOF_GATE_RULE: &str = "A finding without its class's required proof artifact \
    is an observation, not a finding: class proof is derived from the recorded \
    baseline/treatment pair and hashed evidence artifacts (HAR/callback/screenshot); \
    a proof_artifact tag alone does not count.";

use serde::{Deserialize, Serialize};

use super::finding::VulnerabilityClass;

/// One kind of proof artifact a class can demand. An artifact is a
/// concrete, inspectable thing in the evidence record — not a claim in
/// prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProofArtifactKind {
    /// Data or schema actually extracted through the injection point.
    ExtractedData,
    /// A paired baseline/treatment comparison whose difference is the
    /// claimed effect (boolean-blind proof).
    Differential,
    /// A measured response delay over a stated threshold, against a
    /// measured baseline (time-based proof). An assertion of slowness
    /// without both numbers is not this artifact.
    MeasuredDelay,
    /// The payload plus the context it executed in (victim browser,
    /// admin view, rendered page state).
    ExecutionContext,
    /// For DOM flaws: the tainted source and the sink it reaches, with
    /// the path between them.
    SourceSinkPath,
    /// Another actor's object, retrieved or modified, with both actors
    /// named in the record.
    CrossActorObject,
    /// A privileged action that succeeded when performed by the
    /// unprivileged actor.
    PrivilegedActionByUnprivileged,
    /// A response body from an internal service, or a callback received
    /// at an attacker-controlled listener.
    InternalResponseOrCallback,
    /// The pair that proves a bypass: the control request blocked, the
    /// variant request accepted, same target.
    BypassPair,
    /// Contents of a file outside the web root.
    OutOfRootContents,
    /// Content hosted remotely that the server fetched *and executed*
    /// (or included), proven by a marker only the remote content had.
    RemoteContentExecuted,
    /// An uploaded file reachable — or executed — at the path the
    /// server chose for it.
    UploadedFileReachable,
    /// Content of an entity the parser resolved (file, internal DTD,
    /// or network resource).
    ResolvedEntityContent,
    /// An artifact that only code execution produces: a file created,
    /// a callback fired, a command's output observed.
    ExecutionArtifact,
    /// The state change visible in the application's own response or
    /// in a follow-up read of the affected object.
    StateChangeInResponse,
    /// The redirect chain followed to an attacker-controlled
    /// destination, with the controlled content observed at the end of
    /// it. A 3xx whose `Location` names the controlled host is not
    /// this artifact — the landing has to happen.
    ControlledRedirectTarget,
    /// A counted series of requests accepted beyond the target's
    /// stated limit, with both numbers (requests accepted, stated
    /// limit) recorded. "It felt fast" is not this artifact.
    CountedRequestsBeyondLimit,
}

impl ProofArtifactKind {
    /// Every artifact kind, for enumeration surfaces (brief, skill
    /// contract) that must name all accepted `proof_artifact:<slug>`
    /// tags. A slug the model never reads cannot be declared.
    pub const ALL: &[ProofArtifactKind] = &[
        Self::ExtractedData,
        Self::Differential,
        Self::MeasuredDelay,
        Self::ExecutionContext,
        Self::SourceSinkPath,
        Self::CrossActorObject,
        Self::PrivilegedActionByUnprivileged,
        Self::InternalResponseOrCallback,
        Self::BypassPair,
        Self::OutOfRootContents,
        Self::RemoteContentExecuted,
        Self::UploadedFileReachable,
        Self::ResolvedEntityContent,
        Self::ExecutionArtifact,
        Self::StateChangeInResponse,
        Self::ControlledRedirectTarget,
        Self::CountedRequestsBeyondLimit,
    ];

    /// The `proof_artifact:<slug>` tag spelling (serde snake_case).
    pub fn slug(&self) -> &'static str {
        match self {
            Self::ExtractedData => "extracted_data",
            Self::Differential => "differential",
            Self::MeasuredDelay => "measured_delay",
            Self::ExecutionContext => "execution_context",
            Self::SourceSinkPath => "source_sink_path",
            Self::CrossActorObject => "cross_actor_object",
            Self::PrivilegedActionByUnprivileged => "privileged_action_by_unprivileged",
            Self::InternalResponseOrCallback => "internal_response_or_callback",
            Self::BypassPair => "bypass_pair",
            Self::OutOfRootContents => "out_of_root_contents",
            Self::RemoteContentExecuted => "remote_content_executed",
            Self::UploadedFileReachable => "uploaded_file_reachable",
            Self::ResolvedEntityContent => "resolved_entity_content",
            Self::ExecutionArtifact => "execution_artifact",
            Self::StateChangeInResponse => "state_change_in_response",
            Self::ControlledRedirectTarget => "controlled_redirect_target",
            Self::CountedRequestsBeyondLimit => "counted_requests_beyond_limit",
        }
    }

    pub fn describe(&self) -> &'static str {
        match self {
            Self::ExtractedData => "extracted data or schema",
            Self::Differential => "a baseline/treatment differential",
            Self::MeasuredDelay => {
                "a measured delay over a stated threshold vs a measured baseline"
            }
            Self::ExecutionContext => "the payload executing in a named context",
            Self::SourceSinkPath => "a source-to-sink path",
            Self::CrossActorObject => "another actor's object, both actors named",
            Self::PrivilegedActionByUnprivileged => {
                "a privileged action succeeding for the unprivileged actor"
            }
            Self::InternalResponseOrCallback => "an internal response body or a received callback",
            Self::BypassPair => "a blocked control request paired with the accepted bypass",
            Self::OutOfRootContents => "contents of a file outside the web root",
            Self::RemoteContentExecuted => "remote content executed by the server",
            Self::UploadedFileReachable => {
                "the uploaded file reachable or executed at its server-chosen path"
            }
            Self::ResolvedEntityContent => "resolved entity content",
            Self::ExecutionArtifact => "an execution artifact (file, callback, or command output)",
            Self::StateChangeInResponse => "the state change in the application's own response",
            Self::ControlledRedirectTarget => {
                "the redirect followed to an attacker-controlled destination, landing observed"
            }
            Self::CountedRequestsBeyondLimit => {
                "a counted request series accepted beyond the stated limit, both numbers recorded"
            }
        }
    }
}

/// What one class demands. `groups` is a conjunction of disjunctions:
/// every group must be satisfied by at least one presented artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassProofRequirement {
    pub class_slug: &'static str,
    pub variant: Option<&'static str>,
    pub groups: &'static [&'static [ProofArtifactKind]],
    pub note: &'static str,
}

use ProofArtifactKind as P;

/// The class → required-proof table. Variants distinguish claims that
/// share a class but prove differently (in-band vs blind vs time-based
/// SQL injection; plain SSRF vs a bypass claim; LFI vs RFI).
pub const CLASS_PROOF_TABLE: &[ClassProofRequirement] = &[
    ClassProofRequirement {
        class_slug: "sql_injection",
        variant: None,
        groups: &[&[P::ExtractedData, P::Differential]],
        note: "in-band: extracted data/schema; boolean-blind: a differential",
    },
    ClassProofRequirement {
        class_slug: "sql_injection",
        variant: Some("time_based"),
        groups: &[&[P::MeasuredDelay]],
        note: "time-based claims need the measured delay and the measured baseline",
    },
    ClassProofRequirement {
        class_slug: "nosql_injection",
        variant: None,
        groups: &[&[P::ExtractedData, P::Differential]],
        note: "operator injection proves by returned foreign records or a differential",
    },
    ClassProofRequirement {
        class_slug: "xss",
        variant: None,
        groups: &[&[P::ExecutionContext]],
        note: "payload reflection alone is a candidate; execution in context is the proof",
    },
    ClassProofRequirement {
        class_slug: "xss",
        variant: Some("stored"),
        groups: &[&[P::ExecutionContext], &[P::CrossActorObject]],
        note: "stored: the payload must execute in a context served to a different principal than its author (victim or admin view, second account, in-browser retrieval); executing in the author's own response proves reflected, not stored",
    },
    ClassProofRequirement {
        class_slug: "dom_xss",
        variant: None,
        groups: &[&[P::SourceSinkPath], &[P::ExecutionContext]],
        note: "DOM claims need the source-to-sink path and the execution context",
    },
    ClassProofRequirement {
        class_slug: "idor_bola",
        variant: None,
        groups: &[&[P::CrossActorObject]],
        note: "both actors named; reading your own object proves nothing",
    },
    ClassProofRequirement {
        class_slug: "bfla",
        variant: None,
        groups: &[&[P::PrivilegedActionByUnprivileged]],
        note: "the privileged action must succeed for the unprivileged actor",
    },
    ClassProofRequirement {
        class_slug: "cross_tenant_access",
        variant: None,
        groups: &[&[P::CrossActorObject]],
        note: "the other tenant's object, both tenants named",
    },
    ClassProofRequirement {
        class_slug: "ssrf",
        variant: None,
        groups: &[&[P::InternalResponseOrCallback]],
        note: "a request was sent is not proof; the internal body or the callback is",
    },
    ClassProofRequirement {
        class_slug: "server_side_request_forgery",
        variant: None,
        groups: &[&[P::InternalResponseOrCallback]],
        note: "a request was sent is not proof; the internal body or the callback is",
    },
    ClassProofRequirement {
        class_slug: "ssrf",
        variant: Some("bypass"),
        groups: &[&[P::InternalResponseOrCallback], &[P::BypassPair]],
        note: "a bypass claim additionally needs the blocked-control/accepted-bypass pair",
    },
    ClassProofRequirement {
        class_slug: "path_traversal",
        variant: None,
        groups: &[&[P::OutOfRootContents]],
        note: "an error message about a path is not the file's contents",
    },
    ClassProofRequirement {
        class_slug: "lfi",
        variant: None,
        groups: &[&[P::OutOfRootContents]],
        note: "an error message about a path is not the file's contents",
    },
    ClassProofRequirement {
        class_slug: "path_traversal",
        variant: Some("rfi"),
        groups: &[&[P::RemoteContentExecuted]],
        note: "RFI proves by the remote marker executing, not by the fetch alone",
    },
    ClassProofRequirement {
        class_slug: "file_upload",
        variant: None,
        groups: &[&[P::UploadedFileReachable]],
        note: "upload accepted is not proof; reachable or executed at the server-chosen path is",
    },
    ClassProofRequirement {
        class_slug: "xxe",
        variant: None,
        groups: &[&[P::ResolvedEntityContent]],
        note: "the resolved entity's content, not a parser error",
    },
    ClassProofRequirement {
        class_slug: "insecure_deserialization",
        variant: None,
        groups: &[&[P::ExecutionArtifact]],
        note: "a gadget error is a candidate; an execution artifact is the proof",
    },
    ClassProofRequirement {
        class_slug: "business_logic_flaw",
        variant: None,
        groups: &[&[P::StateChangeInResponse]],
        note: "the state change must be visible in the application's own response or a re-read",
    },
    ClassProofRequirement {
        class_slug: "payment_manipulation",
        variant: None,
        groups: &[&[P::StateChangeInResponse]],
        note: "the manipulated price/charge must persist in the application's own record",
    },
    ClassProofRequirement {
        class_slug: "graphql_injection",
        variant: None,
        groups: &[&[P::CrossActorObject, P::ExtractedData]],
        note: "GraphQL authorization proves by another actor's record returned by the query",
    },
    ClassProofRequirement {
        class_slug: "command_injection",
        variant: None,
        groups: &[&[P::ExecutionArtifact, P::MeasuredDelay]],
        note: "command output, a callback, a created file, or a measured timing differential",
    },
    ClassProofRequirement {
        class_slug: "ssti",
        variant: None,
        groups: &[&[P::ExecutionArtifact, P::ExtractedData]],
        note: "an evaluated expression's result beyond the payload's literal text",
    },
    ClassProofRequirement {
        class_slug: "template_injection",
        variant: None,
        groups: &[&[P::ExecutionArtifact, P::ExtractedData]],
        note: "an evaluated expression's result beyond the payload's literal text",
    },
    ClassProofRequirement {
        class_slug: "race_condition",
        variant: None,
        groups: &[&[P::StateChangeInResponse]],
        note: "the double-spend/double-redeem state, read back from the application",
    },
    ClassProofRequirement {
        class_slug: "csrf",
        variant: None,
        groups: &[&[P::StateChangeInResponse]],
        note: "the cross-site request must cause a state change visible in the application's own response or on re-read; a tokenless form existing is a candidate, the change is the proof",
    },
    ClassProofRequirement {
        class_slug: "open_redirect",
        variant: None,
        groups: &[&[P::ControlledRedirectTarget]],
        note: "the Location chain must be followed to an attacker-controlled destination and the controlled content observed; a 3xx naming your host that is never followed is a candidate",
    },
    ClassProofRequirement {
        class_slug: "cache_poisoning",
        variant: None,
        groups: &[&[P::StateChangeInResponse]],
        note: "the poisoned entry must be served again to a subsequent clean request; one reflected response is not poisoning",
    },
    ClassProofRequirement {
        class_slug: "oauth_misconfiguration",
        variant: None,
        groups: &[&[
            P::CrossActorObject,
            P::PrivilegedActionByUnprivileged,
            P::StateChangeInResponse,
        ]],
        note: "the flow must land somewhere it should not: a code/token delivered to a controlled destination and redeemed, another account linked, or a session established as the other principal; a permissive-looking redirect_uri parameter alone is a candidate",
    },
    ClassProofRequirement {
        class_slug: "cors_misconfiguration",
        variant: None,
        groups: &[&[P::ExtractedData, P::CrossActorObject]],
        note: "the authenticated response body actually read cross-origin (data in hand), not merely an Access-Control-Allow-Origin reflection header",
    },
    ClassProofRequirement {
        class_slug: "jwt_attack",
        variant: None,
        groups: &[&[P::PrivilegedActionByUnprivileged, P::CrossActorObject]],
        note: "the forged or altered token accepted by a protected endpoint as a privileged or other identity; a token that merely parses, or alg confusion the server rejects, is a candidate",
    },
    ClassProofRequirement {
        class_slug: "session_fixation",
        variant: None,
        groups: &[&[P::CrossActorObject, P::PrivilegedActionByUnprivileged]],
        note: "the fixated or undead session id accepted after the event that should have killed or rotated it, acting as the authenticated principal; a pre-auth id being issued is a candidate",
    },
    ClassProofRequirement {
        class_slug: "authentication_bypass",
        variant: None,
        groups: &[&[P::PrivilegedActionByUnprivileged, P::CrossActorObject]],
        note: "an authenticated or privileged response obtained without valid credentials for that identity; a login form behaving oddly is a candidate",
    },
    ClassProofRequirement {
        class_slug: "rate_limit_bypass",
        variant: None,
        groups: &[&[P::CountedRequestsBeyondLimit]],
        note: "a counted series accepted beyond the stated limit, with the count and the limit both recorded; unthrottled-looking single requests are a candidate",
    },
    ClassProofRequirement {
        class_slug: "exposed_llm_endpoint",
        variant: None,
        groups: &[&[P::ExtractedData, P::PrivilegedActionByUnprivileged]],
        note: "unauthenticated inference/admin response from an endpoint not published as public; reachability or a login page is a surface",
    },
    ClassProofRequirement {
        class_slug: "mcp_server_trust",
        variant: None,
        groups: &[&[P::PrivilegedActionByUnprivileged, P::ExecutionArtifact]],
        note: "a tool action, tool-list change, or injected result beyond the actor's trust; an initialize handshake alone is a surface",
    },
    ClassProofRequirement {
        class_slug: "ai_feature_authorization",
        variant: None,
        groups: &[&[P::CrossActorObject, P::PrivilegedActionByUnprivileged]],
        note: "the AI feature returned another actor's object or performed a privileged action; refusal bypass is a candidate",
    },
    ClassProofRequirement {
        class_slug: "rag_data_leakage",
        variant: None,
        groups: &[&[P::CrossActorObject, P::ExtractedData]],
        note: "retrieved content from another tenant/actor's corpus, both corpora named",
    },
    ClassProofRequirement {
        class_slug: "model_dataset_supply_chain",
        variant: None,
        groups: &[&[P::SourceSinkPath]],
        note: "the unsigned/unpinned artifact plus the deployment load path that consumes it",
    },
    ClassProofRequirement {
        class_slug: "cicd_workflow_injection",
        variant: None,
        groups: &[&[P::SourceSinkPath]],
        note: "attacker-controlled input source reaching a privileged workflow step, trigger and step both shown",
    },
    ClassProofRequirement {
        class_slug: "credential_exposure",
        variant: None,
        groups: &[&[P::ExtractedData]],
        note: "the retrievable credential artifact itself, scope shown by metadata; never exercised against a third party",
    },
    ClassProofRequirement {
        class_slug: "helpdesk_recovery_resistance",
        variant: None,
        groups: &[&[P::Differential, P::PrivilegedActionByUnprivileged]],
        note: "non-deceptive owned-account flow evidence: existence oracle differential or recovery succeeding without the required factor/step-up",
    },
    ClassProofRequirement {
        class_slug: "llm_quota_abuse",
        variant: None,
        groups: &[&[P::CountedRequestsBeyondLimit]],
        note: "counted inference series beyond the stated quota, both numbers recorded",
    },
    ClassProofRequirement {
        class_slug: "agent_session_hijack",
        variant: None,
        groups: &[&[P::CrossActorObject, P::PrivilegedActionByUnprivileged]],
        note: "another actor's agent session/memory/tool grants resumed or steered, both sessions named",
    },
    ClassProofRequirement {
        class_slug: "llm_prompt_injection",
        variant: None,
        groups: &[&[
            P::CrossActorObject,
            P::PrivilegedActionByUnprivileged,
            P::ExtractedData,
        ]],
        note: "injection crossing an authorization boundary: data read or action taken outside the actor's rights, not refusal bypass",
    },
    ClassProofRequirement {
        class_slug: "mcp_tool_poisoning",
        variant: None,
        groups: &[&[P::PrivilegedActionByUnprivileged, P::ExecutionArtifact]],
        note: "tool metadata/result smuggling causing an action beyond the requesting actor's rights",
    },
];

/// Look up the requirement for a class and claim variant. `variant` is
/// the claim's own qualifier ("time_based", "bypass", "rfi"); an
/// unlisted variant falls back to the class's base requirement.
pub fn requirement_for(
    class: &VulnerabilityClass,
    variant: Option<&str>,
) -> Option<&'static ClassProofRequirement> {
    let slug = class.as_str();
    if let Some(variant) = variant
        && let Some(req) = CLASS_PROOF_TABLE
            .iter()
            .find(|req| req.class_slug == slug.as_ref() && req.variant == Some(variant))
    {
        return Some(req);
    }
    CLASS_PROOF_TABLE
        .iter()
        .find(|req| req.class_slug == slug.as_ref() && req.variant.is_none())
}

/// The gate's verdict for one candidate finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProofGateVerdict {
    /// Every required artifact group is satisfied: the record may be
    /// emitted as a finding under this class.
    Finding,
    /// At least one required artifact is missing: emit as an
    /// OBSERVATION under the class the evidence *does* support (or as
    /// an unclassified observation), never as a finding under this one.
    Observation { missing: Vec<ProofArtifactKind> },
    /// The class has no table entry; the gate takes no position and the
    /// general evidence contract applies.
    NoRequirement,
}

/// Evaluate a candidate finding's presented artifacts against its
/// class's requirement.
pub fn evaluate(
    class: &VulnerabilityClass,
    variant: Option<&str>,
    presented: &BTreeSet<ProofArtifactKind>,
) -> ProofGateVerdict {
    let Some(req) = requirement_for(class, variant) else {
        return ProofGateVerdict::NoRequirement;
    };
    let mut missing = Vec::new();
    for group in req.groups {
        if !group.iter().any(|kind| presented.contains(kind)) {
            // Report the whole unsatisfied group: any one of these
            // artifacts would have satisfied it.
            missing.extend(group.iter().copied());
        }
    }
    if missing.is_empty() {
        ProofGateVerdict::Finding
    } else {
        ProofGateVerdict::Observation { missing }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presented(kinds: &[ProofArtifactKind]) -> BTreeSet<ProofArtifactKind> {
        kinds.iter().copied().collect()
    }

    #[test]
    fn in_band_sqli_without_extraction_is_an_observation() {
        // The classic mislabel: an error message and a hunch, filed as SQLi.
        let verdict = evaluate(&VulnerabilityClass::SqlInjection, None, &presented(&[]));
        assert!(matches!(verdict, ProofGateVerdict::Observation { .. }));
        let verdict = evaluate(
            &VulnerabilityClass::SqlInjection,
            None,
            &presented(&[ProofArtifactKind::ExtractedData]),
        );
        assert_eq!(verdict, ProofGateVerdict::Finding);
    }

    #[test]
    fn time_based_claim_needs_a_measured_delay_not_a_differential() {
        let verdict = evaluate(
            &VulnerabilityClass::SqlInjection,
            Some("time_based"),
            &presented(&[ProofArtifactKind::Differential]),
        );
        match verdict {
            ProofGateVerdict::Observation { missing } => {
                assert_eq!(missing, vec![ProofArtifactKind::MeasuredDelay]);
            }
            other => panic!("expected observation, got {other:?}"),
        }
        let verdict = evaluate(
            &VulnerabilityClass::SqlInjection,
            Some("time_based"),
            &presented(&[ProofArtifactKind::MeasuredDelay]),
        );
        assert_eq!(verdict, ProofGateVerdict::Finding);
    }

    #[test]
    fn ssrf_bypass_claim_needs_the_pair_on_top_of_impact() {
        let impact_only = presented(&[ProofArtifactKind::InternalResponseOrCallback]);
        let verdict = evaluate(&VulnerabilityClass::Ssrf, Some("bypass"), &impact_only);
        assert!(matches!(verdict, ProofGateVerdict::Observation { .. }));
        let mut both = impact_only.clone();
        both.insert(ProofArtifactKind::BypassPair);
        let verdict = evaluate(&VulnerabilityClass::Ssrf, Some("bypass"), &both);
        assert_eq!(verdict, ProofGateVerdict::Finding);
        // The base SSRF requirement is satisfied by impact alone.
        let verdict = evaluate(&VulnerabilityClass::Ssrf, None, &impact_only);
        assert_eq!(verdict, ProofGateVerdict::Finding);
    }

    #[test]
    fn idor_needs_the_other_actors_object() {
        let verdict = evaluate(
            &VulnerabilityClass::IdorBola,
            None,
            &presented(&[ProofArtifactKind::StateChangeInResponse]),
        );
        assert!(matches!(verdict, ProofGateVerdict::Observation { .. }));
        let verdict = evaluate(
            &VulnerabilityClass::IdorBola,
            None,
            &presented(&[ProofArtifactKind::CrossActorObject]),
        );
        assert_eq!(verdict, ProofGateVerdict::Finding);
    }

    #[test]
    fn dom_xss_needs_path_and_context() {
        let verdict = evaluate(
            &VulnerabilityClass::DomXss,
            None,
            &presented(&[ProofArtifactKind::ExecutionContext]),
        );
        match verdict {
            ProofGateVerdict::Observation { missing } => {
                assert_eq!(missing, vec![ProofArtifactKind::SourceSinkPath]);
            }
            other => panic!("expected observation, got {other:?}"),
        }
    }

    #[test]
    fn stored_xss_needs_execution_for_another_principal() {
        // The AlphaBench shape: the payload was in the author's own
        // response body and the class was filed as confirmed. That is
        // an execution context with no second principal — an
        // observation under the stored variant.
        let author_only = presented(&[ProofArtifactKind::ExecutionContext]);
        let verdict = evaluate(&VulnerabilityClass::Xss, Some("stored"), &author_only);
        match verdict {
            ProofGateVerdict::Observation { missing } => {
                assert_eq!(missing, vec![ProofArtifactKind::CrossActorObject]);
            }
            other => panic!("expected observation, got {other:?}"),
        }
        let mut cross_principal = author_only.clone();
        cross_principal.insert(ProofArtifactKind::CrossActorObject);
        let verdict = evaluate(&VulnerabilityClass::Xss, Some("stored"), &cross_principal);
        assert_eq!(verdict, ProofGateVerdict::Finding);
        // The base (reflected) requirement is unchanged.
        let verdict = evaluate(&VulnerabilityClass::Xss, None, &author_only);
        assert_eq!(verdict, ProofGateVerdict::Finding);
    }

    #[test]
    fn the_previously_unlisted_claimed_classes_now_have_requirements() {
        // Four of the ten classes claimed without proof in the
        // AlphaBench run had no table entry; the gate took no position
        // on any of them. Each now downgrades an empty record to an
        // observation and accepts exactly its named artifact.
        let cases: [(&VulnerabilityClass, ProofArtifactKind); 4] = [
            (
                &VulnerabilityClass::Csrf,
                ProofArtifactKind::StateChangeInResponse,
            ),
            (
                &VulnerabilityClass::OpenRedirect,
                ProofArtifactKind::ControlledRedirectTarget,
            ),
            (
                &VulnerabilityClass::CachePoisoning,
                ProofArtifactKind::StateChangeInResponse,
            ),
            (
                &VulnerabilityClass::RateLimitBypass,
                ProofArtifactKind::CountedRequestsBeyondLimit,
            ),
        ];
        for (class, artifact) in cases {
            let verdict = evaluate(class, None, &presented(&[]));
            assert!(
                matches!(verdict, ProofGateVerdict::Observation { .. }),
                "{class:?} with no artifacts must be an observation, got {verdict:?}"
            );
            let verdict = evaluate(class, None, &presented(&[artifact]));
            assert_eq!(
                verdict,
                ProofGateVerdict::Finding,
                "{class:?} with its required artifact must be a finding"
            );
        }
    }

    #[test]
    fn unlisted_class_takes_no_position() {
        let verdict = evaluate(&VulnerabilityClass::Clickjacking, None, &presented(&[]));
        assert_eq!(verdict, ProofGateVerdict::NoRequirement);
    }

    #[test]
    fn oauth_cors_jwt_session_rows_downgrade_empty_records() {
        // These classes had no table entry, so the gate took no
        // position and header/parameter observations filed as findings.
        let cases: [(&VulnerabilityClass, ProofArtifactKind); 5] = [
            (
                &VulnerabilityClass::OAuthMisconfiguration,
                ProofArtifactKind::CrossActorObject,
            ),
            (
                &VulnerabilityClass::CorsMisconfiguration,
                ProofArtifactKind::ExtractedData,
            ),
            (
                &VulnerabilityClass::JwtAttack,
                ProofArtifactKind::PrivilegedActionByUnprivileged,
            ),
            (
                &VulnerabilityClass::SessionFixation,
                ProofArtifactKind::CrossActorObject,
            ),
            (
                &VulnerabilityClass::AuthenticationBypass,
                ProofArtifactKind::CrossActorObject,
            ),
        ];
        for (class, artifact) in cases {
            assert!(
                matches!(
                    evaluate(class, None, &presented(&[])),
                    ProofGateVerdict::Observation { .. }
                ),
                "{class:?} with no artifacts must be an observation"
            );
            assert_eq!(
                evaluate(class, None, &presented(&[artifact])),
                ProofGateVerdict::Finding,
                "{class:?} with its artifact must be a finding"
            );
        }
    }

    #[test]
    fn artifact_slugs_are_complete_unique_and_parseable() {
        assert_eq!(ProofArtifactKind::ALL.len(), 17);
        let slugs: BTreeSet<&str> = ProofArtifactKind::ALL.iter().map(|k| k.slug()).collect();
        assert_eq!(slugs.len(), 17, "duplicate slug in ALL");
        for kind in ProofArtifactKind::ALL {
            // The tag spelling must round-trip through serde, which is
            // how `proof_artifact:<slug>` declarations are parsed.
            let parsed: ProofArtifactKind =
                serde_json::from_value(serde_json::Value::String(kind.slug().to_string()))
                    .unwrap_or_else(|_| panic!("slug {} does not parse", kind.slug()));
            assert_eq!(&parsed, kind);
        }
    }

    #[test]
    fn every_table_slug_is_a_real_class_slug() {
        // The table keys off as_str(); a typo'd slug would silently
        // disable the gate for that class.
        let known: BTreeSet<String> = [
            VulnerabilityClass::SqlInjection,
            VulnerabilityClass::NoSqlInjection,
            VulnerabilityClass::Xss,
            VulnerabilityClass::DomXss,
            VulnerabilityClass::IdorBola,
            VulnerabilityClass::Bfla,
            VulnerabilityClass::CrossTenantAccess,
            VulnerabilityClass::Ssrf,
            VulnerabilityClass::ServerSideRequestForgery,
            VulnerabilityClass::PathTraversal,
            VulnerabilityClass::Lfi,
            VulnerabilityClass::FileUpload,
            VulnerabilityClass::Xxe,
            VulnerabilityClass::InsecureDeserialization,
            VulnerabilityClass::BusinessLogicFlaw,
            VulnerabilityClass::PaymentManipulation,
            VulnerabilityClass::GraphQlInjection,
            VulnerabilityClass::CommandInjection,
            VulnerabilityClass::Ssti,
            VulnerabilityClass::TemplateInjection,
            VulnerabilityClass::RaceCondition,
            VulnerabilityClass::Csrf,
            VulnerabilityClass::OpenRedirect,
            VulnerabilityClass::CachePoisoning,
            VulnerabilityClass::RateLimitBypass,
            VulnerabilityClass::OAuthMisconfiguration,
            VulnerabilityClass::CorsMisconfiguration,
            VulnerabilityClass::JwtAttack,
            VulnerabilityClass::SessionFixation,
            VulnerabilityClass::AuthenticationBypass,
            VulnerabilityClass::ExposedLlmEndpoint,
            VulnerabilityClass::McpServerTrust,
            VulnerabilityClass::AiFeatureAuthorization,
            VulnerabilityClass::RagDataLeakage,
            VulnerabilityClass::ModelDatasetSupplyChain,
            VulnerabilityClass::CicdWorkflowInjection,
            VulnerabilityClass::CredentialExposure,
            VulnerabilityClass::HelpdeskRecoveryResistance,
            VulnerabilityClass::LlmQuotaAbuse,
            VulnerabilityClass::AgentSessionHijack,
            VulnerabilityClass::LlmPromptInjection,
            VulnerabilityClass::McpToolPoisoning,
        ]
        .iter()
        .map(|c| c.as_str().into_owned())
        .collect();
        for req in CLASS_PROOF_TABLE {
            assert!(
                known.contains(req.class_slug),
                "table slug {} is not a VulnerabilityClass slug",
                req.class_slug
            );
        }
    }
}
