//! Interaction contract regression scenarios.
use super::*;

#[test]
fn navigation_url_alias_preserves_explicit_target() {
    let input = browser_input(json!({
        "action": "navigate_to_url", "url": "https://example.com", "tab_id": 14,
        "new_tab": false
    }));
    let (wire, params, _) = bridge_request(normalize_action(&input.action), &input).unwrap();
    assert_eq!(wire, "navigate");
    assert_eq!(params["tabId"], 14);
    assert_eq!(params["newTab"], false);
}

#[test]
fn markdown_content_alias_uses_bounded_document_extraction() {
    // `markdown`/`md` request the raw document from the bridge; the readable
    // Markdown is then produced in Rust by `readable::html_to_markdown`. The
    // previous contract forwarded `annotated` and relied on the content
    // script's text section, which stayed CSS-dominated on script-heavy
    // pages. A larger bounded bridge cap lets Rust extract readable content
    // without a script-heavy page head consuming the caller's budget.
    for format in ["markdown", "md"] {
        let input = browser_input(json!({
            "action": "get_content", "format": format, "tab_id": 14, "max_length": 1500
        }));
        let (wire, params, _) = bridge_request("get_content", &input).unwrap();
        assert_eq!(wire, "getContent");
        assert_eq!(params["format"], "html");
        assert_eq!(params["tabId"], 14);
        assert_eq!(params["maxChars"], 6000);
        assert!(params.get("textMaxChars").is_none());
    }
}

#[test]
fn model_content_aliases_use_the_browser_content_contract() {
    for (alias, expected) in [
        // Plain text is extracted in Rust from the raw document, so the
        // bridge is asked for `html` and the caller still receives text.
        ("get_page_content", "html"),
        ("getPageContent", "html"),
        (" getContent ", "html"),
        ("html", "html"),
        // Explicit `text` also round-trips through the document extraction.
        ("text", "html"),
    ] {
        let input = browser_input(json!({"action":alias,"max_length":1500}));
        let (wire, params, _) = bridge_request(normalize_action(&input.action), &input).unwrap();
        assert_eq!(wire, "getContent");
        assert_eq!(params["format"], expected, "alias {alias}");
        assert_eq!(params["maxChars"], 6000);
    }
    // `annotated` is a format, not an action alias: it keeps element
    // references and must be forwarded unchanged.
    let input = browser_input(json!({
        "action": "get_content", "format": "annotated", "max_length": 1500
    }));
    let (wire, params, _) = bridge_request("get_content", &input).unwrap();
    assert_eq!(wire, "getContent");
    assert_eq!(params["format"], "annotated");
}

#[test]
fn regression_browser_string_ids_are_forwarded_as_integers() {
    let input = browser_input(json!({
        "action": "get_content",
        "tab_id": "11",
        "window_id": "7",
        "frame_id": "0",
    }));
    let (_, params, _) = bridge_request("get_content", &input).unwrap();
    assert_eq!(params["tabId"], 11);
    assert_eq!(params["windowId"], 7);
    assert_eq!(params["frameId"], 0);
}

#[test]
fn browser_target_ids_reject_lossy_or_invalid_coercion() {
    for field in ["tab_id", "window_id", "frame_id"] {
        for value in [
            json!(""),
            json!(" 11"),
            json!("11 "),
            json!("+11"),
            json!("-1"),
            json!("11.0"),
            json!("1e1"),
            json!("9223372036854775808"),
            json!(11.5),
            json!(11.0),
            json!(-1),
            json!(true),
            json!([]),
            json!({}),
        ] {
            let mut request = json!({"action": "get_content"});
            request[field] = value.clone();
            assert!(
                serde_json::from_value::<BrowserInput>(request).is_err(),
                "invalid {field}={value} must not silently lose targeting"
            );
        }
    }
}

#[test]
fn browser_target_ids_preserve_native_values_null_and_camelcase_aliases() {
    let input = browser_input(json!({
        "action": "open", "url": "https://example.test", "tabId": "11",
        "windowId": 7, "frameId": 0,
    }));
    let (_, params, _) = bridge_request("open", &input).unwrap();
    assert_eq!(params["tabId"], 11);
    assert_eq!(params["windowId"], 7);
    assert_eq!(params["frameId"], 0);
    assert_eq!(params["newTab"], false);
    assert!(
        browser_input(json!({"action": "get_content", "tab_id": null}))
            .tab_id
            .is_none()
    );
    assert!(
        browser_input(json!({"action": "get_content"}))
            .tab_id
            .is_none()
    );
}

/// Wire names verified against the bundled extension: `back`/`forward`
/// (not goBack/goForward), `drag` (not dragAndDrop), singular cookie
/// actions (not getCookies/setCookies/deleteCookie).
#[test]
fn bridge_action_names_match_the_extension_wire_protocol() {
    let cases = [
        ("go_back", "back"),
        ("go_forward", "forward"),
        ("drag_and_drop", "drag"),
        ("get_cookies", "listCookies"),
        ("set_cookies", "setCookie"),
        ("delete_cookie", "removeCookie"),
    ];
    for (logical, wire) in cases {
        let mut value = json!({"action": logical});
        if logical == "drag_and_drop" {
            value["selector"] = json!("#src");
            value["target_selector"] = json!("#dst");
        }
        if logical == "set_cookies" {
            value["cookies"] = json!([{"name": "n", "value": "v", "domain": "example.com"}]);
        }
        if logical == "delete_cookie" {
            value["cookie_name"] = json!("n");
            value["cookie_domain"] = json!("example.com");
        }
        let input = browser_input(value);
        let (action, _, _) = bridge_request(logical, &input).expect("bridge request");
        assert_eq!(action, wire, "logical action {logical}");
    }
}

#[test]
fn press_requires_a_key() {
    let input = browser_input(json!({"action": "press"}));
    let error = bridge_request("press", &input).expect_err("missing key");
    assert!(error.to_string().contains("key is required"), "{error}");
}

/// `typeInto` in the content script never reads a `submit` param, so
/// forwarding it was a lie. The submit is now a separate native Enter
/// press issued after the text lands, so it must not be sent with `type`.
#[test]
fn type_does_not_forward_a_dead_submit_param() {
    let input = browser_input(json!({
        "action": "type",
        "text": "hello",
        "selector": "#message",
        "submit": true,
    }));
    let (action, params, _) = bridge_request("type", &input).expect("bridge request");
    assert_eq!(action, "type");
    assert_eq!(params["value"], "hello");
    assert!(params.get("text").is_none());
    assert!(
        params.get("submit").is_none(),
        "the content script ignores type/submit; the Enter press handles it"
    );
}

/// `fillForm` *does* honor a top-level `submit`, unlike `typeInto`.
#[test]
fn fill_form_forwards_submit_because_the_bridge_reads_it() {
    let input = browser_input(json!({
        "action": "fill_form",
        "fields": [{"selector": "#q", "value": "x"}],
        "submit": true,
    }));
    let (action, params, _) = bridge_request("fill_form", &input).expect("bridge request");
    assert_eq!(action, "fillForm");
    assert_eq!(params["submit"], true);
}

/// The content script clamps with `maxChars` / `textMaxChars`;
/// HTML-backed readable extraction uses a larger bridge cap, while
/// annotated output keeps the caller's exact cap.
#[test]
fn get_content_sends_the_extension_length_keys() {
    let input = browser_input(json!({
        "action": "get_content",
        "format": "text",
        "max_length": 1234,
    }));
    let (_, params, _) = bridge_request("get_content", &input).expect("bridge request");
    assert_eq!(params["maxChars"], 4936);
    assert!(params.get("maxLength").is_none());

    let annotated = browser_input(json!({
        "action": "get_content",
        "format": "annotated",
        "max_length": 999,
    }));
    let (_, params, _) = bridge_request("get_content", &annotated).expect("bridge request");
    assert_eq!(params["maxChars"], 999);
    assert_eq!(
        params["textMaxChars"], 999,
        "the annotated text section has its own cap"
    );

    // Bounded text extraction asks the bridge for the 4x markup budget while
    // raw HTML passthrough keeps the exact cap.
    let html = browser_input(json!({"action": "get_content", "format": "html"}));
    let (_, params, _) = bridge_request("get_content", &html).expect("bridge request");
    assert_eq!(params["maxChars"], MAX_BROWSER_CONTENT_CHARS);
    let plain = browser_input(json!({"action": "get_content", "format": "text"}));
    let (_, params, _) = bridge_request("get_content", &plain).expect("bridge request");
    assert_eq!(params["maxChars"], MAX_BROWSER_CONTENT_CHARS * 4);

    let oversized = browser_input(json!({
        "action": "get_content",
        "format": "text",
        "max_length": 999999
    }));
    let (_, params, _) = bridge_request("get_content", &oversized).expect("bridge request");
    assert_eq!(params["maxChars"], MAX_BROWSER_CONTENT_CHARS * 4);
}

#[test]
fn bridge_error_summaries_never_inline_a_data_url() {
    let result = json!({
        "tabId": 3,
        "method": "captureTab",
        "dataUrl": format!("data:image/png;base64,{}", "A".repeat(5_000)),
    });
    let summary = summarize_bridge_result(&result);
    assert!(summary.contains("dataUrl=<string"), "{summary}");
    assert!(!summary.contains("AAAAA"), "must not inline the payload");
}

#[test]
fn schema_action_enum_matches_known_actions() {
    let schema = BrowserTool::new().parameters_schema();
    let published = schema["properties"]["action"]["enum"]
        .as_array()
        .expect("action enum")
        .iter()
        .map(|value| value.as_str().expect("string").to_string())
        .collect::<Vec<_>>();
    let known = KNOWN_ACTIONS
        .iter()
        .map(|action| (*action).to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        published, known,
        "the published action enum and the dispatch table must not drift"
    );
}

#[test]
fn unknown_action_is_rejected_by_name() {
    let input = browser_input(json!({"action": "clik"}));
    let error = bridge_request("clik", &input).expect_err("unknown action");
    let message = error.to_string();
    assert!(
        message.contains("Unsupported browser action: 'clik'"),
        "{message}"
    );
    assert!(message.contains("Valid actions"), "{message}");
}

#[test]
fn other_playwright_style_aliases_normalize() {
    // Regression: a session failed with
    // "Unsupported browser action: 'wait_for_load'. Did you mean 'wai...".
    // A load wait is a legitimate intent and must resolve, not fail.
    assert_eq!(normalize_action("wait_for_load"), "wait");
    assert_eq!(normalize_action("wait_for_navigation"), "wait");
    assert_eq!(normalize_action("wait_for_selector"), "wait");
    assert_eq!(normalize_action("wait_for_network_idle"), "wait");
    assert!(KNOWN_ACTIONS.contains(&normalize_action("wait_for_load")));
    assert_eq!(normalize_action("evaluate"), "eval");
    assert_eq!(normalize_action("js"), "eval");
    assert_eq!(normalize_action("goto"), "open");
    assert_eq!(normalize_action("back"), "go_back");
    assert_eq!(normalize_action("forward"), "go_forward");
    assert_eq!(normalize_action("close"), "close_tab");
    assert_eq!(normalize_action("text"), "get_content");
    assert_eq!(normalize_action("press_key"), "press");
    // The canonical names must pass through untouched.
    for canonical in KNOWN_ACTIONS {
        assert_eq!(
            normalize_action(canonical),
            *canonical,
            "canonical action {canonical} must not be rewritten"
        );
    }
}

#[test]
fn unknown_action_suggests_the_canonical_name() {
    // An exact alias match.
    let via_alias = unsupported_action_message("navigate");
    assert!(via_alias.contains("Did you mean"), "{via_alias}");
    assert!(via_alias.contains("'open'"), "{via_alias}");

    // A near-miss that only the edit-distance heuristic can catch.
    let via_fuzzy = unsupported_action_message("uploa");
    assert!(via_fuzzy.contains("Did you mean"), "{via_fuzzy}");
    assert!(via_fuzzy.contains("'upload'"), "{via_fuzzy}");

    // A name with no near match still gets the full list, never a bogus
    // suggestion and never a truncated message.
    let unrelated = unsupported_action_message("zzzzzz");
    assert!(!unrelated.contains("Did you mean"), "{unrelated}");
    assert!(unrelated.contains("Valid actions"), "{unrelated}");
}

#[test]
fn drag_params_use_source_and_target_keys() {
    let input = browser_input(json!({
        "action": "drag_and_drop",
        "selector": "#src",
        "target_selector": "#dst",
    }));
    let (action, params, _) = bridge_request("drag_and_drop", &input).expect("bridge request");
    assert_eq!(action, "drag");
    assert_eq!(params["source"], "#src");
    assert_eq!(params["target"], "#dst");
}

#[test]
fn click_forwards_xy_coordinates() {
    let input = browser_input(json!({"action": "click", "x": 120, "y": 340}));
    let (_, params, _) = bridge_request("click", &input).expect("bridge request");
    assert_eq!(params["x"].as_f64(), Some(120.0));
    assert_eq!(params["y"].as_f64(), Some(340.0));
}

#[test]
fn element_not_found_gets_recovery_hint_for_click() {
    let error = enrich_browser_error(
        "click",
        anyhow::anyhow!("Browser bridge action 'click' failed: Error: Element not found"),
    );
    let message = error.to_string();
    assert!(message.contains("snapshot"));
    assert!(message.contains("interactables"));
    assert!(message.contains("copy the returned selector"), "{message}");
    assert!(
        message.contains("include_hidden"),
        "include_hidden not suggested: {message}"
    );
}

/// The index the tool prints must be the one it forwards, or the round trip
/// the output invites does not work.
#[test]
fn index_and_include_hidden_reach_the_bridge() {
    let input = browser_input(json!({
        "action": "click",
        "selector": "button",
        "index": 2,
        "include_hidden": true,
    }));
    let (_, params, _) = bridge_request("click", &input).expect("bridge request");
    assert_eq!(params["index"], json!(2));
    assert_eq!(params["includeHidden"], json!(true));

    // And absent unless asked for, so default behaviour is unchanged.
    let plain = browser_input(json!({"action": "click", "selector": "button"}));
    let (_, params, _) = bridge_request("click", &plain).expect("bridge request");
    assert!(params.get("index").is_none());
    assert!(params.get("includeHidden").is_none());
}

#[test]
fn click_requires_a_target() {
    let input = browser_input(json!({"action": "click"}));
    let error = bridge_request("click", &input).expect_err("click needs a target");
    assert!(
        error.to_string().contains("requires one of"),
        "unexpected error: {error}"
    );
}

#[test]
fn click_requires_a_selector_for_an_index() {
    let input = browser_input(json!({"action": "click", "index": 3}));
    let error = bridge_request("click", &input).expect_err("bare index is ambiguous");
    assert!(error.to_string().contains("index requires a CSS selector"));
}

#[test]
fn click_still_rejects_a_lone_x() {
    let input = browser_input(json!({"action": "click", "x": 120}));
    let error = bridge_request("click", &input).expect_err("x without y is unusable");
    assert!(error.to_string().contains("requires one of"), "{error}");
}

#[test]
fn index_is_forwarded_for_hover() {
    let input = browser_input(json!({"action": "hover", "selector": "button", "index": 2}));
    let (_, params, _) = bridge_request("hover", &input).expect("bridge request");
    assert_eq!(params["index"], json!(2));
}

#[test]
fn invalid_input_names_the_field_and_echoes_received() {
    let bad = json!({"action": "click", "x": "120"});
    let error = serde_json::from_value::<BrowserInput>(bad.clone()).expect_err("x as string");
    let message = invalid_input_error(&bad, &error).to_string();
    assert!(message.contains("Invalid browser tool input"), "{message}");
    assert!(message.contains("\"x\""), "{message}");
    assert!(message.contains("120"), "{message}");
}

/// Regression: a provider emitted `{"new_tab": "True"}` (string, capital T)
/// for a boolean flag and serde rejected the whole call with
/// `invalid type: string "True", expected a boolean`. Boolean flags accept
/// the string forms the shared coercion helpers define; genuinely invalid
/// strings still fail with the teaching error.
#[test]
fn string_booleans_are_coerced_for_browser_flags() {
    let input =
        browser_input(json!({"action": "open", "url": "https://example.test", "new_tab": "True"}));
    assert_eq!(input.new_tab, Some(true));
    let input = browser_input(json!({"action": "snapshot", "all_frames": "false"}));
    assert_eq!(input.all_frames, Some(false));
    let input = browser_input(json!({"action": "click", "selector": "button", "submit": "1"}));
    assert_eq!(input.submit, Some(true));
    let input = browser_input(json!({"action": "interactables", "includeHidden": "True"}));
    assert_eq!(input.include_hidden, Some(true));
    let input = browser_input(json!({"action": "eval", "script": "return 1", "page_world": "yes"}));
    assert_eq!(input.page_world, Some(true));
    // Native booleans are unchanged.
    let input =
        browser_input(json!({"action": "open", "url": "https://example.test", "new_tab": false}));
    assert_eq!(input.new_tab, Some(false));
}

#[test]
fn string_booleans_are_coerced_for_cookies_and_form_fields() {
    let input = browser_input(json!({
        "action": "set_cookies",
        "cookies": [{"name": "sid", "value": "v", "secure": "True", "http_only": "false"}]
    }));
    let cookies = input.cookies.expect("cookies parsed");
    assert_eq!(cookies[0].secure, Some(true));
    assert_eq!(cookies[0].http_only, Some(false));
    let input = browser_input(json!({
        "action": "fill_form",
        "fields": [{"selector": "#agree", "checked": "True"}]
    }));
    let fields = input.fields.expect("fields parsed");
    assert_eq!(fields[0].checked, Some(true));
}

#[test]
fn invalid_boolean_string_still_names_the_input_error() {
    let bad = json!({"action": "click", "selector": "button", "wait": "banana"});
    let error = serde_json::from_value::<BrowserInput>(bad.clone()).expect_err("banana bool");
    let message = invalid_input_error(&bad, &error).to_string();
    assert!(message.contains("Invalid browser tool input"), "{message}");
}

#[test]
fn empty_html_shell_suggests_snapshot() {
    let shell = format_content_result(&json!({"html": "<html lang=\"en_us\"></html>"}));
    assert!(shell.contains("action='snapshot'"));
    let html = "<html><body>Hello</body></html>";
    assert_eq!(format_content_result(&json!({"html": html})), html);
}

#[test]
fn annotate_pinned_targeting_marks_the_result_without_dropping_fields() {
    let annotated = annotate_pinned_targeting(json!({"tab": {"tabId": 5}}));
    assert_eq!(annotated["pinnedTab"], true);
    assert_eq!(annotated["tab"]["tabId"], 5);
}

/// Only idempotent reads may be retried — a retried click/type could
/// double-submit.
#[test]
fn only_idempotent_reads_are_retryable() {
    for action in [
        "click",
        "type",
        "press",
        "fill_form",
        "select",
        "drag_and_drop",
        "scroll",
        "upload",
        "eval",
        "set_cookies",
        "delete_cookie",
        "close_tab",
        "reload",
        "go_back",
        "go_forward",
    ] {
        assert!(
            !RETRYABLE_ACTIONS.contains(&action),
            "{action} must never be retried automatically"
        );
    }
    for action in [
        "status",
        "list_tabs",
        "get_active_tab",
        "list_frames",
        "get_content",
        "interactables",
        "snapshot",
        "wait",
        "get_cookies",
    ] {
        assert!(
            RETRYABLE_ACTIONS.contains(&action),
            "{action} is a read and may be retried"
        );
    }
}
