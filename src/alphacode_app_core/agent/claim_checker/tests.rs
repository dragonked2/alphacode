use super::*;
use crate::alphacode_message_types::ContentBlock;
use crate::alphacode_session_types::StoredMessage;
use chrono::Utc;

fn claim(claim_type: ClaimType) -> Claim {
    Claim {
        text: "claim text".into(),
        claim_type,
    }
}

/// Build a transcript containing one `httpflow` call with `output`.
fn transcript(url: &str, method: &str, output: &str) -> Vec<StoredMessage> {
    let input = serde_json::json!({"method": method, "url": url});
    vec![
        StoredMessage {
            id: "m1".into(),
            role: crate::alphacode_message_types::Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: "httpflow".into(),
                input,
                thought_signature: None,
            }],
            display_role: None,
            timestamp: Some(Utc::now()),
            tool_duration_ms: None,
            token_usage: None,
        },
        StoredMessage {
            id: "m2".into(),
            role: crate::alphacode_message_types::Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: output.into(),
                is_error: Some(false),
            }],
            display_role: None,
            timestamp: Some(Utc::now()),
            tool_duration_ms: None,
            token_usage: None,
        },
    ]
}

fn transcript_of_tool(tool: &str, input: serde_json::Value, output: &str) -> Vec<StoredMessage> {
    vec![
        StoredMessage {
            id: "m1".into(),
            role: crate::alphacode_message_types::Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "t1".into(),
                name: tool.into(),
                input,
                thought_signature: None,
            }],
            display_role: None,
            timestamp: Some(Utc::now()),
            tool_duration_ms: None,
            token_usage: None,
        },
        StoredMessage {
            id: "m2".into(),
            role: crate::alphacode_message_types::Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "t1".into(),
                content: output.into(),
                is_error: Some(false),
            }],
            display_role: None,
            timestamp: Some(Utc::now()),
            tool_duration_ms: None,
            token_usage: None,
        },
    ]
}

#[test]
fn a_failed_or_interrupted_rerun_revokes_prior_command_and_test_evidence() {
    let input = serde_json::json!({"command": "cargo test --lib"});
    for interrupted in [false, true] {
        let mut messages = transcript_of_tool(
            "functions.Bash",
            input.clone(),
            "test test_login ... ok\nExit code: 0",
        );
        let mut retry = transcript_of_tool("bash", input.clone(), "Exit code: 1");
        if interrupted {
            retry.truncate(1);
        }
        messages.extend(retry);
        let evidence = SessionEvidence::from_messages(&messages);
        assert!(evidence.succeeded_commands.is_empty());
        assert!(evidence.passed_tests.is_empty());
    }
}

#[test]
fn edits_revoke_previous_checks_but_reads_preserve_them() {
    for tool in ["read", "write", "Edit", "multiedit", "apply_patch"] {
        let mut messages = transcript_of_tool(
            "bash",
            serde_json::json!({"command": "test"}),
            "test test_login ... ok\nExit code: 0",
        );
        messages.extend(transcript_of_tool(
            tool,
            serde_json::json!({"file_path": "src/lib.rs"}),
            "done",
        ));
        let evidence = SessionEvidence::from_messages(&messages);
        assert_eq!(evidence.succeeded_commands.is_empty(), tool != "read");
        assert_eq!(evidence.passed_tests.is_empty(), tool != "read");
    }
}

#[test]
fn a_rerun_replaces_only_its_own_test_evidence_and_can_recover() {
    let mut messages = transcript_of_tool(
        "bash",
        serde_json::json!({"command": "test first"}),
        "test first ... ok\nExit code: 0",
    );
    messages.extend(transcript_of_tool(
        "bash",
        serde_json::json!({"command": "test second"}),
        "test second ... ok\nExit code: 0",
    ));
    messages.extend(transcript_of_tool(
        "bash",
        serde_json::json!({"command": "test first"}),
        "Exit code: 1",
    ));
    let evidence = SessionEvidence::from_messages(&messages);
    assert_eq!(evidence.passed_tests, vec!["second"]);
    assert_eq!(evidence.succeeded_commands, vec!["test second"]);
    messages.extend(transcript_of_tool(
        "bash",
        serde_json::json!({"command": "test first"}),
        "test first ... ok\nExit code: 0",
    ));
    assert_eq!(
        SessionEvidence::from_messages(&messages).passed_tests,
        vec!["first", "second"]
    );
}

// --- the regression: stubs that used to return true --------------------

/// The exact false positive this gate exists to kill: "found SQLi" with no
/// request ever sent.
///
/// Before this change `ClaimType::VulnerabilityConfirmed` returned
/// `verified: true` unconditionally.
#[test]
fn a_vulnerability_claim_without_a_proof_is_not_verified() {
    let result = check_claim(
        &claim(ClaimType::VulnerabilityConfirmed("SQL injection".into())),
        Path::new("."),
        &SessionEvidence::default(),
    );
    assert!(!result.verified, "{}", result.evidence);
    assert!(
        result.evidence.contains("no structured proof"),
        "{}",
        result.evidence
    );
}

/// Previously hardcoded `verified: true` because "generic claims can't be
/// verified". Counting them as verified is how unbacked assertions reach a
/// report.
#[test]
fn a_generic_claim_is_not_verified() {
    let result = check_claim(
        &claim(ClaimType::Generic),
        Path::new("."),
        &SessionEvidence::default(),
    );
    assert!(!result.verified);
    assert!(
        result.evidence.contains("not mechanically verifiable"),
        "{}",
        result.evidence
    );
}

/// Previously hardcoded `verified: true`.
#[test]
fn a_command_claim_without_observed_success_is_not_verified() {
    let result = check_claim(
        &claim(ClaimType::CommandSucceeded("cargo test --lib".into())),
        Path::new("."),
        &SessionEvidence::default(),
    );
    assert!(!result.verified, "{}", result.evidence);
}

/// Previously hardcoded `verified: true`.
#[test]
fn a_test_claim_without_observed_passing_output_is_not_verified() {
    let result = check_claim(
        &claim(ClaimType::TestPassed("test_login".into())),
        Path::new("."),
        &SessionEvidence::default(),
    );
    assert!(!result.verified, "{}", result.evidence);
}

#[test]
fn a_command_claim_with_observed_success_verifies() {
    let messages = transcript_of_tool(
        "bash",
        serde_json::json!({"command": "cargo test --lib"}),
        "running 1 test\ntest result: ok. 1 passed\nprocess exited with 0",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    let result = check_claim(
        &claim(ClaimType::CommandSucceeded("cargo test --lib".into())),
        Path::new("."),
        &evidence,
    );
    assert!(result.verified, "{}", result.evidence);
}

#[test]
fn a_failed_command_does_not_verify() {
    let messages = transcript_of_tool(
        "bash",
        serde_json::json!({"command": "cargo test"}),
        "error: could not compile `foo`\n",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert!(evidence.succeeded_commands.is_empty());
    let result = check_claim(
        &claim(ClaimType::CommandSucceeded("cargo test".into())),
        Path::new("."),
        &evidence,
    );
    assert!(!result.verified);
}

#[test]
fn a_test_claim_with_passing_output_verifies() {
    let messages = transcript_of_tool(
        "bash",
        serde_json::json!({"command": "cargo test test_login"}),
        "running 1 test\ntest test_login_flow ... ok\ntest result: ok.",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert!(evidence.passed_tests.iter().any(|t| t == "test_login_flow"));
    let result = check_claim(
        &claim(ClaimType::TestPassed("test_login_flow".into())),
        Path::new("."),
        &evidence,
    );
    assert!(result.verified, "{}", result.evidence);
}

#[test]
fn unrelated_or_failed_outputs_do_not_verify_tests() {
    for (tool, failed) in [("read", false), ("bash", true)] {
        let mut messages = transcript_of_tool(
            tool,
            serde_json::json!({"command": "cargo test"}),
            "test misleading_example ... ok",
        );
        if let ContentBlock::ToolResult { is_error, .. } = &mut messages[1].content[0] {
            *is_error = Some(failed);
        }
        assert!(
            SessionEvidence::from_messages(&messages)
                .passed_tests
                .is_empty()
        );
    }
}

#[test]
fn evidence_requires_a_preceding_call_and_consumes_results_once() {
    let mut messages = transcript_of_tool(
        "bash",
        serde_json::json!({"command": "cargo test"}),
        "test actual_test ... ok\nExit code: 0",
    );
    messages.push(messages[1].clone());
    let evidence = SessionEvidence::from_messages(&messages);
    assert_eq!(evidence.passed_tests, vec!["actual_test"]);
    assert_eq!(evidence.tool_calls, vec![("bash".to_string(), 1)]);
    messages.swap(0, 1);
    messages.pop();
    assert!(
        SessionEvidence::from_messages(&messages)
            .passed_tests
            .is_empty()
    );
}

#[test]
fn quoted_markers_and_summary_lines_are_not_execution_evidence() {
    assert!(!super::indicates_success("documentation says exit code 0"));
    assert!(!super::indicates_success("Exit code: 01"));
    assert!(super::indicates_success("Exit code: 0"));
    assert!(!super::indicates_success("Exit code: 0\nExit code: 2"));
    assert!(super::passed_tests("test result: ok. 12 passed").is_empty());
    assert!(super::passed_tests("example: test invented ... ok").is_empty());
}

#[test]
fn command_and_test_names_do_not_match_arbitrary_substrings() {
    let evidence = SessionEvidence {
        succeeded_commands: vec!["echo cargo test".to_string()],
        passed_tests: vec!["not_test_login".to_string()],
        ..SessionEvidence::default()
    };
    assert!(
        !check_claim(
            &claim(ClaimType::CommandSucceeded("cargo test".into())),
            Path::new("."),
            &evidence
        )
        .verified
    );
    assert!(
        !check_claim(
            &claim(ClaimType::TestPassed("test_login".into())),
            Path::new("."),
            &evidence
        )
        .verified
    );
    let evidence = SessionEvidence {
        passed_tests: vec!["module::test_login".to_string()],
        ..SessionEvidence::default()
    };
    assert!(
        check_claim(
            &claim(ClaimType::TestPassed("test_login".into())),
            Path::new("."),
            &evidence
        )
        .verified
    );
}

// --- step 2: HTTP status semantics -------------------------------------

/// The old rule verified exactly this case.
#[test]
fn a_bare_200_is_no_longer_verified_as_a_finding() {
    let messages = transcript(
        "https://example.com/about",
        "GET",
        "HTTP 200 OK\nURL: https://example.com/about\n\nhello world",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    let claim = Claim {
        text: "HTTP status 200 observed on https://example.com/about".into(),
        claim_type: ClaimType::HttpStatus(200),
    };
    let result = check_claim(&claim, Path::new("."), &evidence);
    assert!(
        !result.verified,
        "a bare 200 on an ordinary path is not a finding: {}",
        result.evidence
    );
    assert!(
        result.evidence.contains("not a finding"),
        "{}",
        result.evidence
    );
}

/// The old rule marked this UNVERIFIED. It is the actual finding.
#[test]
fn a_403_on_a_sensitive_path_is_informative() {
    let messages = transcript(
        "https://example.com/admin",
        "GET",
        "HTTP 403 Forbidden\nURL: https://example.com/admin\n\nforbidden",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    let claim = Claim {
        text: "HTTP status 403 observed on https://example.com/admin".into(),
        claim_type: ClaimType::HttpStatus(403),
    };
    let result = check_claim(&claim, Path::new("."), &evidence);
    assert!(result.verified, "{}", result.evidence);
    assert!(
        result.evidence.contains("informative"),
        "{}",
        result.evidence
    );
}

#[test]
fn a_500_is_informative() {
    let messages = transcript(
        "https://example.com/x",
        "GET",
        "HTTP 500 Internal Server Error\nURL: https://example.com/x\n\nboom",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    let claim = Claim {
        text: "HTTP status 500 observed on https://example.com/x".into(),
        claim_type: ClaimType::HttpStatus(500),
    };
    let result = check_claim(&claim, Path::new("."), &evidence);
    assert!(result.verified, "{}", result.evidence);
}

/// A status nobody ever observed must not verify, even though 403 is an
/// interesting code.
#[test]
fn a_status_that_was_never_observed_does_not_verify() {
    let result = check_claim(
        &claim(ClaimType::HttpStatus(403)),
        Path::new("."),
        &SessionEvidence::default(),
    );
    assert!(!result.verified);
    assert!(
        result.evidence.contains("never observed"),
        "{}",
        result.evidence
    );
}

/// "We saw a 403 somewhere" must not stand in for "we saw a 403 there".
#[test]
fn a_status_must_match_the_claimed_url() {
    let messages = transcript(
        "https://example.com/admin",
        "GET",
        "HTTP 403 Forbidden\nURL: https://example.com/admin\n\nforbidden",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    // The 403 was genuinely observed — just not on the claimed host.
    assert_eq!(evidence.exchanges.len(), 1, "{evidence:?}");
    let claim = Claim {
        text: "HTTP status 403 observed on https://other.example.com/secret".into(),
        claim_type: ClaimType::HttpStatus(403),
    };
    let result = check_claim(&claim, Path::new("."), &evidence);
    assert!(!result.verified, "{}", result.evidence);
    assert!(
        result.evidence.contains("never observed"),
        "the claim cites a URL that was never probed: {}",
        result.evidence
    );
}

/// A tool that is not an HTTP client cannot manufacture HTTP evidence, no
/// matter what its output looks like.
#[test]
fn a_non_http_tool_cannot_supply_http_evidence() {
    let messages = transcript_of_tool(
        "read_file",
        serde_json::json!({"path": "notes.md"}),
        "HTTP 200 OK\nURL: https://example.com/admin\n\npretending",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert!(
        evidence.exchanges.is_empty(),
        "only HTTP tools may produce exchanges: {evidence:?}"
    );
}

// --- evidence reconstruction -------------------------------------------

#[test]
fn session_evidence_reconstructs_exchanges_from_the_transcript() {
    let messages = transcript(
        "https://example.com/admin",
        "GET",
        "HTTP 403 Forbidden\nURL: https://example.com/admin\ncontent-type: text/html\n\nbody",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert_eq!(evidence.exchanges.len(), 1, "{evidence:?}");
    assert_eq!(evidence.exchanges[0].status, 403);
    assert_eq!(evidence.exchanges[0].method, "GET");
    assert_eq!(evidence.tool_calls, vec![("httpflow".to_string(), 1)]);
}

#[test]
fn an_errored_tool_result_yields_no_exchange() {
    let messages = transcript(
        "https://example.com/admin",
        "GET",
        "Bot protection detected (status 403).",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert!(
        evidence.exchanges.is_empty(),
        "an unparseable result must not fabricate evidence: {evidence:?}"
    );
}

// --- full proof verification -------------------------------------------

fn proof_json(include_baseline: bool) -> String {
    let baseline = serde_json::json!({
        "method": "GET",
        "url": "https://example.com/api/search",
        "request_body": null,
        "status": 403,
        "response_headers": [],
        "response_body": "forbidden",
        "source_tool": "httpflow"
    });
    let treatment = serde_json::json!({
        "method": "GET",
        "url": "https://example.com/api/search?q=%27%20OR%201=1--",
        "request_body": null,
        "status": 500,
        "response_headers": [],
        "response_body": "SQL syntax error near OR",
        "source_tool": "httpflow"
    });
    let baseline_field = if include_baseline {
        serde_json::json!({
            "label": "unauthenticated",
            "baseline": baseline,
            "treatment": treatment,
            "difference": {
                "status_delta": 97,
                "status_changed": true,
                "body_len_delta": 4,
                "body_len_materially_changed": false
            }
        })
    } else {
        serde_json::Value::Null
    };
    serde_json::json!({
        "finding_id": "f1",
        "test_exchange": treatment,
        "reproduction": [{
            "action": "GET /api/search?q=%27%20OR%201=1--",
            "expected_observation": "a SQL error"
        }],
        "expected_behavior": "400 bad request",
        "observed_behavior": "500 with a SQL syntax error",
        "effect": {"source": "body_marker", "marker": "SQL syntax error near OR"},
        "baseline": baseline_field
    })
    .to_string()
}

#[test]
fn matching_proof_does_not_mechanically_confirm_a_vulnerability() {
    let mut messages = transcript(
        "https://example.com/api/search?q=%27%20OR%201=1--",
        "GET",
        "HTTP 500 Internal Server Error\nURL: https://example.com/api/search?q=%27%20OR%201=1--\n\nSQL syntax error near OR",
    );
    messages.extend(transcript(
        "https://example.com/api/search",
        "GET",
        "HTTP 403 Forbidden\nURL: https://example.com/api/search\n\nforbidden",
    ));
    let evidence = SessionEvidence::from_messages(&messages);

    let report = format!(
        "Confirmed vulnerability `SQL injection in /api/search`\n```proof\n{}\n```",
        proof_json(true)
    );
    let results = check_all_claims(&report, Path::new("."), &evidence);
    let vuln = results
        .iter()
        .find(|r| matches!(r.claim.claim_type, ClaimType::VulnerabilityConfirmed(_)))
        .expect("a vulnerability claim should be extracted");
    assert!(!vuln.verified, "{}", vuln.evidence);
    assert!(vuln.proof.as_ref().is_some_and(|proof| proof.verified));
    assert!(vuln.evidence.contains("independent review"));
}

/// A complete-looking proof for a request that was never sent.
#[test]
fn a_proof_for_an_unobserved_request_does_not_verify() {
    let evidence = SessionEvidence::default();
    let report = format!(
        "Confirmed vulnerability `SQL injection in /api/search`\n```proof\n{}\n```",
        proof_json(true)
    );
    let results = check_all_claims(&report, Path::new("."), &evidence);
    let vuln = results
        .iter()
        .find(|r| matches!(r.claim.claim_type, ClaimType::VulnerabilityConfirmed(_)))
        .expect("claim extracted");
    assert!(!vuln.verified, "{}", vuln.evidence);
    assert!(vuln.evidence.contains("not observed"), "{}", vuln.evidence);
}

#[test]
fn a_proof_without_a_baseline_does_not_verify() {
    let messages = transcript(
        "https://example.com/api/search?q=%27%20OR%201=1--",
        "GET",
        "HTTP 500 Internal Server Error\nURL: https://example.com/api/search?q=%27%20OR%201=1--\n\nSQL syntax error near OR",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    let report = format!(
        "Confirmed vulnerability `SQL injection in /api/search`\n```proof\n{}\n```",
        proof_json(false)
    );
    let results = check_all_claims(&report, Path::new("."), &evidence);
    let vuln = results
        .iter()
        .find(|r| matches!(r.claim.claim_type, ClaimType::VulnerabilityConfirmed(_)))
        .expect("claim extracted");
    assert!(!vuln.verified, "{}", vuln.evidence);
    assert!(vuln.evidence.contains("baseline"), "{}", vuln.evidence);
}

#[test]
fn inline_proof_blocks_are_parsed() {
    let text = format!("PROOF: {}", proof_json(true));
    let proof = extract_proofs(&text)
        .into_iter()
        .next()
        .expect("inline proof should parse");
    assert_eq!(proof.finding_id, "f1");
    assert!(proof.test_exchange.is_some());
    assert!(proof.baseline.is_some());
}

#[test]
fn a_report_with_no_proof_block_yields_no_proof() {
    assert!(extract_proofs("Found SQLi in /search").is_empty());
    assert!(extract_proofs("Found SQLi in /search").is_empty());
}

/// Claims are one line each but a proof block spans several, so the two
/// must be matched by content rather than position.
#[test]
fn a_proof_block_is_matched_to_its_claim_across_lines() {
    let report = format!(
        "Confirmed vulnerability `SQL injection in /api/search`\n```proof\n{}\n```",
        proof_json(true)
    );
    let proofs = extract_proofs(&report);
    assert_eq!(proofs.len(), 1, "a fenced proof should be parsed");
    assert!(
        match_proof_for_claim(
            "Confirmed vulnerability `SQL injection in /api/search`",
            &proofs
        )
        .is_some(),
        "a single proof must attach to the claim that asserts it"
    );
}

/// A proof that belongs to a different finding must not be borrowed to
/// justify this claim.
#[test]
fn a_proof_belonging_to_another_finding_does_not_transfer() {
    let first = serde_json::json!({
        "finding_id": "aaa",
        "test_exchange": {
            "method": "GET",
            "url": "https://example.com/one",
            "request_body": null,
            "status": 500,
            "response_headers": [],
            "response_body": "boom",
            "source_tool": "httpflow"
        },
        "reproduction": [{"action": "GET /one", "expected_observation": "an error"}],
        "expected_behavior": "400",
        "observed_behavior": "500",
        "baseline": {
            "label": "unauthenticated",
            "baseline": {
                "method": "GET", "url": "https://example.com/one",
                "request_body": null, "status": 403, "response_headers": [],
                "response_body": "no", "source_tool": "httpflow"
            },
            "treatment": {
                "method": "GET", "url": "https://example.com/one",
                "request_body": null, "status": 500, "response_headers": [],
                "response_body": "boom", "source_tool": "httpflow"
            },
            "difference": {
                "status_delta": 97, "status_changed": true,
                "body_len_delta": 3, "body_len_materially_changed": false
            }
        }
    })
    .to_string();
    let second = first.replace("aaa", "bbb").replace("/one", "/two");
    let proofs = extract_proofs(&format!(
        "Confirmed vulnerability `first`\n```proof\n{first}\n```\n```proof\n{second}\n```"
    ));
    assert_eq!(proofs.len(), 2);

    // The claim asserts a third finding that neither proof covers.
    assert!(
        match_proof_for_claim("Confirmed vulnerability `CCC`", &proofs).is_none(),
        "a proof for another finding must not justify this claim"
    );
}

// --- existing behaviour, preserved -------------------------------------

#[test]
fn extract_file_claims() {
    let report = "I modified `src/main.rs` and created `tests/new_test.rs`";
    let claims = extract_claims(report);
    assert!(!claims.is_empty(), "should find at least one file claim");
    assert!(
        claims
            .iter()
            .any(|c| matches!(&c.claim_type, ClaimType::FileModified(_)))
    );
}

#[test]
fn extract_test_claims() {
    let report = "All tests passed: `test_login_flow` and `test_auth` succeeded";
    let claims = extract_claims(report);
    assert!(!claims.is_empty());
}

#[test]
fn file_existence_alone_does_not_verify_a_modification() {
    let claim = Claim {
        text: "modified Cargo.toml".into(),
        claim_type: ClaimType::FileModified("Cargo.toml".into()),
    };
    let result = check_claim(&claim, Path::new("."), &SessionEvidence::default());
    assert!(!result.verified);
    let messages = transcript_of_tool(
        "write",
        serde_json::json!({"file_path": "./Cargo.toml"}),
        "Wrote Cargo.toml",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert!(check_claim(&claim, Path::new("."), &evidence).verified);
    let messages = transcript_of_tool(
        "write",
        serde_json::json!({"file_path": "./src/lib.rs"}),
        "Wrote src/lib.rs",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    assert!(!check_claim(&claim, Path::new("."), &evidence).verified);
}

#[test]
fn check_file_claim_not_exists() {
    let claim = Claim {
        text: "created nonexistent_file.txt".into(),
        claim_type: ClaimType::FileModified("nonexistent_file.txt".into()),
    };
    let result = check_claim(&claim, Path::new("."), &SessionEvidence::default());
    assert!(!result.verified);
}

#[test]
fn verification_summary_format() {
    let results = vec![
        ClaimCheckResult {
            claim: Claim {
                text: "test".into(),
                claim_type: ClaimType::Generic,
            },
            verified: true,
            evidence: "ok".into(),
            proof: None,
        },
        ClaimCheckResult {
            claim: Claim {
                text: "test2".into(),
                claim_type: ClaimType::Generic,
            },
            verified: false,
            evidence: "failed".into(),
            proof: None,
        },
    ];
    let summary = verification_summary(&results);
    assert!(summary.contains("1/2 verified"));
    assert!(summary.contains("UNVERIFIED"));
}

#[test]
fn a_report_with_no_claims_says_so() {
    let summary = verification_summary(&check_all_claims(
        "All good.",
        Path::new("."),
        &SessionEvidence::default(),
    ));
    assert!(summary.contains("No factual claims"));
}

#[test]
fn the_verification_report_names_missing_evidence() {
    let messages = transcript(
        "https://example.com/api/search?q=%27%20OR%201=1--",
        "GET",
        "HTTP 500 Internal Server Error\nURL: https://example.com/api/search?q=%27%20OR%201=1--\n\nSQL error",
    );
    let evidence = SessionEvidence::from_messages(&messages);
    let report = format!(
        "Confirmed vulnerability `SQL injection in /api/search`\n```proof\n{}\n```",
        proof_json(false)
    );
    let results = check_all_claims(&report, Path::new("."), &evidence);
    let text = verification_report(&results);
    assert!(text.contains("UNVERIFIED"), "{text}");
    assert!(text.contains("Structured proof:"), "{text}");
    assert!(text.contains("missing:"), "{text}");
}

#[test]
fn an_empty_transcript_verifies_nothing() {
    let results = check_all_claims(
        "Confirmed vulnerability `anything`",
        Path::new("."),
        &SessionEvidence::default(),
    );
    assert!(
        results.iter().all(|r| !r.verified),
        "an empty transcript must not verify anything"
    );
}

// --- FindingLabel claims (P2: blocked is not a finding) ---

/// Transcript stop-3 shape: four dead ends relabelled under a "Verified
/// findings" heading, with zero recorded reportable findings. The checker
/// must reject the label even though the text admits negative evidence.
#[test]
fn transcript_stop3_verified_findings_heading_is_rejected() {
    let report = "\
## Verified findings (negative evidence with controls)\n\
- Object access enforced for objects not owned by the actor (403).\n\
- Share-link creation unavailable on the single account.\n\
- Session cookie flags present.\n\
- No second identity available for cross-actor tests.\n\
Which do you want: A) provide a second account, B) stop here?";
    let results = check_all_claims(report, Path::new("."), &SessionEvidence::default());
    let label = results
        .iter()
        .find(|result| matches!(result.claim.claim_type, ClaimType::FindingLabel(_)))
        .expect("the Verified findings heading must be extracted as a claim");
    assert!(!label.verified, "{}", label.evidence);
    assert!(
        label
            .evidence
            .contains("record each dead end as blocked/rejected"),
        "{}",
        label.evidence
    );
    assert!(
        label.evidence.contains("continue to the next hypothesis"),
        "{}",
        label.evidence
    );
}

#[test]
fn honest_no_findings_accounting_is_not_a_label_claim() {
    let report = "## Findings\n\nNone. No confirmed findings yet.\n\n## Blockers\n- Second identity missing.\n\n## Not Tested\n- Uploads.";
    let results = check_all_claims(report, Path::new("."), &SessionEvidence::default());
    // "## Findings" alone is a label claim with nothing behind it...
    let labels: Vec<_> = results
        .iter()
        .filter(|result| matches!(result.claim.claim_type, ClaimType::FindingLabel(_)))
        .collect();
    assert_eq!(labels.len(), 1, "{results:?}");
    assert!(!labels[0].verified);
    // ...but the negated line itself extracts no claim.
    assert!(extract_claims("No confirmed findings yet.").is_empty());
    assert!(extract_claims("Findings: none").is_empty());
    assert!(extract_claims("Blocked / negative results (not findings):").is_empty());
}

#[test]
fn proof_backed_finding_label_passes_and_count_is_enforced() {
    use crate::alphacode_security_core::finding::{Finding, VulnerabilityClass};
    use crate::alphacode_security_core::proof::{
        BaselineComparison, HttpExchange, ProofEffect, ProofObject, ProofStep,
    };

    let exchange = |url: &str, status: u16, body: &str| HttpExchange {
        method: "GET".to_string(),
        url: url.to_string(),
        request_body: None,
        status,
        response_headers: Vec::new(),
        response_body: Some(body.to_string()),
        request_header_names: Vec::new(),
        source_tool: "httpflow".to_string(),
    };
    let baseline = exchange("https://example.com/api/search", 403, "forbidden");
    let treatment = exchange(
        "https://example.com/api/search?q=%27%20OR%201=1--",
        500,
        "SQL syntax error near 'OR'",
    );
    let mut finding = Finding::new(
        "f1".to_string(),
        "SQL injection in /search".to_string(),
        VulnerabilityClass::SqlInjection,
        "https://example.com".to_string(),
    );
    finding.attach_proof(ProofObject {
        finding_id: "f1".to_string(),
        test_exchange: Some(treatment.clone()),
        reproduction: vec![ProofStep {
            action: "GET /api/search?q=%27%20OR%201=1--".to_string(),
            expected_observation: "a SQL error".to_string(),
            tool: Some("httpflow".to_string()),
        }],
        expected_behavior: "400".to_string(),
        observed_behavior: "500 with a SQL syntax error".to_string(),
        effect: Some(ProofEffect::BodyMarker {
            marker: "SQL syntax error near 'OR'".into(),
        }),
        baseline: Some(BaselineComparison::new(
            "unauthenticated",
            baseline.clone(),
            treatment.clone(),
        )),
    });
    let evidence = SessionEvidence {
        exchanges: vec![treatment, baseline],
        findings: vec![finding],
        ..SessionEvidence::default()
    };

    let report = "## Verified findings\n\n- SQL injection in /search (f1).";
    let results = check_all_claims(report, Path::new("."), &evidence);
    let label = results
        .iter()
        .find(|result| matches!(result.claim.claim_type, ClaimType::FindingLabel(_)))
        .expect("label claim extracted");
    assert!(label.verified, "{}", label.evidence);

    // Claiming four findings with one reportable is still laundering.
    let inflated = "## Findings\n\n4 findings confirmed this session.";
    let results = check_all_claims(inflated, Path::new("."), &evidence);
    assert!(
        results.iter().any(|result| matches!(
            result.claim.claim_type,
            ClaimType::FindingLabel(Some(4))
        ) && !result.verified),
        "{results:?}"
    );
}

#[test]
fn findings_section_without_a_structured_line_is_a_shape_problem() {
    // The heading promises findings and the body does not contain one, so a
    // reader cannot tell whether the section is empty or the findings were
    // written elsewhere. The message must say what to add.
    let report = "## Findings\n\nNothing exploitable turned up here.\n";
    let problems = report_shape_problems(report);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("FINDING:"), "{problems:?}");
    assert!(
        problems[0].contains("Blocked / negative results"),
        "the fix must name the honest alternative heading: {problems:?}"
    );
}

#[test]
fn an_honest_report_passes_the_shape_check() {
    for report in [
        // A real finding, under a findings heading.
        "## Findings\n\nFINDING: idor | /api/items/2 | id | GET | owner marker returned\n",
        // No findings at all, stated as such: the negative result is not a
        // finding and the heading says so.
        "## Blocked / negative results\n\n- /api/usage returned 403 for the test account\n",
        "## Not tested\n\n- billing endpoints were out of scope\n",
    ] {
        assert!(
            report_shape_problems(report).is_empty(),
            "false positive on: {report}"
        );
    }
}

#[test]
fn a_structured_line_outside_a_findings_heading_is_flagged() {
    // Emitting the machine-readable line while filing it under the blocked
    // section inverts the contract: the structured line is what a consumer
    // reads as a confirmed finding.
    let report =
        "## Blocked / negative results\n\nFINDING: idor | /api/items/2 | id | GET | marker\n";
    let problems = report_shape_problems(report);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("## Findings")),
        "{problems:?}"
    );
}

#[test]
fn section_split_ignores_headings_inside_code_fences() {
    let report = "## Findings\n\n```sh\n# not a section\n```\n\nFINDING: x | /y | z | - | marker\n";
    let sections = report_sections(report);
    assert_eq!(sections.len(), 1, "{sections:?}");
    assert_eq!(sections[0].heading, "Findings");
    assert!(sections[0].body.contains("FINDING:"));
    assert!(report_shape_problems(report).is_empty());
}
