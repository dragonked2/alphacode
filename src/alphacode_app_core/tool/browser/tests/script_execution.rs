//! Script execution regression scenarios.
use super::*;

#[test]
fn bare_eval_expression_is_auto_returned_for_legacy_bridges() {
    let script = bridge_compatible_eval_script("document.title");
    assert!(script.starts_with("(async () => {"));
    assert!(script.contains("return (\ndocument.title\n);"));
}

#[test]
fn eval_return_statement_is_preserved_inside_async_iife() {
    let script = bridge_compatible_eval_script("return 1 + 1");
    assert!(script.contains("return 1 + 1"));
    assert!(!script.contains("return (return 1 + 1)"));
}

#[test]
fn eval_top_level_await_is_preserved() {
    let script = bridge_compatible_eval_script(
        "const response = await fetch('/health'); return await response.text();",
    );
    assert!(script.contains("const response = await fetch('/health')"));
    assert!(script.contains("return await response.text()"));
}

/// A bare `await expr` must produce the awaited value.
///
/// As a statement the value is discarded, so every
/// `await fetch(u).then(r => r.text())` script silently returned `null`.
#[test]
fn eval_bare_await_returns_its_value() {
    let script = bridge_compatible_eval_script("await fetch('/v1/me').then(r => r.json())");
    assert!(
        script.contains("return (await (fetch('/v1/me').then(r => r.json())));"),
        "bare await must be returned: {script}"
    );
}

/// Explicit control flow must not be rewritten.
#[test]
fn eval_await_with_semicolon_keeps_the_author_s_flow() {
    let script = bridge_compatible_eval_script("await setup(); return state.ready");
    assert!(
        script.contains("await setup(); return state.ready"),
        "{script}"
    );
    assert!(!script.contains("return (await ("), "{script}");
}

/// `awaitSomething` is an identifier, not the `await` operator.
#[test]
fn eval_await_prefixed_identifier_is_not_treated_as_bare_await() {
    let script = bridge_compatible_eval_script("awaitAll(items)");
    assert!(
        script.contains(
            "return (
awaitAll(items)
);"
        ),
        "{script}"
    );
}

#[test]
fn eval_javascript_url_prefix_is_accepted() {
    let script = bridge_compatible_eval_script("JavaScript: return document.readyState");
    assert!(script.contains("return document.readyState"));
    assert!(!script.contains("javascript:"));
}

#[test]
fn bridge_request_wraps_eval_script_and_preserves_targeting() {
    let input = browser_input(json!({
        "action": "eval",
        "script": "return document.title",
        "page_world": true,
        "tab_id": 42,
        "frame_id": 3
    }));
    let (action, params, _) = bridge_request("eval", &input).expect("bridge request");
    assert_eq!(action, "evaluate");
    assert_eq!(params["tabId"], 42);
    assert_eq!(params["frameId"], 3);
    assert_eq!(params["pageWorld"], true);
    assert!(
        params["script"]
            .as_str()
            .expect("serialized script")
            .starts_with("(async () => {")
    );
}

#[test]
fn bridge_request_rejects_empty_eval_script() {
    let input = browser_input(json!({"action": "eval", "script": "  \n"}));
    let error = bridge_request("eval", &input).expect_err("empty script");
    assert!(error.to_string().contains("non-empty script"));
}

#[test]
fn eval_timeout_is_forwarded_with_extension_bounds() {
    for (requested, expected) in [(1, 100), (25_000, 25_000), (200_000, 120_000)] {
        let input = browser_input(
            json!({"action": "eval", "script": "document.title", "timeout_ms": requested}),
        );
        let (_, params, _) = bridge_request("eval", &input).unwrap();
        assert_eq!(params["timeoutMs"], expected);
    }
    let input = browser_input(json!({"action": "eval", "script": "document.title"}));
    let (_, params, _) = bridge_request("eval", &input).unwrap();
    assert_eq!(params["timeoutMs"], 30_000);
}

#[test]
fn eval_failures_explain_url_permissions_and_timeout_without_retrying() {
    let url = enrich_browser_error(
        "eval",
        anyhow::anyhow!("Evaluate error: TypeError: /api is not a valid URL"),
    )
    .to_string();
    assert!(url.contains("new URL(path, location.href).href"));
    let permission = enrich_browser_error(
        "eval",
        anyhow::anyhow!("Missing host permission for the tab"),
    )
    .to_string();
    assert!(permission.contains("site permissions"));
    let timeout = enrich_browser_error("eval", anyhow::anyhow!("Evaluate timed out after 10000ms"))
        .to_string();
    assert!(timeout.contains("may still have performed actions"));
    assert!(!missing_tab_error("Evaluate error: Error: no tab"));
    assert!(!missing_tab_error(
        "Browser bridge action 'evaluate' failed: Error: Evaluate error: Error: tab not found"
    ));
}

/// `press` used to be routed to `evaluate` with a hand-rolled script,
/// which assigned `el.value` directly — invisible to React-controlled
/// inputs — and could not move focus (Tab) or close a dialog (Escape).
/// The extension ships a native `press` action; use it.
#[test]
fn press_uses_the_native_key_action_not_eval() {
    let input = browser_input(json!({
        "action": "press",
        "key": "Enter",
        "selector": "#submit",
        "submit": true,
    }));
    let (action, params, _) = bridge_request("press", &input).expect("bridge request");
    assert_eq!(action, "press");
    assert_eq!(params["key"], "Enter");
    assert_eq!(params["submit"], true);
    assert_eq!(params["selector"], "#submit");
    assert!(
        params.get("script").is_none(),
        "press must not be smuggled through evaluate"
    );
}

#[test]
fn provider_command_forwards_the_callers_wire_action() {
    let input = browser_input(json!({
        "action": "provider_command",
        "provider_action": "saveAsPDF",
        "params": {"landscape": true},
    }));
    let (action, params, _) = bridge_request("provider_command", &input).expect("bridge request");
    assert_eq!(action, "saveAsPDF");
    assert_eq!(params, json!({"landscape": true}));

    let missing = browser_input(json!({"action": "provider_command"}));
    let error = bridge_request("provider_command", &missing).expect_err("no provider action");
    assert!(
        error.to_string().contains("provider_action is required"),
        "{error}"
    );
}

#[test]
fn eval_not_defined_suggests_page_world() {
    let error = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Browser bridge action 'evaluate' failed: ReferenceError: submitImport is not defined"
        ),
    );
    let message = error.to_string();
    assert!(message.contains("page_world"));
}

/// A script that opens with a comment used to classify as a statement
/// (the leading `/`), so its value was silently discarded. Classification
/// now reads past leading comments; the shipped body keeps them.
#[test]
fn comment_leading_expression_is_auto_returned() {
    let script = bridge_compatible_eval_script("// fetch the rows\nrows.length");
    assert!(
        script.contains("return (\n// fetch the rows\nrows.length\n);"),
        "{script}"
    );
    let block = bridge_compatible_eval_script("/* totals */ items.map(x => x.total)");
    assert!(block.contains("return ("), "{block}");
}

/// A leading regex literal is an expression, not a statement opener.
#[test]
fn regex_leading_expression_is_auto_returned() {
    let script = bridge_compatible_eval_script(r"/^\d+$/.test(code)");
    assert!(script.contains("return ("), "{script}");
}

/// The pre-flight balance check catches definite breakage locally and
/// stays silent on valid scripts whose delimiters hide inside strings,
/// regexes, templates, and comments.
#[test]
fn eval_balance_preflight_flags_only_definite_breakage() {
    // Definite problems.
    assert!(eval_script_balance_error("items.forEach(el => el.click()").is_some());
    assert!(eval_script_balance_error("return foo(1];").is_some());
    assert!(eval_script_balance_error("return 'unterminated").is_some());
    assert!(eval_script_balance_error("return a)").is_some());
    assert!(eval_script_balance_error("/* never closed").is_some());
    // Valid scripts scan clean.
    for ok in [
        "document.title",
        r"return items.filter(x => /^\d+\)$/.test(x.name)).length",
        "const s = `total: ${a + (b * 2)} items`; return s",
        "return a / b / c",
        "// strip (everything)\nreturn x",
        "if (ready) /^\\d+$/.test(code); return ok",
        "return \"a ( b\"",
        "return {a: [1, 2], b: {c: 3}}",
        "await fetch(u).then(r => r.json())",
    ] {
        assert_eq!(eval_script_balance_error(ok), None, "false positive: {ok}");
    }
}

/// End to end: a broken script never reaches the bridge; the error names
/// the category and the exact problem instead.
#[test]
fn bridge_request_rejects_unbalanced_eval_script_client_side() {
    let input = browser_input(json!({"action": "eval", "script": "foo(bar("}));
    let error = bridge_request("eval", &input).expect_err("unbalanced script");
    let message = error.to_string();
    assert!(message.contains("[eval-error: syntax]"), "{message}");
    assert!(message.contains("not sent to Firefox"), "{message}");
}

/// The two causes of "missing ) in parenthetical" must be separable in
/// one glance. A bare-await script whose trailing line comment eats the
/// wrapper's closing parens is valid JS that the *wrapping* breaks: it
/// must be tagged `bridge`, never `syntax`, and say so.
#[test]
fn bridge_request_tags_wrapping_breakage_as_bridge_not_syntax() {
    let input =
        browser_input(json!({"action": "eval", "script": "await fetch('/v1/me') // load it"}));
    let error = bridge_request("eval", &input).expect_err("wrapping breaks this script");
    let message = error.to_string();
    assert!(message.contains("[eval-error: bridge]"), "{message}");
    assert!(
        message.contains("not a syntax error in your script"),
        "{message}"
    );
    // A plain bare await still ships.
    let ok = browser_input(json!({"action": "eval", "script": "await fetch('/v1/me')"}));
    assert!(bridge_request("eval", &ok).is_ok());
}

/// The reported live failure: the extension's generic message blames
/// page permissions for what is a SpiderMonkey syntax error. The
/// enriched error must tag it `syntax`, keep the full original text, and
/// say plainly that permissions are not the problem.
#[test]
fn eval_syntax_error_is_not_reported_as_a_permission_problem() {
    let error = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Firefox script evaluation failed: missing ) in parenthetical. Check page permissions and the script syntax."
        ),
    );
    let message = error.to_string();
    assert!(message.starts_with("[eval-error: syntax]"), "{message}");
    assert!(
        message
            .contains("missing ) in parenthetical. Check page permissions and the script syntax."),
        "{message}"
    );
    assert!(
        message.contains("not a page-permission problem"),
        "{message}"
    );
    assert!(
        message.contains("switching `page_world` will not repair"),
        "{message}"
    );
    assert!(
        !message.contains("retry with 'page_world': true"),
        "syntax errors must not recommend a page-world retry: {message}"
    );
}

#[test]
fn eval_error_categories_tag_timeout_and_runtime() {
    let timeout = enrich_browser_error("eval", anyhow::anyhow!("Evaluate timed out after 10000ms"))
        .to_string();
    assert!(timeout.starts_with("[eval-error: timeout]"), "{timeout}");
    let runtime = enrich_browser_error(
        "eval",
        anyhow::anyhow!("Evaluate error: TypeError: Cannot read properties of null"),
    )
    .to_string();
    assert!(runtime.starts_with("[eval-error: runtime]"), "{runtime}");
}

/// Indexing into an undefined value is a runtime error in a script that
/// *did* run — unlike `is not defined`, switching worlds is not the first
/// fix; the hint must send the agent to an existence check instead.
#[test]
fn eval_undefined_property_access_suggests_existence_check() {
    let firefox = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Evaluate error: TypeError: can't access property 1, window.IJ_values is undefined"
        ),
    )
    .to_string();
    assert!(firefox.contains("indexed into is undefined"), "{firefox}");
    assert!(firefox.contains("typeof window.IJ_values"), "{firefox}");
    assert!(firefox.contains("window.IJ_values?.[1]"), "{firefox}");
    assert!(
        !firefox.contains("isolated eval world cannot see"),
        "must not take the not-defined branch: {firefox}"
    );

    let chrome = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Evaluate error: TypeError: Cannot read properties of undefined (reading '1')"
        ),
    )
    .to_string();
    assert!(chrome.contains("indexed into is undefined"), "{chrome}");
    assert!(chrome.contains("optional chaining"), "{chrome}");
}

/// The bridge's own page-world-restriction wording (and the classic CSP
/// wording) must both land on the security-restriction branch, whose hint
/// now names the isolated-world retry instead of only suggesting a snapshot.
#[test]
fn eval_page_world_restricted_suggests_isolated_world() {
    let restricted = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Evaluate error: Page-world evaluation is restricted by Firefox or the page CSP. Use pageWorld: false instead."
        ),
    )
    .to_string();
    assert!(restricted.contains("'page_world': false"), "{restricted}");
    assert!(restricted.contains("action='snapshot'"), "{restricted}");
    assert!(
        restricted.contains("unreachable on this page"),
        "{restricted}"
    );

    let csp = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Evaluate error: Refused to evaluate a string as JavaScript because it violates the following Content Security Policy directive: \"script-src 'self'\""
        ),
    )
    .to_string();
    assert!(csp.contains("'page_world': false"), "{csp}");
    assert!(csp.contains("action='snapshot'"), "{csp}");
}

/// The new restriction patterns are full phrases, not the bare word
/// "restricted": an unrelated error that merely mentions restriction must
/// still fall through to the generic eval fallback.
#[test]
fn eval_restricted_wording_does_not_swallow_unrelated_errors() {
    let unrelated = enrich_browser_error(
        "eval",
        anyhow::anyhow!("Evaluate error: Error: the addon restricted quota was exceeded"),
    )
    .to_string();
    assert!(
        !unrelated.contains("page-world evaluation is blocked"),
        "{unrelated}"
    );
    assert!(
        unrelated.contains("Firefox rejected the script"),
        "{unrelated}"
    );
}
