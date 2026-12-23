use super::*;

fn browser_input(value: Value) -> BrowserInput {
    serde_json::from_value(value).expect("valid BrowserInput")
}

#[path = "tests/tab_lifecycle.rs"]
mod tab_lifecycle;

#[path = "tests/interaction_contract.rs"]
mod interaction_contract;

#[path = "tests/script_execution.rs"]
mod script_execution;

#[path = "tests/readiness_and_cookies.rs"]
mod readiness_and_cookies;

#[path = "tests/media_transfer.rs"]
mod media_transfer;

#[path = "tests/readable_content.rs"]
mod readable_content;

#[path = "tests/extraction_recovery.rs"]
mod extraction_recovery;

#[test]
fn then_not_a_function_hint_names_correct_fetch_shape() {
    let err = enrich_browser_error(
        "eval",
        anyhow::anyhow!("TypeError: (intermediate value).then is not a function"),
    )
    .to_string();
    assert!(err.contains("action='fetch'"), "{err}");
    assert!(err.contains("await r.text()"), "{err}");
}

#[test]
fn eval_error_signature_ignores_digits() {
    assert_eq!(
        eval_error_signature("TypeError at 12:34\nmore"),
        eval_error_signature("TypeError at 99:01\nother")
    );
}

#[test]
fn session_fetch_builds_isolated_evaluate_with_cookies() {
    let input: BrowserInput = serde_json::from_value(json!({
        "action": "fetch",
        "url": "https://example.test/graphql",
        "method": "POST",
        "headers": {"content-type": "application/json"},
        "body": "{\"query\":\"{ me { id } }\"}"
    }))
    .unwrap();
    let (bridge_action, params, _) = bridge_request("fetch", &input).unwrap();
    assert_eq!(bridge_action, "evaluate");
    assert_eq!(params["pageWorld"], json!(false));
    let script = params["script"].as_str().unwrap();
    assert!(script.contains("credentials: 'include'"), "{script}");
    assert!(script.contains("example.test/graphql"), "{script}");
}
