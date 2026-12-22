use super::*;

#[test]
fn ordinary_cloudflare_delivery_headers_are_not_a_bot_challenge() {
    let headers = HashMap::from([
        ("server".to_string(), "cloudflare".to_string()),
        ("cf-ray".to_string(), "example-ray-id".to_string()),
    ]);

    assert!(!HttpFlowTool::detect_bot_protection(
        200,
        "<html><title>Application</title><body>Welcome</body></html>",
        &headers,
    ));
}

#[test]
fn explicit_cloudflare_mitigation_header_marks_a_200_challenge() {
    let headers = HashMap::from([("cf-mitigated".to_string(), "challenge".to_string())]);

    assert!(HttpFlowTool::detect_bot_protection(
        200,
        "challenge page",
        &headers
    ));
}

#[test]
fn challenge_body_is_detected_without_relying_on_status_code() {
    let headers = HashMap::new();

    assert!(HttpFlowTool::detect_bot_protection(
        200,
        "<html><title>Just a moment...</title><div id=\"cf-chl-widget\"></div></html>",
        &headers,
    ));
}

#[test]
fn ordinary_application_forbidden_response_is_not_mislabeled_as_bot_protection() {
    let headers = HashMap::new();

    assert!(!HttpFlowTool::detect_bot_protection(
        403,
        "Access denied: this account cannot view the requested record.",
        &headers,
    ));
}

#[tokio::test]
async fn explicit_edge_denial_is_labeled_as_ambiguous_control_evidence() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/probe", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        let _ = socket.read(&mut request).await.unwrap();
        let body = "Request blocked";
        let response = format!(
            "HTTP/1.1 403 Forbidden\r\ncf-ray: fixture-ray\r\ncf-mitigated: challenge\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "edge-denial-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let output = tool.execute(json!({"url": url}), ctx).await.unwrap();
    assert!(output.output.contains("access_control_observation"));
    assert!(
        output
            .output
            .contains("Cloudflare mitigation headers were present")
    );
    assert!(output.output.contains("status alone does not prove which"));
    server.await.unwrap();
}

#[test]
fn generic_just_a_moment_copy_is_not_a_bot_challenge() {
    let headers = HashMap::new();

    assert!(!HttpFlowTool::detect_bot_protection(
        200,
        "<html><body>Just a moment while your report loads.</body></html>",
        &headers,
    ));
}

#[test]
fn challenge_phrase_quoted_by_json_or_docs_is_not_a_bot_challenge() {
    // Tier-2 phrases are gated on the document being able to be an
    // interstitial: a JSON payload or a text/markdown document quoting
    // the phrase is content, not a challenge.
    let phrase = "checking your browser";
    for content_type in [
        "application/json",
        "application/json; charset=utf-8",
        "text/plain",
        "text/markdown",
    ] {
        let headers = HashMap::from([("content-type".to_string(), content_type.to_string())]);
        assert!(
            !HttpFlowTool::detect_bot_protection(
                200,
                &format!("{{\"message\":\"{phrase} before continuing\"}}"),
                &headers,
            ),
            "phrase quoted as {content_type} flagged"
        );
    }
    // No content type and no markup: a bare phrase is not enough either.
    assert!(!HttpFlowTool::detect_bot_protection(
        200,
        &format!("{{\"message\":\"{phrase}\"}}"),
        &HashMap::new(),
    ));
}

#[test]
fn challenge_phrase_in_an_html_document_is_a_bot_challenge() {
    let body = "<html><head><title>Wait</title></head>\
                <body>Checking your browser before accessing the site.</body></html>";
    // HTML-ish content type passes the gate (parameters and case aside).
    for content_type in ["text/html", "text/html; charset=utf-8", "Text/HTML"] {
        let headers = HashMap::from([("Content-Type".to_string(), content_type.to_string())]);
        assert!(
            HttpFlowTool::detect_bot_protection(200, body, &headers),
            "html challenge as {content_type} missed"
        );
    }
    // No content type, but markup present: still an interstitial shape.
    assert!(HttpFlowTool::detect_bot_protection(
        403,
        body,
        &HashMap::new()
    ));
}

#[tokio::test]
async fn preview_comparison_distinguishes_withheld_metadata_from_content() {
    let tool = HttpFlowTool::new();
    let context = || ToolContext {
        session_id: "preview-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let public = json!({"object_id":"post-1","text":"نص المعاينة"});
    let tested = json!({
        "object_id":"post-1",
        "text":"نص المعاينة",
        "paywall":{"locked":true,"hiddenCharacters":303,"lockedImages":[{"width":640,"height":480}]}
    });
    let entitled = json!({"object_id":"post-1","text":"نص المعاينة. owned-private-marker"});
    let request = |tested: Value, entitled: Option<Value>| {
        json!({
            "action": "compare_preview",
            "preview_comparison": {"public":public,"tested":tested,"entitled":entitled}
        })
    };
    for (tested, control, expected) in [
        (tested, Some(entitled.clone()), "same_as_public_preview"),
        (
            entitled.clone(),
            Some(entitled.clone()),
            "matches_entitled_control",
        ),
        (entitled.clone(), None, "inconclusive_difference"),
        (
            json!({"object_id":"post-1","text":"نص المعاينة."}),
            Some(entitled),
            "inconclusive_difference",
        ),
    ] {
        let output = tool
            .execute(request(tested, control), context())
            .await
            .unwrap();
        let observation: Value = serde_json::from_str(&output.output).unwrap();
        assert_eq!(observation["comparison"], expected);
        assert!(!output.output.contains("owned-private-marker"));
    }
    let other = json!({"object_id":"post-2","text":"نص المعاينة"});
    assert!(tool.execute(request(other, None), context()).await.is_err());
}

#[tokio::test]
async fn actor_comparison_collects_owner_and_missing_controls() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Read the HTTP header boundary, not an arbitrary fixed-size
            // buffer: the client waits for a response before closing.
            let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut reader = tokio::io::BufReader::new((&mut socket).take(4096));
                let mut bytes = Vec::new();
                loop {
                    let read = reader.read_until(b'\n', &mut bytes).await.unwrap();
                    assert!(read > 0, "truncated or oversized fixture request");
                    if bytes.ends_with(b"\r\n\r\n") {
                        break bytes;
                    }
                }
            })
            .await
            .expect("fixture request headers timed out");
            let request = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
            let (status, body) = if request.starts_with("get /missing ") {
                ("404 Not Found", "missing")
            } else if request.contains("cookie: sid=owner") {
                ("200 OK", "owned-fixture-marker")
            } else {
                ("403 Forbidden", "denied")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let tool = HttpFlowTool::new();
    for (actor, cookie) in [("actor-a", "tester"), ("actor-b", "owner")] {
        tool.get_session_cookies("comparison-fixture", actor, &base)
            .await
            .unwrap()
            .write()
            .await
            .insert("sid".into(), cookie.into());
    }
    let ctx = ToolContext {
        session_id: "comparison-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let result = tool.execute(json!({"action":"compare_actors", "url":format!("{base}/object"), "missing_url":format!("{base}/missing"), "actor_a":"actor-a", "actor_b":"actor-b", "marker":"owned-fixture-marker"}), ctx).await.unwrap();
    let data: Value = serde_json::from_str(&result.output).unwrap();
    assert_eq!(data["complete"], true);
    assert_eq!(data["observations"][0]["status"], 403);
    assert_eq!(data["observations"][1]["status"], 200);
    assert_eq!(data["observations"][1]["marker_present"], true);
    assert_eq!(data["observations"][2]["status"], 404);
    assert!(!result.output.contains("sid=owner"));
    server.await.unwrap();
}

#[tokio::test]
async fn actor_comparison_rejects_unestablished_and_cross_origin_controls() {
    let tool = HttpFlowTool::new();
    let context = || ToolContext {
        session_id: "comparison-invalid".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let base = json!({"action":"compare_actors", "url":"https://one.example/object", "missing_url":"https://one.example/missing", "actor_a":"a", "actor_b":"b"});
    assert!(
        tool.execute(base.clone(), context())
            .await
            .unwrap_err()
            .to_string()
            .contains("no established")
    );
    let mut cross = base.clone();
    cross["missing_url"] = json!("https://other.example/missing");
    assert!(
        tool.execute(cross, context())
            .await
            .unwrap_err()
            .to_string()
            .contains("same origin")
    );
    let mut duplicate = base;
    duplicate["actor_b"] = json!("a");
    assert!(
        tool.execute(duplicate, context())
            .await
            .unwrap_err()
            .to_string()
            .contains("distinct")
    );
}

#[tokio::test]
async fn actor_comparison_checks_missing_control_scope_before_sending() {
    let session = "comparison-scope-fixture";
    let policy = crate::alphacode_security_core::scope_gate::ScopePolicy::from_lists(
        &["https://fixture.example/allowed".to_string()],
        &[],
        true,
        &[],
        1,
        1,
    );
    super::super::scope::set_session_scope(session, Some(policy));
    let ctx = ToolContext {
        session_id: session.into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let result = HttpFlowTool::new().execute(json!({"action":"compare_actors", "url":"https://fixture.example/allowed/object", "missing_url":"https://fixture.example/excluded/missing", "actor_a":"a", "actor_b":"b"}), ctx).await;
    super::super::scope::set_session_scope(session, None);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("scope"), "{error}");
}

#[tokio::test]
async fn actor_comparison_stops_when_rate_limited() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 2048];
        let read = socket.read(&mut bytes).await.unwrap();
        assert!(read > 0, "rate-limit fixture expected a request");
        socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow").await.unwrap();
        tokio::time::timeout(std::time::Duration::from_millis(300), listener.accept())
            .await
            .is_err()
    });
    let tool = HttpFlowTool::new();
    for (actor, cookie) in [("a", "one"), ("b", "two")] {
        tool.get_session_cookies("rate-fixture", actor, &base)
            .await
            .unwrap()
            .write()
            .await
            .insert("sid".into(), cookie.into());
    }
    let ctx = ToolContext {
        session_id: "rate-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let output = tool.execute(json!({"action":"compare_actors", "url":format!("{base}/object"), "missing_url":format!("{base}/missing"), "actor_a":"a", "actor_b":"b"}), ctx).await.unwrap();
    let result: Value = serde_json::from_str(&output.output).unwrap();
    assert_eq!(result["complete"], false);
    assert_eq!(result["rate_limited"], true);
    assert_eq!(result["observations"].as_array().unwrap().len(), 1);
    assert!(
        server.await.unwrap(),
        "no further request should follow a 429"
    );
}

#[tokio::test]
async fn cookie_jars_are_isolated_by_agent_session_and_origin() {
    let tool = HttpFlowTool::new();
    let first = tool
        .get_session_cookies("agent-a", "default", "https://one.example/path")
        .await
        .unwrap();
    first
        .write()
        .await
        .insert("session".into(), "owned-a".into());
    let same = tool
        .get_session_cookies("agent-a", "default", "https://one.example/other")
        .await
        .unwrap();
    let other_agent = tool
        .get_session_cookies("agent-b", "default", "https://one.example/path")
        .await
        .unwrap();
    let other_origin = tool
        .get_session_cookies("agent-a", "default", "https://two.example/path")
        .await
        .unwrap();
    assert_eq!(
        same.read().await.get("session").map(String::as_str),
        Some("owned-a")
    );
    assert!(other_agent.read().await.is_empty());
    assert!(other_origin.read().await.is_empty());
    tool.clear_session("default", "agent-a").await.unwrap();
    assert!(
        tool.get_session_cookies("agent-a", "default", "https://one.example")
            .await
            .unwrap()
            .read()
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn oversized_response_is_rejected_while_reading() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/large", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        let _n = socket.read(&mut request).await.unwrap();
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_RESPONSE_SIZE + 1
        );
        socket.write_all(headers.as_bytes()).await.unwrap();
        let _ = socket.write_all(&vec![b'x'; MAX_RESPONSE_SIZE + 1]).await;
    });
    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "httpflow-size-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let error = tool.execute(json!({"url": url}), ctx).await.unwrap_err();
    assert!(error.to_string().contains("exceeds"));
    server.await.unwrap();
}

#[tokio::test]
async fn csrf_fetch_uses_the_supplied_authentication_header() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/form", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let n = socket.read(&mut request).await.unwrap();
        let body = "<input name=\"_token\" value=\"fixture-token\">";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request[..n]).to_ascii_lowercase()
    });
    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "csrf-header-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let output = tool
        .execute(
            json!({"action":"get_csrf", "url":url, "headers":{"Authorization":"Bearer fixture"}}),
            ctx,
        )
        .await
        .unwrap();
    assert!(output.output.contains("fixture-token"));
    assert!(
        server
            .await
            .unwrap()
            .contains("authorization: bearer fixture")
    );
}

#[tokio::test]
async fn redirects_are_processed_by_the_tool_not_reqwest() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = vec![0; 4096];
            let size = socket.read(&mut data).await.unwrap();
            let request = String::from_utf8_lossy(&data[..size]).into_owned();
            let end = request.starts_with("GET /end ");
            requests.push(request);
            let response = if end {
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            } else {
                "HTTP/1.1 302 Found\r\nLocation: /end\r\nSet-Cookie: sid=owned; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            socket.write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    let tool = HttpFlowTool::new();
    let context = || ToolContext {
        session_id: "httpflow-redirect-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let no_follow = tool
        .execute(
            json!({"url": format!("{base}/start"), "follow_redirects": false}),
            context(),
        )
        .await
        .unwrap();
    assert!(no_follow.output.starts_with("HTTP 302"));
    assert!(no_follow.output.contains("Cookie names set: sid"));
    assert!(!no_follow.output.contains("sid=owned"));
    let conflict = tool
        .execute(
            json!({"url": format!("{base}/start"), "headers":{"Cookie":"sid=explicit"}}),
            context(),
        )
        .await
        .expect_err("reject explicit cookie with stored cookies");
    assert!(conflict.to_string().contains("already has stored cookies"));
    assert!(!conflict.to_string().contains("sid=explicit"));
    let followed = tool
            .execute(
                json!({"url": format!("{base}/start"), "follow_redirects": true, "headers":{"Host":"fixture.local"}}),
                context(),
            )
            .await
            .unwrap();
    assert!(followed.output.starts_with("HTTP 200"));
    let requests = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert!(requests[0].starts_with("GET /start "));
    assert!(requests[1].starts_with("GET /start "));
    assert!(requests[2].starts_with("GET /end "));
    assert_eq!(
        requests[2]
            .to_ascii_lowercase()
            .matches("\r\ncookie:")
            .count(),
        1
    );
    assert!(
        requests[2]
            .to_ascii_lowercase()
            .contains("cookie: sid=owned")
    );
}

#[tokio::test]
async fn cross_origin_redirect_does_not_forward_session_credentials() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination_url = format!("http://{}/end", destination.local_addr().unwrap());
    let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source_url = format!("http://{}/start", source.local_addr().unwrap());
    let source_task = tokio::spawn(async move {
        let (mut socket, _) = source.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let _n = socket.read(&mut bytes).await.unwrap();
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {destination_url}\r\nSet-Cookie: sid=private; Path=/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let destination_task = tokio::spawn(async move {
        let (mut socket, _) = destination.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let n = socket.read(&mut bytes).await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes[..n]).to_ascii_lowercase()
    });
    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "httpflow-cross-origin-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let output = tool.execute(json!({"url":source_url, "headers":{"Authorization":"Bearer controlled-test", "X-Api-Key":"controlled-key"}}), ctx).await.unwrap();
    assert!(output.output.starts_with("HTTP 200"));
    source_task.await.unwrap();
    let request = destination_task.await.unwrap();
    assert!(!request.contains("authorization:"));
    assert!(!request.contains("x-api-key:"));
    assert!(!request.contains("cookie:"));
}

#[test]
fn xssi_prefix_stripping_requires_the_full_framing() {
    // The canonical Google-style framing: prefix + newline.
    assert_eq!(
        strip_xssi_prefix(")]}'\n[[\"wrb.fr\",1]]"),
        Some("[[\"wrb.fr\",1]]")
    );
    // The comma variant and CRLF line endings occur in the wild.
    assert_eq!(strip_xssi_prefix(")]}',\n{\"a\":1}"), Some("{\"a\":1}"));
    assert_eq!(strip_xssi_prefix(")]}'\r\n[1]"), Some("[1]"));
    // No line break after the bytes: not XSSI framing, leave it alone.
    assert_eq!(strip_xssi_prefix(")]}' {\"a\":1}"), None);
    assert_eq!(strip_xssi_prefix(")]}'"), None);
    // Ordinary bodies are untouched.
    assert_eq!(strip_xssi_prefix("{\"a\":1}"), None);
    assert_eq!(strip_xssi_prefix(""), None);
    assert_eq!(strip_xssi_prefix(")]}"), None);
}

#[tokio::test]
async fn xssi_framed_responses_are_normalised_and_plain_ones_untouched() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let n = socket.read(&mut bytes).await.unwrap();
            let request = String::from_utf8_lossy(&bytes[..n]).to_ascii_lowercase();
            let body: &[u8] = if request.starts_with("get /xssi ") {
                b")]}'\n[[\"wrb.fr\",\"fixture-payload\"]]"
            } else {
                b"{\"plain\":true}"
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
        }
    });
    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "xssi-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let framed = tool
        .execute(json!({"url": format!("{base}/xssi")}), ctx.clone())
        .await
        .unwrap();
    assert!(framed.output.contains("XSSI prefix stripped"), "{framed:?}");
    assert!(framed.output.contains("[[\"wrb.fr\",\"fixture-payload\"]]"));
    assert!(
        !framed.output.contains(")]}'"),
        "the displayed body must not retain the prefix: {}",
        framed.output
    );
    let plain = tool
        .execute(json!({"url": format!("{base}/plain")}), ctx)
        .await
        .unwrap();
    assert!(!plain.output.contains("XSSI"));
    assert!(plain.output.contains("{\"plain\":true}"));
    server.await.unwrap();
}

#[tokio::test]
async fn imported_cookies_attach_to_their_origin_only() {
    // One fixture server per origin; each captures the Cookie header
    // of the single request it receives.
    async fn capture_cookie_header(
        listener: tokio::net::TcpListener,
    ) -> tokio::task::JoinHandle<String> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut reader = tokio::io::BufReader::new((&mut socket).take(8192));
                let mut bytes = Vec::new();
                loop {
                    let read = reader.read_until(b'\n', &mut bytes).await.unwrap();
                    assert!(read > 0, "truncated fixture request");
                    if bytes.ends_with(b"\r\n\r\n") {
                        break bytes;
                    }
                }
            })
            .await
            .expect("fixture request headers timed out");
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
            String::from_utf8_lossy(&bytes).to_ascii_lowercase()
        })
    }
    let origin_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_a = format!("http://{}", origin_a.local_addr().unwrap());
    let origin_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_b = format!("http://{}", origin_b.local_addr().unwrap());
    let capture_a = capture_cookie_header(origin_a).await;
    let capture_b = capture_cookie_header(origin_b).await;

    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "import-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    // Seed the session from both input shapes at once: a name/value
    // list and a raw Cookie header, as a browser export provides.
    let imported = tool
        .execute(
            json!({"action": "import_cookies", "session": "browser-actor",
                   "url": format!("{base_a}/account"),
                   "import_cookies": [{"name": "sid", "value": "imported-secret-a"}],
                   "cookie_header": "pref=dark; theme=light"}),
            ctx.clone(),
        )
        .await
        .unwrap();
    // The confirmation names cookies; it must never carry a value.
    assert!(imported.output.contains("sid"));
    assert!(imported.output.contains("pref"));
    assert!(
        !imported.output.contains("imported-secret-a"),
        "import confirmation leaked a cookie value: {}",
        imported.output
    );

    tool.execute(
        json!({"url": format!("{base_a}/api/me"), "session": "browser-actor"}),
        ctx.clone(),
    )
    .await
    .unwrap();
    tool.execute(
        json!({"url": format!("{base_b}/api/me"), "session": "browser-actor"}),
        ctx,
    )
    .await
    .unwrap();

    let request_a = capture_a.await.unwrap();
    assert!(
        request_a.contains("cookie:") && request_a.contains("sid=imported-secret-a"),
        "imported cookies must attach to their origin: {request_a}"
    );
    assert!(request_a.contains("pref=dark"));
    let request_b = capture_b.await.unwrap();
    assert!(
        !request_b.contains("cookie:"),
        "imported cookies must never leak cross-origin: {request_b}"
    );
}

#[tokio::test]
async fn import_cookies_rejects_unsafe_or_missing_input() {
    let tool = HttpFlowTool::new();
    let context = || ToolContext {
        session_id: "import-invalid".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let base = json!({"action": "import_cookies", "url": "https://fixture.example/app"});
    // A capture with no cookies is a valid no-op, not a malformed tool call.
    let output = tool.execute(base.clone(), context()).await.unwrap();
    assert!(output.output.contains("Imported 0 cookie(s)"));
    // An explicitly supplied empty capture is valid and clears the jar.
    let mut empty_list = base.clone();
    empty_list["import_cookies"] = json!([]);
    let output = tool.execute(empty_list, context()).await.unwrap();
    assert!(output.output.contains("Imported 0 cookie(s)"));
    let mut empty_header = base.clone();
    empty_header["cookie_header"] = json!(" ; ");
    let output = tool.execute(empty_header, context()).await.unwrap();
    assert!(output.output.contains("Imported 0 cookie(s)"));
    // A name that would corrupt the hand-built Cookie header.
    let mut bad_name = base.clone();
    bad_name["cookie_header"] = json!("bad name=value");
    let error = tool.execute(bad_name, context()).await.unwrap_err();
    assert!(error.to_string().contains("not a valid cookie name"));
    // A value carrying a header separator.
    let mut bad_value = base.clone();
    bad_value["import_cookies"] = json!([{"name": "sid", "value": "a; injected=1"}]);
    let error = tool.execute(bad_value, context()).await.unwrap_err();
    assert!(error.to_string().contains("cannot be stored safely"));
    assert!(
        !error.to_string().contains("injected=1"),
        "errors must not echo cookie values: {error}"
    );
    // A malformed Cookie header entry.
    let mut no_equals = base.clone();
    no_equals["cookie_header"] = json!("justaname");
    assert!(tool.execute(no_equals, context()).await.is_err());
    // Credentials embedded in the binding URL are refused.
    let mut cred_url = base.clone();
    cred_url["url"] = json!("https://user:pass@fixture.example/app");
    cred_url["cookie_header"] = json!("sid=x");
    assert!(tool.execute(cred_url, context()).await.is_err());
}

#[test]
fn test_is_redirect() {
    assert!(is_redirect(301));
    assert!(is_redirect(302));
    assert!(is_redirect(303));
    assert!(is_redirect(307));
    assert!(is_redirect(308));
    assert!(!is_redirect(200));
    assert!(!is_redirect(404));
}

#[test]
fn test_status_text() {
    assert_eq!(status_text(200), "OK");
    assert_eq!(status_text(301), "Moved Permanently");
    assert_eq!(status_text(404), "Not Found");
}

#[test]
fn test_truncate_body() {
    assert_eq!(truncate_body("hello", 10), "hello");
    assert_eq!(truncate_body("hello world", 5), "...\n\n"[..5]);
}

#[test]
fn test_strip_style_script() {
    // A style block and a script block are replaced by markers that
    // name the bytes removed; the visible text survives verbatim.
    let body = "<html><head><style>body{color:red}</style></head>\
        <body>hello<script>var x = 1;</script>world</body></html>";
    let stripped = strip_style_script(body);
    assert!(stripped.contains("hello"));
    assert!(stripped.contains("world"));
    assert!(!stripped.contains("color:red"));
    assert!(stripped.contains("excerpt: var x = 1;"));
    assert!(stripped.contains("[stripped <style> block: 15 chars removed]"));
    assert!(stripped.contains("[stripped <script> block: 10 chars removed; excerpt:"));
    // Case-insensitive tags, attributes on the open tag, unclosed tail.
    let mixed = "<STYLE type=\"text/css\">a{}</STYLE>keep<SCRIPT src=\"x.js\">";
    let stripped = strip_style_script(mixed);
    assert!(stripped.contains("keep"));
    assert!(!stripped.contains("a{}"));
    assert!(stripped.contains("[stripped <style> block: 3 chars removed]"));
    assert!(stripped.contains("[stripped <script> block:"));
    // No blocks: the body passes through unchanged.
    assert_eq!(strip_style_script("plain text"), "plain text");
}

#[test]
fn test_default_display_body_cap_is_8k() {
    assert_eq!(DEFAULT_DISPLAY_BODY_CHARS, 8192);
}

#[test]
fn test_parse_cookies() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "set-cookie",
        "session=abc123; Path=/; HttpOnly".parse().unwrap(),
    );
    let cookies = HttpFlowTool::parse_cookies_from_headers(&headers);
    assert_eq!(cookies.0.get("session"), Some(&"abc123".to_string()));
}

#[test]
fn test_extract_csrf_from_input() {
    let tool = HttpFlowTool::new();
    let html = r#"<html><body>
            <form method="POST">
                <input type="hidden" name="_token" value="abc123xyz">
            </form>
        </body></html>"#;
    let token = tool.extract_csrf_token(html, None);
    assert_eq!(token.as_deref(), Some("abc123xyz"));
}

#[test]
fn test_extract_csrf_from_meta() {
    let tool = HttpFlowTool::new();
    let html = r#"<html><head>
            <meta name="csrf-token" content="meta_token_456">
        </head><body></body></html>"#;
    let token = tool.extract_csrf_token(html, None);
    assert_eq!(token.as_deref(), Some("meta_token_456"));
}

#[tokio::test]
async fn set_auth_attaches_the_stored_credential_without_retyping_it() {
    // Regression (v1.1.36 skills test): an agent re-typed a ~700-char
    // admin JWT through shell commands three times, mangled it, and
    // lost the admin path to "invalid signature". A credential is
    // captured once — from a file, byte-exact — and afterwards
    // referenced by session only.
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen_auth = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_auth_server = seen_auth.clone();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut reader = tokio::io::BufReader::new((&mut socket).take(8192));
            let mut bytes = Vec::new();
            loop {
                let read = reader.read_until(b'\n', &mut bytes).await.unwrap();
                assert!(read > 0, "truncated fixture request");
                if bytes.ends_with(b"\r\n\r\n") {
                    break bytes;
                }
            }
        })
        .await
        .expect("fixture request headers timed out");
        let request = String::from_utf8_lossy(&bytes).to_string();
        for line in request.lines() {
            if line.to_ascii_lowercase().starts_with("authorization:") {
                *seen_auth_server.lock().unwrap() = line
                    .split_once(':')
                    .map(|(_, v)| v.trim().to_string())
                    .unwrap_or_default();
            }
        }
        let body = "ok";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    });

    // A long token with characters that shell heredocs and re-typing
    // corrupt in practice.
    let token = format!("eyJ{}.sig-_{}", "a".repeat(650), "b".repeat(40));
    let dir = tempfile::tempdir().unwrap();
    let token_path = dir.path().join("admin.jwt");
    std::fs::write(&token_path, format!("{token}\n")).unwrap();

    let tool = HttpFlowTool::new();
    let ctx = ToolContext {
        session_id: "auth-fixture".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };
    let stored = tool
        .execute(
            json!({"action": "set_auth", "session": "admin", "url": format!("{base}/login"),
                   "auth_token_file": token_path.display().to_string()}),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(
        !stored.output.contains(&token),
        "the stored credential must never be echoed back"
    );

    tool.execute(
        json!({"action": "request", "session": "admin", "url": format!("{base}/api/Users")}),
        ctx,
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(
        seen_auth.lock().unwrap().as_str(),
        format!("Bearer {token}"),
        "the stored credential must reach the server byte-exact"
    );
}

#[test]
fn cross_subdomain_cookies_attach_by_declared_domain() {
    // A capture whose Domain attribute was `.example.com` must attach on the
    // sibling subdomain, not only on the origin the capture happened to use.
    let cookie = DomainCookie {
        name: "sid".into(),
        value: "abc".into(),
        domain: ".example.com".into(),
    };
    assert!(cookie.matches_host("kdrive.example.com"));
    assert!(cookie.matches_host("example.com"));
    assert!(cookie.matches_host("a.b.example.com"));
    // A bare domain in the capture means the same thing as a dotted one.
    let bare = DomainCookie {
        name: "sid".into(),
        value: "abc".into(),
        domain: "example.com".into(),
    };
    assert!(bare.matches_host("kdrive.example.com"));
    // Suffix collisions must not match: `notexample.com` is a different site.
    assert!(!cookie.matches_host("notexample.com"));
    assert!(!cookie.matches_host("example.com.evil.test"));
    assert!(!cookie.matches_host("other.test"));
}

#[test]
fn rotation_is_a_changed_value_not_a_reissued_name() {
    // Renewing an expiry re-sends the same value: not a rotation. A changed
    // value is what means "this session was re-issued".
    let prior = HashMap::from([("sid".to_string(), "same".to_string())]);
    let resent = HashMap::from([("sid".to_string(), "same".to_string())]);
    let (names, rotated) = HttpFlowTool::rotate_set_cookie_names(&prior, &resent);
    assert_eq!(names, vec!["sid".to_string()]);
    assert!(rotated.is_empty(), "a re-sent value is not a rotation");

    let replaced = HashMap::from([("sid".to_string(), "different".to_string())]);
    let (_, rotated) = HttpFlowTool::rotate_set_cookie_names(&prior, &replaced);
    assert_eq!(rotated, vec!["sid".to_string()]);

    // First sight of a cookie is not a rotation: nothing was replaced.
    let (names, rotated) = HttpFlowTool::rotate_set_cookie_names(&HashMap::new(), &replaced);
    assert_eq!(names, vec!["sid".to_string()]);
    assert!(
        rotated.is_empty(),
        "a first-issued cookie is not a rotation"
    );
}

#[test]
fn identity_hint_prefers_account_fields_and_stays_short() {
    assert_eq!(
        extract_identity_hint(r#"{"id":3489657,"name":"Example User"}"#).as_deref(),
        Some("id=3489657")
    );
    // A wrapper names which object the identity came from.
    assert_eq!(
        extract_identity_hint(r#"{"data":{"login":"owner@example.test"}}"#).as_deref(),
        Some("data.login=owner@example.test")
    );
    // Nothing account-shaped: report nothing rather than a random field.
    assert_eq!(extract_identity_hint(r#"{"ok":true}"#), None);
    assert_eq!(extract_identity_hint("not json"), None);
    let long = format!(r#"{{"email":"{}"}}"#, "a".repeat(400));
    let hint = extract_identity_hint(&long).expect("email is account-shaped");
    assert!(
        hint.chars().count() <= 128,
        "an identity hint must stay quotable: {hint}"
    );
}

/// Regression: the `expired_or_superseded` diagnosis must not fire for
/// unauthenticated sessions.
///
/// The diagnosis claims "the previous 2xx proved this session was
/// authenticated". If the session held no credential, that premise is false —
/// an unauthenticated host returning 200 on a public path and 403 on a private
/// one is an ordinary access decision, not a session transition. Reporting it
/// as expired credentials invalidates a perfectly good authorization control
/// (observed live during a hunt: a public page 200 followed by a 403 on a
/// private endpoint produced this false diagnostic).
#[tokio::test]
async fn session_transition_requires_a_credential_on_the_previous_request() {
    let tool = HttpFlowTool::new();
    let names: Vec<String> = Vec::new();
    let rotated: Vec<String> = Vec::new();

    // Unauthenticated 200 → 403 must NOT be read as a session event.
    assert!(
        tool.record_observation(
            "s",
            "sess",
            "https://u.example",
            200,
            &names,
            &rotated,
            false
        )
        .await
        .is_none()
    );
    assert!(
        tool.record_observation(
            "s",
            "sess",
            "https://u.example",
            403,
            &names,
            &rotated,
            false
        )
        .await
        .is_none(),
        "an unauthenticated 2xx→403 is an access decision, not an expired session"
    );

    // Credentialed 200 → 403 IS a session transition.
    assert!(
        tool.record_observation(
            "s2",
            "sess",
            "https://a.example",
            200,
            &names,
            &rotated,
            true
        )
        .await
        .is_none()
    );
    let state = tool
        .record_observation(
            "s2",
            "sess",
            "https://a.example",
            403,
            &names,
            &rotated,
            true,
        )
        .await;
    assert!(
        state
            .as_deref()
            .is_some_and(|s| s.contains("expired_or_superseded")),
        "a credentialed 2xx→403 must still report the session transition: {state:?}"
    );

    // A credentialed request following an *unauthenticated* 2xx is not a
    // transition either: the earlier 2xx proved nothing about a session.
    assert!(
        tool.record_observation(
            "s3",
            "sess",
            "https://b.example",
            200,
            &names,
            &rotated,
            false
        )
        .await
        .is_none()
    );
    assert!(
        tool.record_observation(
            "s3",
            "sess",
            "https://b.example",
            403,
            &names,
            &rotated,
            true
        )
        .await
        .is_none(),
        "the baseline request itself must have been credentialed"
    );
}

#[test]
fn strip_style_script_single_pass_equivalence_fixtures() {
    // Case-insensitive tags, attributes, and interleaved text.
    assert_eq!(
        strip_style_script("a<SCRIPT src=\"x.js\">var m=1;</ScRiPt>b"),
        "a\n[stripped <script> block: 8 chars removed; excerpt: var m=1; — raw:true for the full body]\nb"
    );
    assert_eq!(
        strip_style_script("a<style type=\"text/css\">.x{}</STYLE>b"),
        "a\n[stripped <style> block: 4 chars removed]\nb"
    );
    // Unclosed block is cut at the body end; unclosed open tag likewise.
    assert_eq!(
        strip_style_script("keep<script>never closed"),
        "keep\n[stripped <script> block: 12 chars removed; excerpt: never closed — raw:true for the full body]\n"
    );
    assert_eq!(
        strip_style_script("keep<script src=\"x\""),
        "keep\n[stripped <script> block: unclosed]\n"
    );
    // A close tag for the other element does not end the block, and a
    // nested-looking open tag inside content is content, not a new block.
    let nested = strip_style_script("<script>a</style>b<script>c</script>tail");
    assert!(nested.ends_with("tail"), "{nested}");
    assert_eq!(nested.matches("[stripped <script> block:").count(), 1);
    // Non-ASCII text around blocks survives byte-exact.
    assert_eq!(
        strip_style_script("héllo→<style>.x{}</style>wörld"),
        "héllo→\n[stripped <style> block: 4 chars removed]\nwörld"
    );
    // No blocks: identity, including stray angle brackets.
    assert_eq!(
        strip_style_script("1 < 2 and <b>bold</b>"),
        "1 < 2 and <b>bold</b>"
    );
    assert_eq!(strip_style_script(""), "");
}

#[test]
fn strip_style_script_many_small_blocks() {
    // The quadratic shape: thousands of small blocks in one body. Every
    // block is stripped, every text run kept, in order.
    let mut body = String::new();
    for i in 0..2_000 {
        body.push_str(&format!("t{i}<script>s{i}</script>"));
    }
    body.push_str("end");
    let stripped = strip_style_script(&body);
    assert!(stripped.contains("excerpt: s1999"));
    assert!(stripped.starts_with("t0\n[stripped <script> block:"));
    assert!(stripped.contains("t1999\n[stripped <script> block:"));
    assert!(stripped.ends_with("end"));
    assert_eq!(stripped.matches("[stripped <script> block:").count(), 2_000);
}

#[test]
fn redirect_chain_budget_is_total_not_per_hop() {
    use std::time::{Duration, Instant};
    // Default / zero / cap semantics preserved.
    assert_eq!(request_timeout_budget(None), Duration::from_secs(60));
    assert_eq!(request_timeout_budget(Some(0)), Duration::from_secs(60));
    assert_eq!(request_timeout_budget(Some(30)), Duration::from_secs(30));
    assert_eq!(
        request_timeout_budget(Some(9_999)),
        Duration::from_secs(120)
    );

    // Hop shares shrink against one deadline and exhaust exactly at it:
    // ten hops cannot each spend the full budget.
    let start = Instant::now();
    let deadline = start + request_timeout_budget(Some(120));
    assert_eq!(
        remaining_budget(deadline, start + Duration::from_secs(119)),
        Some(Duration::from_secs(1))
    );
    assert_eq!(remaining_budget(deadline, deadline), None);
    assert_eq!(
        remaining_budget(deadline, deadline + Duration::from_secs(600)),
        None
    );
}

#[test]
fn header_lines_keep_duplicates_and_cookie_attributes_redacted() {
    let lines = format_response_header_lines(
        [
            (
                "set-cookie".to_string(),
                "sid=secret-value; Path=/; Secure; HttpOnly; SameSite=Lax".to_string(),
            ),
            ("set-cookie".to_string(), "pref=dark; Path=/".to_string()),
            (
                "content-security-policy".to_string(),
                "default-src 'self'".to_string(),
            ),
            (
                "access-control-allow-origin".to_string(),
                "https://app.example".to_string(),
            ),
            ("x-custom".to_string(), "one".to_string()),
            ("x-custom".to_string(), "two".to_string()),
        ]
        .into_iter(),
    );
    assert_eq!(lines.len(), 6);
    assert!(lines[0].contains("sid=<redacted sha256:"), "{}", lines[0]);
    assert!(
        lines[0].contains("Secure; HttpOnly; SameSite=Lax"),
        "{}",
        lines[0]
    );
    assert!(!lines[0].contains("secret-value"), "{}", lines[0]);
    assert!(
        lines[1].starts_with("set-cookie: pref=<redacted"),
        "{}",
        lines[1]
    );
    assert!(lines[2].contains("content-security-policy"), "{}", lines[2]);
    assert!(
        lines[3].contains("access-control-allow-origin"),
        "{}",
        lines[3]
    );
    assert_eq!(lines[4], "x-custom: one");
    assert_eq!(lines[5], "x-custom: two");
}
