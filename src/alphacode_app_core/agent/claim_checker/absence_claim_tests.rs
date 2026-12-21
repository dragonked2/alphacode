use super::*;
#[test]
fn sampled_negative_results_do_not_certify_universal_absence() {
    for text in [
        "No RCE surface exists.",
        "RCE surface is absent.",
        "All access controls verified intact under the tested conditions.",
        "IDOR and BAC are refuted on this surface.",
    ] {
        let claims = extract_claims(text);
        assert!(
            claims
                .iter()
                .any(|c| c.claim_type == ClaimType::SecurityAbsence)
        );
        assert!(
            claims
                .iter()
                .all(|c| !check_claim(c, Path::new("."), &SessionEvidence::default()).verified)
        );
    }
    assert!(extract_claims("No vulnerability confirmed. No issue observed in the tested requests; cross-account coverage is blocked.").is_empty());
}

fn observation(channel: &str, text: &str) -> ChannelObservation {
    ChannelObservation {
        channel: channel.to_string(),
        text: text.to_string(),
    }
}

#[test]
fn single_channel_timeout_does_not_verify_unreachable() {
    // The measured shape: one shell HTTP client timed out, and the
    // report promoted it to "API unreachable".
    let evidence = SessionEvidence {
        channel_observations: vec![observation(
            "shell-http",
            "curl https://api.example.test/v1 curl: (28) Operation timed out",
        )],
        ..SessionEvidence::default()
    };
    let results = check_all_claims(
        "The API at api.example.test is unreachable.",
        Path::new("."),
        &evidence,
    );
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(!results[0].verified);
    assert!(
        results[0].evidence.contains("one channel (shell-http)"),
        "{}",
        results[0].evidence
    );
    assert!(results[0].evidence.contains("unverified observation"));
}

#[test]
fn browser_reaching_the_host_contradicts_unreachable() {
    let evidence = SessionEvidence {
        channel_observations: vec![
            observation(
                "shell-http",
                "curl https://api.example.test/v1 Operation timed out",
            ),
            observation(
                "browser",
                "https://api.example.test/v1 rendered dashboard with account menu",
            ),
        ],
        ..SessionEvidence::default()
    };
    let results = check_all_claims(
        "The API at api.example.test is unreachable.",
        Path::new("."),
        &evidence,
    );
    assert!(!results[0].verified);
    assert!(
        results[0].evidence.contains("contradicted") && results[0].evidence.contains("browser"),
        "{}",
        results[0].evidence
    );
}

#[test]
fn two_independent_failure_channels_corroborate() {
    let evidence = SessionEvidence {
        channel_observations: vec![
            observation(
                "shell-http",
                "curl https://api.example.test/v1 connection refused",
            ),
            observation("dns", "api.example.test could not resolve host"),
            // A second tool on the same channel is not corroboration
            // by itself, but must not break the two-family count.
            observation(
                "shell-http",
                "wget https://api.example.test/v1 failed to connect",
            ),
        ],
        ..SessionEvidence::default()
    };
    let results = check_all_claims(
        "The API at api.example.test is unreachable.",
        Path::new("."),
        &evidence,
    );
    assert!(results[0].verified, "{results:?}");
    assert!(results[0].evidence.contains("shell-http"));
    assert!(results[0].evidence.contains("dns"));
}

#[test]
fn client_rendered_shell_is_not_no_content() {
    assert!(looks_like_client_shell(
        "<html><head><title>App</title></head><body><div id=\"root\"></div>\
         <script src=\"/assets/index-a1b2.js\"></script></body></html>"
    ));
    assert!(!looks_like_client_shell(
        "<html><body><h1>Real content</h1><p>Plenty of server-rendered text \
         that a reader can actually see without running any script at all, \
         repeated enough to pass the visible-text bound easily.</p></body></html>"
    ));
    let exchange = HttpExchange {
        method: "GET".into(),
        url: "https://app.example.test/".into(),
        request_body: None,
        status: 200,
        response_headers: Vec::new(),
        response_body: Some(
            "<body><div id=\"app\"></div><script src=\"/main.js\"></script></body>".into(),
        ),
        source_tool: "httpflow".into(),
        request_header_names: Vec::new(),
    };
    let evidence = SessionEvidence {
        exchanges: vec![exchange],
        ..SessionEvidence::default()
    };
    let results = check_all_claims(
        "app.example.test has no content.",
        Path::new("."),
        &evidence,
    );
    assert!(!results[0].verified);
    assert!(
        results[0].evidence.contains("client-rendered shell"),
        "{}",
        results[0].evidence
    );
}

#[test]
fn hedged_negative_observation_is_not_a_claim() {
    assert!(
        extract_claims(
            "Unverified observation via shell-http only: api.example.test timed out; \
             reachability inconclusive pending a second channel."
        )
        .is_empty()
    );
}
