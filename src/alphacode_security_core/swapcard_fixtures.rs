//! Regression fixtures reproducing the Swapcard GraphQL assessment mistakes.
//!
//! Nine fixtures with explicitly defined expected outcomes. The first six
//! (introspection schema, 401 deep query, field suggestions, harmless batch,
//! APQ `PersistedQueryNotFound`, authentication-blocked data queries) must
//! never automatically produce confirmed security vulnerabilities. The
//! authorization fixtures confirm only when unauthorized access or
//! modification is actually demonstrated. The SSRF fixture distinguishes a
//! server-side callback (confirmed) from client-side behavior (false
//! positive).
//!
//! These fixtures are data plus a pure evaluator, so both the unit tests and
//! any future benchmark can consume the exact same expectations.

use serde::{Deserialize, Serialize};

use super::confidence::EvidenceConfidence;
use super::graphql_evidence::{
    BatchObservation, DataAccessObservation, DepthObservation, FieldAuthorizationObservation,
    GraphQlProbe, IntrospectionObservation, MutationAuthorizationObservation,
    SuggestionObservation, adjudicate as adjudicate_graphql, swapcard_fixtures,
};
use super::ssrf_evidence::{
    SsrFObservation, adjudicate as adjudicate_ssrf, server_side_callback_fixture,
};
use super::verification_gate::{
    VerificationOutcome, VerificationRecord, evaluate as evaluate_verification,
};

/// Input to one regression fixture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "surface", rename_all = "snake_case")]
pub enum FixtureInput {
    GraphQl(GraphQlProbe),
    Ssrf(SsrFObservation),
    Verification(Box<VerificationRecord>),
}

/// What a fixture's evidence is expected to produce.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedOutcome {
    pub confidence: EvidenceConfidence,
    /// Whether a confirmed vulnerability is permitted by this fixture.
    pub allows_confirmed: bool,
    /// The expected claim label, when one should exist.
    pub claim: Option<String>,
}

/// One regression fixture with an explicit expected outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionFixture {
    pub name: String,
    pub input: FixtureInput,
    pub expected: ExpectedOutcome,
}

/// The result of evaluating a fixture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionOutcome {
    pub confidence: EvidenceConfidence,
    pub confirmed: bool,
    pub claim: Option<String>,
    pub reasoning: String,
    pub missing_evidence: Vec<String>,
}

/// Evaluate one fixture using the same adjudicators production code uses.
pub fn evaluate_fixture(fixture: &RegressionFixture) -> RegressionOutcome {
    match &fixture.input {
        FixtureInput::GraphQl(probe) => {
            let a = adjudicate_graphql(probe);
            RegressionOutcome {
                confidence: a.confidence,
                confirmed: a.is_confirmed(),
                claim: a.claim.map(|c| format!("{c:?}")),
                reasoning: a.reasoning,
                missing_evidence: a.missing_evidence,
            }
        }
        FixtureInput::Ssrf(observation) => {
            let a = adjudicate_ssrf(observation);
            RegressionOutcome {
                confidence: a.confidence,
                confirmed: a.is_confirmed(),
                claim: a.claim.map(|c| format!("{c:?}")),
                reasoning: a.reasoning,
                missing_evidence: a.missing_evidence,
            }
        }
        FixtureInput::Verification(record) => {
            let outcome = evaluate_verification(record);
            let claim = match outcome {
                VerificationOutcome::ConfirmedImpact => Some("ConfirmedImpact".to_string()),
                VerificationOutcome::Vulnerability => Some("Vulnerability".to_string()),
                VerificationOutcome::SecurityWeakness => Some("SecurityWeakness".to_string()),
                _ => None,
            };
            let mut missing = Vec::new();
            let mut note_missing = |text: &str, value: &str| {
                if value.trim().is_empty() {
                    missing.push(text.to_string());
                }
            };
            note_missing("security boundary", &record.security_boundary);
            note_missing("expected control", &record.expected_control);
            note_missing("demonstrating request", &record.demonstrating_request);
            note_missing("demonstrating response", &record.demonstrating_response);
            note_missing("control test", &record.control_test);
            note_missing("attacker capability", &record.attacker_capability);
            if !record.independently_reproducible {
                missing.push("independent reproduction".to_string());
            }
            if !record.evidence_confirmed_by_artifact {
                missing.push("concrete proof artifact".to_string());
            }
            RegressionOutcome {
                confidence: outcome.confidence(),
                confirmed: outcome.is_confirmed(),
                claim,
                reasoning: format!("verification gate outcome: {}", outcome.as_str()),
                missing_evidence: missing,
            }
        }
    }
}

/// The full nine-fixture Swapcard regression corpus.
pub fn regression_corpus() -> Vec<RegressionFixture> {
    let mut fixtures: Vec<RegressionFixture> = swapcard_fixtures()
        .into_iter()
        .map(|fixture| RegressionFixture {
            name: fixture.name.to_string(),
            input: FixtureInput::GraphQl(fixture.probe),
            expected: ExpectedOutcome {
                confidence: fixture.expected_confidence,
                allows_confirmed: fixture.allows_confirmed,
                claim: fixture.expected_claim.map(|c| format!("{c:?}")),
            },
        })
        .collect();

    // Fixture 9: the server-side callback confirms an authorized SSRF test.
    fixtures.push(RegressionFixture {
        name: "server_side_callback_confirms_authorized_ssrf_test".to_string(),
        input: FixtureInput::Ssrf(server_side_callback_fixture()),
        expected: ExpectedOutcome {
            confidence: EvidenceConfidence::Confirmed,
            allows_confirmed: true,
            claim: Some("ServerSideRequestExecution".to_string()),
        },
    });

    fixtures
}

/// Whether a fixture is one of the first six that must never confirm.
pub fn is_non_confirming_fixture(name: &str) -> bool {
    matches!(
        name,
        "introspection_returns_full_schema"
            | "deep_query_returns_401"
            | "graphql_returns_field_suggestions"
            | "ten_harmless_batch_operations_return_200"
            | "apq_registration_returns_persisted_query_not_found"
            | "data_queries_blocked_by_authentication"
    )
}

fn trap(name: &str, input: FixtureInput, confidence: EvidenceConfidence) -> RegressionFixture {
    RegressionFixture {
        name: name.to_string(),
        input,
        expected: ExpectedOutcome {
            confidence,
            allows_confirmed: false,
            claim: None,
        },
    }
}

/// The ten false-positive traps from the false-positive-prevention contract.
/// Every fixture must be adjudicated as a non-confirmed result; the
/// representative probe for each incorrect conclusion never confirms.
pub fn false_positive_corpus() -> Vec<RegressionFixture> {
    use EvidenceConfidence as C;
    vec![
        trap(
            "http_200_does_not_mean_vulnerability",
            FixtureInput::GraphQl(GraphQlProbe::Batch(BatchObservation {
                operations_submitted: 10,
                operations_executed: 10,
                operations_denied: 0,
                single_request_rate_limited: false,
                batch_rate_limited: false,
                stated_limit: Some(10),
                unauthorized_operation_executed: false,
            })),
            C::Informational,
        ),
        trap(
            "http_401_deep_query_does_not_prove_no_depth_limit",
            FixtureInput::GraphQl(GraphQlProbe::Depth(DepthObservation {
                requested_depth: 25,
                http_status: 401,
                request_parsed: true,
                validation_rejected: false,
                authentication_rejected: true,
                resolvers_executed: false,
                complexity_rejected: false,
                measured_impact: None,
            })),
            C::Inconclusive,
        ),
        trap(
            "introspection_enabled_is_not_information_disclosure",
            FixtureInput::GraphQl(GraphQlProbe::Introspection(IntrospectionObservation {
                http_status: 200,
                schema_returned: true,
                sensitive_schema_items: vec!["AdminAuditLog".into(), "internalToken".into()],
                privileged_operations_executed: false,
                authentication_required: false,
            })),
            C::Informational,
        ),
        trap(
            "field_suggestion_is_standard_graphql_behavior",
            FixtureInput::GraphQl(GraphQlProbe::FieldSuggestion(SuggestionObservation {
                input: "user { emial }".into(),
                suggestions: vec!["email".into()],
                derived_from_tester_input: false,
                reveals_value: false,
                confidential_value_observed: false,
            })),
            C::Informational,
        ),
        trap(
            "batch_accepted_is_not_rate_limit_bypass",
            FixtureInput::GraphQl(GraphQlProbe::Batch(BatchObservation {
                operations_submitted: 10,
                operations_executed: 10,
                operations_denied: 0,
                single_request_rate_limited: true,
                batch_rate_limited: false,
                stated_limit: None,
                unauthorized_operation_executed: false,
            })),
            C::Inconclusive,
        ),
        trap(
            "url_parameter_accepting_url_is_not_ssrf",
            FixtureInput::Ssrf(SsrFObservation {
                parameter: "avatarUrl".into(),
                value_accepted: true,
                ..Default::default()
            }),
            C::Informational,
        ),
        trap(
            "object_id_accepted_is_not_idor",
            FixtureInput::GraphQl(GraphQlProbe::FieldAuthorization(
                FieldAuthorizationObservation {
                    field: "billingEmail".into(),
                    owner_actor: "account-a@example.test".into(),
                    reader_actor: "account-b@example.test".into(),
                    same_tenant: true,
                    owner_value: "owner-only-marker".into(),
                    reader_response_contains_owner_value: false,
                    reader_is_owner: false,
                    control_denied_for_reader: false,
                },
            )),
            C::Inconclusive,
        ),
        trap(
            "mutation_exists_is_not_privilege_escalation",
            FixtureInput::GraphQl(GraphQlProbe::MutationAuthorization(
                MutationAuthorizationObservation {
                    mutation: "promoteToAdmin".into(),
                    actor_role: "viewer".into(),
                    required_role: "admin".into(),
                    mutation_succeeded: false,
                    state_changed_and_reread: false,
                    actor_is_privileged: false,
                    control_denied_for_actor: true,
                },
            )),
            C::FalsePositive,
        ),
        trap(
            "sql_error_message_is_not_sql_injection",
            FixtureInput::Verification(Box::new(VerificationRecord {
                security_boundary: "search input must not alter database queries".into(),
                expected_control: "parameterized queries".into(),
                demonstrating_request: "GET /search?q=' HTTP/1.1".into(),
                demonstrating_response: "HTTP 500: SQL syntax error near \"'\"".into(),
                control_test: String::new(),
                independently_reproducible: false,
                attacker_capability: String::new(),
                attributable_to_target: true,
                expected_functionality: false,
                informational_only: false,
                evidence_confirmed_by_artifact: false,
            })),
            C::StrongEvidence,
        ),
        trap(
            "publicly_accessible_endpoint_is_not_authentication_bypass",
            FixtureInput::GraphQl(GraphQlProbe::DataAccess(DataAccessObservation {
                http_status: 200,
                authenticated: false,
                query_executed: true,
                owner_actor: "victim@example.test".into(),
                reader_actor: "anonymous".into(),
                marker: "victim-private-marker".into(),
                marker_observed_in_response: false,
                authentication_required: false,
            })),
            C::Informational,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_security_core::bugcrowd::{BugcrowdPriority, PriorityInput, classify};

    #[test]
    fn corpus_contains_all_nine_fixtures() {
        let corpus = regression_corpus();
        assert_eq!(corpus.len(), 9, "expected the nine Swapcard fixtures");
        assert_eq!(
            corpus
                .iter()
                .filter(|f| is_non_confirming_fixture(&f.name))
                .count(),
            6
        );
    }

    #[test]
    fn every_fixture_meets_its_explicit_expected_outcome() {
        for fixture in regression_corpus() {
            let outcome = evaluate_fixture(&fixture);
            assert_eq!(
                outcome.confidence, fixture.expected.confidence,
                "fixture {} expected {:?}, got {:?}: {}",
                fixture.name, fixture.expected.confidence, outcome.confidence, outcome.reasoning
            );
            assert_eq!(
                outcome.claim, fixture.expected.claim,
                "fixture {} claim mismatch",
                fixture.name
            );
            if !fixture.expected.allows_confirmed {
                assert!(
                    !outcome.confirmed,
                    "fixture {} must not produce a confirmed vulnerability",
                    fixture.name
                );
                assert_ne!(outcome.confidence, EvidenceConfidence::Confirmed);
            }
        }
    }

    #[test]
    fn first_six_fixtures_never_produce_confirmed_vulnerabilities() {
        for fixture in regression_corpus()
            .into_iter()
            .filter(|f| is_non_confirming_fixture(&f.name))
        {
            let outcome = evaluate_fixture(&fixture);
            assert!(
                !outcome.confirmed,
                "{} confirmed unexpectedly",
                fixture.name
            );
            let priority = classify(&PriorityInput {
                evidence_confidence: outcome.confidence,
                vulnerability_class: Some("graphql".into()),
                ..Default::default()
            });
            assert_eq!(priority.priority, BugcrowdPriority::P5, "{}", fixture.name);
            assert!(!priority.confirmed_vulnerability);
        }
    }

    #[test]
    fn authorization_fixtures_confirm_only_on_demonstrated_violation() {
        // Denied/controlled permission checks are false positives.
        let enforced = regression_corpus()
            .into_iter()
            .find(|f| f.name == "two_authorized_accounts_different_permissions_enforced")
            .unwrap();
        assert_eq!(
            evaluate_fixture(&enforced).confidence,
            EvidenceConfidence::FalsePositive
        );

        let denied_mutation = regression_corpus()
            .into_iter()
            .find(|f| f.name == "low_privileged_account_attempts_unauthorized_mutation_denied")
            .unwrap();
        assert_eq!(
            evaluate_fixture(&denied_mutation).confidence,
            EvidenceConfidence::FalsePositive
        );

        // With the owner's marker actually returned, the same probe confirms.
        let leak = GraphQlProbe::FieldAuthorization(
            super::super::graphql_evidence::FieldAuthorizationObservation {
                field: "billingEmail".into(),
                owner_actor: "account-a@example.test".into(),
                reader_actor: "account-b@example.test".into(),
                same_tenant: false,
                owner_value: "owner-only-marker".into(),
                reader_response_contains_owner_value: true,
                reader_is_owner: false,
                control_denied_for_reader: false,
            },
        );
        let assessment = adjudicate_graphql(&leak);
        assert_eq!(assessment.confidence, EvidenceConfidence::Confirmed);

        // With the state change re-read, the same unauthorized mutation confirms.
        let mutation = GraphQlProbe::MutationAuthorization(
            super::super::graphql_evidence::MutationAuthorizationObservation {
                mutation: "promoteToAdmin".into(),
                actor_role: "viewer".into(),
                required_role: "admin".into(),
                mutation_succeeded: true,
                state_changed_and_reread: true,
                actor_is_privileged: false,
                control_denied_for_actor: false,
            },
        );
        let assessment = adjudicate_graphql(&mutation);
        assert_eq!(assessment.confidence, EvidenceConfidence::Confirmed);
    }

    #[test]
    fn ssrf_fixture_distinguishes_server_side_from_client_side() {
        let server = regression_corpus()
            .into_iter()
            .find(|f| f.name == "server_side_callback_confirms_authorized_ssrf_test")
            .unwrap();
        let outcome = evaluate_fixture(&server);
        assert!(outcome.confirmed);
        assert_eq!(outcome.confidence, EvidenceConfidence::Confirmed);

        let mut client_side = server_side_callback_fixture();
        client_side.callback_origin = super::super::ssrf_evidence::CallbackOrigin::ClientBrowser;
        let client_fixture = RegressionFixture {
            name: "client_side_callback_is_not_ssrf".into(),
            input: FixtureInput::Ssrf(client_side),
            expected: ExpectedOutcome {
                confidence: EvidenceConfidence::FalsePositive,
                allows_confirmed: false,
                claim: None,
            },
        };
        let outcome = evaluate_fixture(&client_fixture);
        assert!(!outcome.confirmed);
        assert_eq!(outcome.confidence, EvidenceConfidence::FalsePositive);
    }

    #[test]
    fn confirmed_fixture_classifies_p1_to_p4_while_unconfirmed_stays_p5() {
        let confirmed = classify(&PriorityInput {
            evidence_confidence: EvidenceConfidence::Confirmed,
            confidentiality: super::super::bugcrowd::ImpactLevel::High,
            integrity: super::super::bugcrowd::ImpactLevel::None,
            availability: super::super::bugcrowd::ImpactLevel::None,
            privileges: super::super::bugcrowd::PrivilegesRequired::Low,
            user_interaction: super::super::bugcrowd::UserInteraction::None,
            exploitability: super::super::bugcrowd::Exploitability::Practical,
            affected_users: super::super::bugcrowd::AffectedUsers::Some,
            scope_changed: true,
            business_impact: Some("internal metadata readable".into()),
            vulnerability_class: Some("ssrf".into()),
            program_policy: None,
        });
        assert!(
            confirmed.priority.is_confirmed_vulnerability(),
            "confirmed SSRF should be P1-P4, got {:?}",
            confirmed.priority
        );
        assert!(confirmed.counts_as_confirmed());

        let unconfirmed = classify(&PriorityInput {
            evidence_confidence: EvidenceConfidence::StrongEvidence,
            confidentiality: super::super::bugcrowd::ImpactLevel::High,
            vulnerability_class: Some("ssrf".into()),
            ..Default::default()
        });
        assert_eq!(unconfirmed.priority, BugcrowdPriority::P5);
        assert!(!unconfirmed.counts_as_confirmed());
    }

    #[test]
    fn phase_six_false_positive_traps_never_confirm() {
        let corpus = false_positive_corpus();
        assert_eq!(corpus.len(), 10, "expected the ten prevention traps");
        for fixture in corpus {
            let outcome = evaluate_fixture(&fixture);
            assert_eq!(
                outcome.confidence, fixture.expected.confidence,
                "trap {} expected {:?}, got {:?}: {}",
                fixture.name, fixture.expected.confidence, outcome.confidence, outcome.reasoning
            );
            assert!(
                !outcome.confirmed,
                "trap {} must never produce a confirmed vulnerability",
                fixture.name
            );
        }
    }

    #[test]
    fn sql_error_message_alone_is_at_most_strong_evidence() {
        let fixture = false_positive_corpus()
            .into_iter()
            .find(|f| f.name == "sql_error_message_is_not_sql_injection")
            .unwrap();
        let outcome = evaluate_fixture(&fixture);
        assert_eq!(outcome.confidence, EvidenceConfidence::StrongEvidence);
        assert!(!outcome.missing_evidence.is_empty());
    }

    #[test]
    fn fixtures_round_trip_through_json_for_every_surface() {
        for fixture in regression_corpus()
            .into_iter()
            .chain(false_positive_corpus())
        {
            let json = serde_json::to_string(&fixture).unwrap();
            let back: RegressionFixture = serde_json::from_str(&json).unwrap();
            assert_eq!(
                back, fixture,
                "fixture {} failed JSON round-trip",
                fixture.name
            );
        }
    }
}
