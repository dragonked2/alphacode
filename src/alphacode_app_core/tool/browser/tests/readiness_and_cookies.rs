//! Readiness and cookies regression scenarios.
use super::*;

#[test]
fn wait_rejects_an_unknown_position() {
    let input = browser_input(json!({"action": "wait", "position": "dom-stabel"}));
    let error = bridge_request("wait", &input).expect_err("typo'd position");
    assert!(error.to_string().contains("dom-stabel"), "{error}");
}

/// `wait` with nothing but `timeout_ms` must be honored locally: the
/// extension's `waitFor` resolves a targetless request against
/// `document.readyState`, which is already true, so it returned instantly.
#[test]
fn bare_timeout_wait_is_detected_as_a_fixed_delay() {
    let delay = browser_input(json!({"action": "wait", "timeout_ms": 750}));
    assert!(is_fixed_delay_wait(&delay));
    for action in [
        "reload",
        "new_tab",
        "eval",
        "wait_for_load",
        "wait_for_network_idle",
        "wait_for_selector",
    ] {
        let input = browser_input(json!({"action": action, "timeout_ms": 750}));
        assert!(!is_fixed_delay_wait(&input), "{action}");
    }

    // A target means it is a real bridge wait.
    for extra in [
        json!({"selector": "#done"}),
        json!({"text": "Done"}),
        json!({"contains": "Done"}),
        json!({"position": "dom-stable"}),
    ] {
        let mut value = json!({"action": "wait", "timeout_ms": 750});
        value
            .as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        let input = browser_input(value);
        assert!(
            !is_fixed_delay_wait(&input),
            "{extra} should not be a bare delay"
        );
    }
}

/// An explicit target still wins over the default.
#[test]
fn wait_with_a_target_keeps_the_target() {
    let input = browser_input(json!({"action": "wait", "selector": "#done"}));
    let (bridge_action, _params, _) =
        bridge_request(normalize_action("wait"), &input).expect("targeted wait");
    assert_eq!(bridge_action, "waitFor");
}

/// A bare timeout is a plain delay and must not be turned into a
/// stability wait, which would ignore the requested duration.
#[test]
fn wait_with_only_a_timeout_stays_a_plain_delay() {
    let input = browser_input(json!({"action": "wait", "timeout_ms": 500}));
    let (_bridge_action, params, _) =
        bridge_request(normalize_action("wait"), &input).expect("timed wait");
    assert!(
        params.get("position").is_none(),
        "an explicit delay must not gain a stability mode"
    );
}

#[test]
fn network_idle_alias_preserves_network_idle_mode_and_timeout() {
    let input = browser_input(json!({
        "action": "wait_for_network_idle",
        "timeout_ms": 1500
    }));
    let (bridge_action, params, _) = bridge_request("wait", &input).expect("network idle");
    assert_eq!(bridge_action, "waitForStable");
    assert_eq!(params["position"], "network-idle");
    assert_eq!(params["timeoutMs"], 1500);
}

#[test]
fn selector_wait_alias_requires_and_uses_its_selector() {
    let missing = browser_input(json!({"action": "wait_for_selector"}));
    assert!(
        bridge_request("wait", &missing)
            .unwrap_err()
            .to_string()
            .contains("requires a selector")
    );

    let input = browser_input(json!({
        "action": "wait_for_selector",
        "selector": "#ready"
    }));
    let (bridge_action, params, _) = bridge_request("wait", &input).expect("selector wait");
    assert_eq!(bridge_action, "waitFor");
    assert_eq!(params["selector"], "#ready");
}

#[test]
fn timeout_wait_alias_requires_a_duration() {
    let input = browser_input(json!({"action": "wait_for_timeout"}));
    assert!(
        bridge_request("wait", &input)
            .unwrap_err()
            .to_string()
            .contains("requires timeout_ms")
    );
}

#[test]
fn wait_uses_extension_timeout_key_and_text_alias() {
    let input = browser_input(json!({
        "action": "wait",
        "timeout_ms": 500,
        "contains": "loaded",
    }));
    let (_, params, _) = bridge_request("wait", &input).expect("bridge request");
    assert_eq!(params["timeoutMs"], 500);
    assert_eq!(params["text"], "loaded");
    assert!(params.get("timeout").is_none());
}

#[test]
fn set_cookie_params_require_a_url_or_domain() {
    let cookie = CookieInput {
        name: "sid".to_string(),
        value: "abc".to_string(),
        domain: Some("example.com".to_string()),
        path: Some("/app".to_string()),
        secure: None,
        http_only: Some(true),
        expires: Some(1_700_000_000.0),
    };
    let params = set_cookie_params(&cookie, None).expect("cookie params");
    assert_eq!(params["url"], "https://example.com/app");
    assert_eq!(params["httpOnly"], true);
    assert_eq!(params["expirationDate"], 1_700_000_000.0);

    let bare = CookieInput {
        name: "x".to_string(),
        value: "y".to_string(),
        domain: None,
        path: None,
        secure: None,
        http_only: None,
        expires: None,
    };
    assert!(set_cookie_params(&bare, None).is_err());
    let with_url = set_cookie_params(&bare, Some("https://example.com/")).expect("url params");
    assert_eq!(with_url["url"], "https://example.com/");
}

#[test]
fn cookie_action_url_prefers_explicit_url() {
    assert_eq!(
        cookie_action_url(Some("https://a.test/x"), Some("b.test"), None).as_deref(),
        Some("https://a.test/x")
    );
    assert_eq!(
        cookie_action_url(None, Some(".example.com"), Some("/sub")).as_deref(),
        Some("https://example.com/sub")
    );
    assert_eq!(cookie_action_url(None, None, None), None);
}

/// pwnfox isolates its tabs by Firefox container (contextual identity), so
/// the bridge call must carry the container's cookie store: filtering
/// `list_tabs` to one profile, and opening a new tab inside it.
#[test]
fn container_cookie_store_reaches_the_bridge() {
    let listed = browser_input(json!({
        "action": "list_tabs",
        "cookie_store_id": "firefox-container-3",
    }));
    let (_, params, _) = bridge_request("list_tabs", &listed).expect("bridge request");
    assert_eq!(params["cookieStoreId"], json!("firefox-container-3"));

    // A container-scoped new tab: `new_tab` maps to the extension's
    // `newSession`/`createTab`, which honours `cookieStoreId`.
    let opened = browser_input(json!({
        "action": "new_tab",
        "url": "https://target.example",
        "cookie_store_id": "firefox-container-3",
    }));
    let (action, params, _) = bridge_request("new_tab", &opened).expect("bridge request");
    assert_eq!(action, "newSession");
    assert_eq!(params["cookieStoreId"], json!("firefox-container-3"));

    // Absent unless asked for, so default (uncontained) behaviour is
    // unchanged.
    let plain = browser_input(json!({"action": "list_tabs"}));
    let (_, params, _) = bridge_request("list_tabs", &plain).expect("bridge request");
    assert!(params.get("cookieStoreId").is_none());
}

#[test]
fn list_cookies_explains_that_the_cookies_parameter_is_an_array() {
    let bad = json!({"action": "list_cookies", "cookies": ""});
    let error = serde_json::from_value::<BrowserInput>(bad.clone()).unwrap_err();
    assert!(
        invalid_input_error(&bad, &error)
            .to_string()
            .contains("Pass []")
    );
    browser_input(json!({"action": "list_cookies", "cookies": []}));
}

#[test]
fn get_cookies_domain_filter_reaches_the_bridge() {
    let input = browser_input(json!({"action": "get_cookies", "cookie_domain": "example.com"}));
    let (_, params, _) = bridge_request("get_cookies", &input).expect("bridge request");
    assert_eq!(params["domain"], json!("example.com"));

    // Unfiltered unless asked for, so the full-store read is a
    // deliberate choice, never the accidental default shape.
    let plain = browser_input(json!({"action": "get_cookies"}));
    let (_, params, _) = bridge_request("get_cookies", &plain).expect("bridge request");
    assert!(params.get("domain").is_none());
}

#[test]
fn get_cookies_render_honours_the_domain_filter() {
    let result = json!({"cookies": [
        {"name": "sid", "value": "a", "domain": ".example.com"},
        {"name": "pref", "value": "b", "domain": "sub.example.com"},
        {"name": "tracker", "value": "c", "domain": ".other.test"}
    ]});
    let filtered = format_cookies_result(&result, Some("example.com"));
    assert!(filtered.contains("sid="), "{filtered}");
    assert!(filtered.contains("pref="), "{filtered}");
    assert!(!filtered.contains("tracker="), "{filtered}");
    assert!(filtered.contains("2 of 3 total"), "{filtered}");

    let unfiltered = format_cookies_result(&result, None);
    assert!(unfiltered.contains("tracker="), "{unfiltered}");
    assert!(unfiltered.contains("Cookies (3 total):"), "{unfiltered}");

    let none = format_cookies_result(&result, Some("absent.test"));
    assert!(
        none.contains("No cookies found for domain filter 'absent.test'"),
        "{none}"
    );
}

fn hunt_ctx(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: String::new(),
        tool_call_id: String::new(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
    }
}

fn install_hunt_scope(session_id: &str) {
    let policy = crate::alphacode_security_core::scope_gate::ScopePolicy::from_lists(
        &["example.com".to_string()],
        &["admin.example.com".to_string()],
        true,
        &[],
        10,
        5,
    );
    crate::tool::scope::set_session_scope(session_id, Some(policy));
}

#[test]
fn hunt_mode_tab_actions_require_an_owned_tab() {
    let session = format!("hunt-tab-owned-{}", uuid::Uuid::new_v4());
    install_hunt_scope(&session);
    let ctx = hunt_ctx(&session);
    // No owned tab yet: reads and mutations refuse rather than
    // landing on the operator's active tab.
    for action in [
        "get_content",
        "snapshot",
        "eval",
        "list_cookies",
        "select_tab",
    ] {
        let input = browser_input(json!({"action": action}));
        assert!(
            hunt_tab_refusal(action, &input, &ctx).is_some(),
            "{action} without an owned tab must refuse in hunt mode"
        );
    }
    // An arbitrary tab_id is not ownership.
    let input = browser_input(json!({"action": "get_content", "tab_id": 4242}));
    assert!(hunt_tab_refusal("get_content", &input, &ctx).is_some());
    let input =
        browser_input(json!({"action": "open", "url": "https://example.com/", "tab_id": 4242}));
    assert!(hunt_tab_refusal("open", &input, &ctx).is_some());
    // Opening without a tab_id allocates an owned one; cookie actions
    // are domain-gated at the registry, not tab-gated here.
    let input = browser_input(json!({"action": "open", "url": "https://example.com/"}));
    assert!(hunt_tab_refusal("open", &input, &ctx).is_none());
    let input = browser_input(json!({"action": "get_cookies", "cookie_domain": "example.com"}));
    assert!(hunt_tab_refusal("get_cookies", &input, &ctx).is_none());
    // Once the session owns a tab, acting on it is unaffected.
    register_owned_tab(&session, &json!({"tabId": 77, "windowId": 1}));
    let input = browser_input(json!({"action": "get_content", "tab_id": 77}));
    assert!(hunt_tab_refusal("get_content", &input, &ctx).is_none());
    remember_session_tab(&session, 77);
    let input = browser_input(json!({"action": "snapshot"}));
    assert!(hunt_tab_refusal("snapshot", &input, &ctx).is_none());
    // Raw passthrough never runs in hunt mode.
    let input = browser_input(json!({"action": "provider_command"}));
    assert!(hunt_tab_refusal("provider_command", &input, &ctx).is_some());
    forget_open_tab(&session, 77);
    forget_session_tab(&session, 77);
    crate::tool::scope::clear_session_scope(&session);

    // Ordinary coding session: no ownership requirement.
    let coding = format!("coding-tab-{}", uuid::Uuid::new_v4());
    let ctx = hunt_ctx(&coding);
    let input = browser_input(json!({"action": "get_content"}));
    assert!(hunt_tab_refusal("get_content", &input, &ctx).is_none());
}

#[test]
fn hunt_mode_cookie_jar_and_tab_list_are_filtered() {
    let session = format!("hunt-filter-{}", uuid::Uuid::new_v4());
    install_hunt_scope(&session);
    let mut result = json!({"cookies": [
        {"name": "sid", "value": "a", "domain": ".example.com"},
        {"name": "api", "value": "b", "domain": "api.example.com"},
        {"name": "adm", "value": "c", "domain": "admin.example.com"},
        {"name": "bank", "value": "d", "domain": ".bank.test"},
        {"name": "nodomain", "value": "e"}
    ]});
    filter_cookies_to_scope(&mut result, &session);
    let names: Vec<&str> = result["cookies"]
        .as_array()
        .expect("cookies")
        .iter()
        .filter_map(|cookie| cookie["name"].as_str())
        .collect();
    assert_eq!(names, ["sid", "api"]);
    assert_eq!(result["omittedOutOfScopeCookies"], json!(3));

    register_owned_tab(&session, &json!({"tabId": 5}));
    let mut tabs = json!({"tabs": [
        {"tabId": 5, "url": "https://example.com/", "title": "target"},
        {"tabId": 6, "url": "https://bank.test/", "title": "operator"}
    ]});
    filter_tabs_to_owned("list_tabs", &mut tabs, &session);
    assert_eq!(tabs["tabs"].as_array().expect("tabs").len(), 1);
    assert_eq!(tabs["tabs"][0]["tabId"], json!(5));
    assert_eq!(tabs["omittedUnownedTabs"], json!(1));

    let mut active = json!({"tabId": 6, "url": "https://bank.test/"});
    filter_tabs_to_owned("get_active_tab", &mut active, &session);
    assert_eq!(active["tab"], Value::Null);
    forget_open_tab(&session, 5);
    crate::tool::scope::clear_session_scope(&session);
}
