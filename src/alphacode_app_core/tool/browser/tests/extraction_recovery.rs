use super::*;

#[test]
fn text_dump_format_uses_isolated_evaluate_inner_text() {
    // Explicit text_dump must not go through the bridge's own text
    // extraction (script/style noise); it reads innerText directly in
    // the isolated world, like the automatic fallback.
    let input = browser_input(json!({"action": "get_content", "format": "text_dump", "tab_id": 7}));
    let (wire, params, _) = bridge_request("get_content", &input).unwrap();
    assert_eq!(wire, "evaluate");
    assert_eq!(params["pageWorld"], false);
    assert_eq!(params["tabId"], 7);
    assert!(params.get("format").is_none(), "{params}");
    assert!(params.get("maxChars").is_none(), "{params}");
    let script = params["script"].as_str().expect("script");
    assert!(script.contains("innerText"), "{script}");
    assert!(explicit_text_dump(&input));
    assert!(!explicit_text_dump(&browser_input(
        json!({"action": "get_content", "format": "text"})
    )));
}

#[test]
fn html_then_extract_requests_a_larger_bounded_bridge_cap() {
    // The bridge clamps the raw document at maxChars before local
    // extraction; asking for only the caller's limit would spend it on
    // head/script/style markup. text/markdown ask for 4x (bounded),
    // while html/annotated keep the caller's exact cap.
    for format in ["text", "markdown", "md"] {
        let input =
            browser_input(json!({"action": "get_content", "format": format, "max_length": 1000}));
        let (wire, params, _) = bridge_request("get_content", &input).unwrap();
        assert_eq!(wire, "getContent");
        assert_eq!(params["format"], "html", "{format}");
        assert_eq!(params["maxChars"], 4000, "{format}");
    }
    for format in ["html", "annotated"] {
        let input =
            browser_input(json!({"action": "get_content", "format": format, "max_length": 1000}));
        let (_, params, _) = bridge_request("get_content", &input).unwrap();
        assert_eq!(params["maxChars"], 1000, "{format}");
    }
    // Bounded: never more than 4x the hard content ceiling.
    assert_eq!(html_extraction_bridge_cap(usize::MAX), 120_000);
    assert_eq!(html_extraction_bridge_cap(30_000), 120_000);
    assert_eq!(html_extraction_bridge_cap(0), 0);
}

#[test]
fn text_dump_is_not_rewritten_by_readable_extraction() {
    let input = browser_input(json!({"action": "get_content", "format": "text_dump"}));
    let mut result = json!({"content": "<html><body>raw</body></html>"});
    extract_readable_content(&mut result, &input);
    assert_eq!(result["content"], "<html><body>raw</body></html>");
}

#[test]
fn empty_structured_content_triggers_fallback() {
    assert!(content_is_empty(&json!({"content": ""})));
    assert!(content_is_empty(&json!({"content": "  \n "})));
    assert!(content_is_empty(&json!({"title": "x"})));
    assert!(content_is_empty(&json!([{"content": ""}, {"text": " "}])));
    assert!(!content_is_empty(&json!({"content": "evidence"})));
    assert!(!content_is_empty(
        &json!([{"content": ""}, {"content": "frame text"}])
    ));
}

#[test]
fn text_dump_fallback_targets_same_tab_in_isolated_world() {
    let source = json!({"tabId": 9, "frameId": 2, "format": "annotated"});
    let params = text_dump_params(&source, 1234);
    assert_eq!(params["tabId"], 9);
    assert_eq!(params["frameId"], 2);
    // Isolated world: page CSP must not be able to block the fallback.
    assert_eq!(params["pageWorld"], false);
    let script = params["script"].as_str().expect("script");
    assert!(script.contains("innerText"), "{script}");
    // No bare textContent fallback (script/style noise); the fallback
    // clone strips those subtrees first.
    assert!(!script.contains("|| root.textContent"), "{script}");
    assert!(
        script.contains("querySelectorAll('script,style,noscript,template')"),
        "{script}"
    );
    assert!(script.contains("clone.textContent"), "{script}");
    assert!(script.contains("1234"), "{script}");
}

#[test]
fn text_dump_result_normalizes_to_content_shape() {
    let eval = json!({"result": {"title": "T", "url": "https://example.test/",
        "contentType": "text/html", "readyState": "complete", "text": "body text"},
        "type": "object"});
    let dump = text_dump_result(&eval, &json!({"tabId": 3})).expect("dump");
    assert_eq!(dump["format"], "text_dump");
    assert_eq!(dump["content"], "body text");
    assert_eq!(dump["tabId"], 3);
    assert!(text_dump_result(&json!({"result": null}), &json!({})).is_none());
}

#[test]
fn fallback_annotation_records_reason() {
    let mut dump = json!({"content": "x"});
    annotate_extraction_fallback(&mut dump, "bridge said no");
    assert_eq!(dump["extractionFallback"], true);
    assert_eq!(dump["extractionFallbackReason"], "bridge said no");
}

#[test]
fn force_recover_and_network_log_are_wired() {
    assert!(KNOWN_ACTIONS.contains(&"force_recover"));
    assert!(KNOWN_ACTIONS.contains(&"network_log"));
    assert_eq!(normalize_action("recover_tab"), "force_recover");
    assert_eq!(normalize_action("get_network_log"), "network_log");
    // Reloading a tab is a mutation: it must be tab-scoped (never the
    // user's active tab by default) and never auto-retried.
    assert!(TAB_SCOPED_MUTATING_ACTIONS.contains(&"force_recover"));
    assert!(!RETRYABLE_ACTIONS.contains(&"force_recover"));
    assert!(RETRYABLE_ACTIONS.contains(&"network_log"));

    let input = browser_input(json!({"action": "network_log", "tab_id": 5,
        "url": "/api/", "max_length": 10}));
    let (wire, params, _) = bridge_request("network_log", &input).unwrap();
    assert_eq!(wire, "getNetworkLog");
    assert_eq!(params["tabId"], 5);
    assert_eq!(params["urlIncludes"], "/api/");
    assert_eq!(params["limit"], 10);
}

#[test]
fn network_log_render_states_headers_are_not_captured() {
    let rendered = format_network_log_result(&json!({"entries": [
        {"method": "GET", "statusCode": 403, "stage": "completed",
         "url": "https://example.test/api"}
    ]}));
    assert!(rendered.contains("GET 403 completed https://example.test/api"));
    assert!(rendered.contains("does not capture request/response headers"));
}

#[test]
fn extraction_error_hint_names_recovery_routes() {
    let error = enrich_browser_error(
        "get_content",
        anyhow::anyhow!("Browser bridge action 'getContent' failed: no response"),
    );
    let message = error.to_string();
    assert!(message.contains("force_recover"), "{message}");
    assert!(message.contains("network_log"), "{message}");
    assert!(message.contains("text_dump"), "{message}");
}
