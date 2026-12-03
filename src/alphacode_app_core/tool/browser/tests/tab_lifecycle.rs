//! Tab lifecycle regression scenarios.
use super::*;

#[tokio::test]
async fn repeated_opens_reuse_owned_tab_without_replaying_timed_out_navigation() {
    let session = "fake-bridge-repeated-open";
    remember_session_tab(session, 42); // Borrowed user tab.
    let mut allocations = 0;
    let mut navigations = 0;
    let tab = json!({"tabId": 81, "windowId": 2, "cookieStoreId": "firefox-default"});
    for index in 0..100 {
        let (result, reused) = open_in_firefox(
            session,
            json!({"url":format!("https://example.test/{index}"), "newTab":false}),
            |action, params| {
                std::future::ready((|| match action {
                    "status" => Ok(json!({"nativePortOpenedAt": 10})),
                    "newSession" => {
                        assert_eq!(params["wait"], false);
                        assert_eq!(params["focus"], false);
                        allocations += 1;
                        Ok(tab.clone())
                    }
                    "navigate" => {
                        assert_eq!(params["newTab"], false);
                        assert_eq!(params["tabId"], 81);
                        navigations += 1;
                        if index == 0 {
                            anyhow::bail!("Timed out waiting for tab 81 to load");
                        }
                        Ok(json!({"tab":tab}))
                    }
                    "getTab" => {
                        assert_eq!(params["tabId"], 81);
                        Ok(tab.clone())
                    }
                    _ => panic!("Unexpected bridge action {action}"),
                })())
            },
        )
        .await
        .unwrap();
        assert_eq!(tab_id_from_value(&result), Some(81));
        assert_eq!(reused, index > 0);
        if index == 0 {
            assert_eq!(result["readinessTimedOut"], true);
        }
    }
    assert_eq!(allocations, 1);
    assert_eq!(navigations, 100);
    open_states().as_mut().unwrap().remove(session);
    forget_session_tab(session, 81);
}

#[tokio::test]
async fn implicit_open_reuses_surviving_tab_after_manual_closure() {
    let session = "fake-bridge-manually-closed-working-tab";
    open_states().get_or_insert_with(HashMap::new).insert(
        session.to_owned(),
        OpenState {
            owned: [81, 82]
                .into_iter()
                .map(|id| WorkingTab {
                    id,
                    window: None,
                    container: None,
                    connection: Some(10),
                })
                .collect(),
            pending: None,
        },
    );
    remember_session_tab(session, 82);

    let (result, reused) = open_in_firefox(
        session,
        json!({"url":"https://example.test"}),
        |action, params| {
            std::future::ready(match action {
                "status" => Ok(json!({"nativePortOpenedAt": 10})),
                "getTab" if params["tabId"] == 82 => Err(anyhow::anyhow!("Invalid tab ID: 82")),
                "getTab" | "navigate" => {
                    assert_eq!(params["tabId"], 81);
                    Ok(json!({"tabId":81}))
                }
                _ => panic!("Unexpected bridge action {action}"),
            })
        },
    )
    .await
    .unwrap();

    assert!(reused);
    assert_eq!(tab_id_from_value(&result), Some(81));
    assert_eq!(session_tab_pin(session), Some(81));
    forget_open_tab(session, 81);
    forget_session_tab(session, 81);
}

#[tokio::test]
async fn explicit_open_recycles_at_capacity_and_recovers_after_manual_closure() {
    let session = "fake-bridge-tab-capacity";
    let limit = managed_open_limit() as i64;
    open_states().get_or_insert_with(HashMap::new).insert(
        session.to_owned(),
        OpenState {
            owned: (1..=limit)
                .map(|id| WorkingTab {
                    id,
                    window: None,
                    container: None,
                    connection: Some(10),
                })
                .collect(),
            pending: None,
        },
    );

    let params = json!({"url":"https://example.test", "newTab":true});
    for closed_tab in [false, true] {
        let result = open_in_firefox(session, params.clone(), |action, params| {
            std::future::ready(match action {
                "status" => Ok(json!({"nativePortOpenedAt": 10})),
                "listTabs" => {
                    let first_live_id = if closed_tab { 2 } else { 1 };
                    let tabs: Vec<_> = (first_live_id..=limit).map(|id| json!({"id":id})).collect();
                    Ok(json!({"tabs":tabs}))
                }
                "newSession" if closed_tab => Ok(json!({"tabId":limit + 1})),
                "navigate" => {
                    let expected = if closed_tab { limit + 1 } else { 1 };
                    assert_eq!(params["tabId"], expected);
                    Ok(json!({"tabId":expected}))
                }
                _ => panic!("Unexpected bridge action {action}"),
            })
        })
        .await;
        let (result, reused) = result.unwrap();
        let expected = if closed_tab { limit + 1 } else { 1 };
        assert_eq!(tab_id_from_value(&result), Some(expected));
        assert_eq!(reused, !closed_tab);
    }
    open_states().as_mut().unwrap().remove(session);
    forget_session_tab(session, limit + 1);
}

#[tokio::test]
async fn a_completed_allocation_marker_does_not_count_as_page_readiness() {
    let session = "fake-bridge-allocation-marker";
    let url = "https://example.test/new";
    let (result, _) = open_in_firefox(session, json!({"url":url}), |action, params| {
            std::future::ready(match action {
                "status" => Ok(json!({"nativePortOpenedAt": 10})),
                "newSession" => Ok(json!({"tabId":89, "url":"about:blank"})),
                "navigate" => Ok(json!({"tab":{"tabId":89, "url":"about:blank#alphacode-fixture", "status":"complete"}})),
                "getTab" => {
                    assert_eq!(params["tabId"], 89);
                    Ok(json!({"tabId":89, "url":url, "status":"complete"}))
                }
                _ => panic!("Unexpected bridge action {action}"),
            })
        }).await.unwrap();
    assert_eq!(result["tab"]["url"], url);
    open_states().as_mut().unwrap().remove(session);
    forget_session_tab(session, 89);
}

#[tokio::test]
async fn lost_allocation_reply_is_reconciled_without_creating_another_tab() {
    let session = "fake-bridge-lost-allocation";
    let mut marker = Value::Null;
    let params = json!({"url":"https://example.test", "newTab":false});
    let first = open_in_firefox(session, params.clone(), |action, params| {
        std::future::ready((|| match action {
            "status" => Ok(json!({"nativePortOpenedAt": 10})),
            "newSession" => {
                marker = params["url"].clone();
                anyhow::bail!("Lost response");
            }
            _ => panic!("Unexpected bridge action {action}"),
        })())
    })
    .await;
    assert!(first.unwrap_err().to_string().contains("unconfirmed"));

    let result = open_in_firefox(session, params, |action, params| {
        std::future::ready(match action {
            "status" => Ok(json!({"nativePortOpenedAt": 10})),
            "listTabs" => Ok(json!({"tabs":[{"tabId": 88, "url":marker}]})),
            "navigate" => {
                assert_eq!(params["tabId"], 88);
                assert_eq!(params["newTab"], false);
                Ok(json!({"tab":{"tabId":88, "url":params["url"], "status":"complete"}}))
            }
            _ => panic!("Unexpected bridge action {action}"),
        })
    })
    .await
    .unwrap();
    assert_eq!(tab_id_from_value(&result.0), Some(88));
    open_states().as_mut().unwrap().remove(session);
    forget_session_tab(session, 88);
}

#[tokio::test]
#[ignore = "requires a connected Firefox, installed bridge in ALPHACODE_HOME, and RUST_MIN_STACK=16777216 on Windows"]
async fn firefox_working_tabs_stay_isolated_across_sessions() -> Result<()> {
    use crate::alphacode_tool_core::ToolExecutionMode;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    anyhow::ensure!(
        crate::browser::browser_binary_path().is_file(),
        "Install the Firefox bridge first"
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let root = format!("http://{}/{}", listener.local_addr()?, uuid::Uuid::new_v4());
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 4096];
                if let Ok(bytes) = stream.read(&mut request).await {
                    if String::from_utf8_lossy(&request[..bytes]).contains("/slow HTTP/") {
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    }
                    let body = r#"<!doctype html><title>Fixture</title><h1>Local browser fixture</h1>
                            <input id="message"><input id="attachment" type="file">
                            <button id="confirm" onclick="document.querySelector('h1').textContent = 'Clicked'">Confirm</button>"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                }
            });
        }
    });
    let session = |suffix| ToolContext {
        session_id: format!("firefox-regression-{suffix}-{}", uuid::Uuid::new_v4()),
        message_id: String::new(),
        tool_call_id: String::new(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    let a = session("a");
    let b = session("b");
    let fingerprint = |tabs: Value| -> std::collections::BTreeMap<i64, (Value, Value)> {
        tabs["tabs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tab| {
                Some((
                    tab_id_from_value(tab)?,
                    (tab["url"].clone(), tab["active"].clone()),
                ))
            })
            .collect()
    };
    let before = fingerprint(firefox_run_bridge_command("listTabs", json!({}), &a).await?);
    let fixture: Result<()> = async {
            let (first, _) = open_in_firefox(
                &a.session_id,
                json!({"url":format!("{root}/slow"), "timeoutMs": 1000, "returnContent":false}),
                |action, params| firefox_run_bridge_command(action, params, &a),
            )
            .await?;
            anyhow::ensure!(
                first["readinessTimedOut"] == true,
                "Slow page did not trigger the readiness timeout: {first}"
            );
            let (second, _) = open_in_firefox(
                &b.session_id,
                json!({"url":format!("{root}/second"), "returnContent":false}),
                |action, params| firefox_run_bridge_command(action, params, &b),
            )
            .await?;
            anyhow::ensure!(
                tab_id_from_value(&first) != tab_id_from_value(&second),
                "Sessions shared a working tab"
            );
            for index in 0..3 {
                let (next, reused) = open_in_firefox(
                    &a.session_id,
                    json!({"url":format!("{root}/{index}"), "returnContent":false}),
                    |action, params| firefox_run_bridge_command(action, params, &a),
                )
                .await?;
                anyhow::ensure!(
                    reused && tab_id_from_value(&first) == tab_id_from_value(&next),
                    "Sequential open allocated a new tab"
                );
            }
            let registry = super::super::super::Registry::empty();
            registry.register("browser".into(), std::sync::Arc::new(BrowserTool::new())).await;
            let call = |input| registry.execute("browser", input, a.clone());
            let content = call(json!({"action":"get_page_content"})).await?;
            anyhow::ensure!(content.output.contains("Local browser fixture"), "Alias did not return page content: {}", content.output);
            let controls = call(json!({"action":"interactables","contains":"Confirm"})).await?;
            anyhow::ensure!(controls.output.contains("#confirm"), "Interactables did not return a usable selector: {}", controls.output);
            call(json!({"action":"type","selector":"#message","text":"Live typing"})).await?;
            call(json!({"action":"click","selector":"#confirm"})).await?;
            let content = call(json!({"action":"getPageContent"})).await?;
            anyhow::ensure!(content.output.contains("Clicked"), "Click did not update the fixture");
            let typed = call(json!({"action":"eval","script":"document.querySelector('#message').value","timeout_ms":2000})).await?;
            anyhow::ensure!(typed.output.contains("Live typing"), "Typing did not update the field: {}", typed.output);
            let screenshot = call(json!({"action":"screenshot"})).await?;
            anyhow::ensure!(screenshot.images.iter().any(|image| image.media_type == "image/png"), "Firefox did not attach the screenshot");

            let upload = tempfile::tempdir()?;
            let path = upload.path().join("fixture-upload.txt");
            tokio::fs::write(&path, vec![b'x'; 32_000]).await?;
            call(json!({"action":"upload","selector":"#attachment","path":path})).await?;
            let file_size = call(json!({"action":"eval","script":"document.querySelector('#attachment').files[0].size"})).await?;
            anyhow::ensure!(file_size.output.contains("32000"), "Upload did not populate the target input: {}", file_size.output);

            let unavailable = std::net::TcpListener::bind("127.0.0.1:0")?;
            let unavailable_url = format!("http://{}/unavailable", unavailable.local_addr()?);
            drop(unavailable);
            let error = match call(json!({"action":"open","url":unavailable_url,"timeout_ms":10000})).await {
                Ok(output) => anyhow::bail!("Closed fixture port was reported as a successful load: {}", output.output),
                Err(error) => error,
            };
            anyhow::ensure!(error.to_string().contains("Firefox could not load tab"), "Unexpected navigation error: {error}");
            anyhow::ensure!(session_tab_pin(&a.session_id) == tab_id_from_value(&first), "Load failure discarded the working tab");
            let failed_tab = tab_id_from_value(&first);
            let content_error = match call(json!({"action":"get_content"})).await {
                Ok(output) => anyhow::bail!("An error document returned page content: {}", output.output),
                Err(error) => error,
            };
            anyhow::ensure!(
                content_error.to_string().contains("Firefox could not load tab")
                    && session_tab_pin(&a.session_id) == failed_tab,
                "The bridge mislabeled a live error document as a closed tab: {content_error}"
            );
            call(json!({"action":"open","url":format!("{root}/recovered")})).await?;
            let recovered = call(json!({"action":"get_page_content","format":"title"})).await?;
            anyhow::ensure!(recovered.output.contains("Fixture"), "Working tab did not recover: {}", recovered.output);
            Ok(())
        }
        .await;

    // Close only IDs recorded by this fixture and absent from its baseline.
    let mut cleanup = Ok(());
    for ctx in [&a, &b] {
        let state = open_states()
            .as_mut()
            .and_then(|states| states.remove(&ctx.session_id));
        for tab in state.into_iter().flat_map(|state| state.owned) {
            if !before.contains_key(&tab.id)
                && let Err(error) =
                    firefox_run_bridge_command("closeTab", json!({"tabId":tab.id}), ctx).await
            {
                cleanup = Err(error);
            }
            forget_session_tab(&ctx.session_id, tab.id);
        }
    }
    server.abort();
    cleanup?;
    let after = fingerprint(firefox_run_bridge_command("listTabs", json!({}), &a).await?);
    anyhow::ensure!(
        before == after,
        "Firefox tab inventory changed outside the fixture"
    );
    fixture
}

#[test]
fn tab_list_keeps_targeting_details_and_full_metadata() {
    let result = json!({"tabs":[
        {"tabId": 6, "windowId": 2, "title": "Example", "active": true,
         "url": "https://example.test/", "cookieStoreId": "firefox-container-3",
         "favIconUrl": "data:image/png;base64,large-payload"}
    ]});
    let rendered = format_tab_list(&result);
    let (heading, tab) = rendered.split_once('\n').unwrap();
    assert_eq!(heading, "1 Firefox tabs");
    let row: Value = serde_json::from_str(tab).unwrap();
    for key in [
        "tabId",
        "windowId",
        "title",
        "active",
        "url",
        "cookieStoreId",
    ] {
        assert_eq!(row[key], result["tabs"][0][key]);
    }
    assert!(!rendered.contains("large-payload"));
    assert_eq!(
        render_browser_output("list_tabs", "Firefox tabs".into(), result.clone()).metadata,
        Some(result),
    );
}

#[test]
fn firefox_complete_status_does_not_establish_page_load_success() {
    let mut tab = json!({"tabId":6,"url":"https://example.test/","title":"Problem loading page","status":"complete"});
    annotate_firefox_tab_load(&mut tab);
    assert_eq!(tab["loadState"], "possible_error");
    assert!(!format_navigate_result(&tab).contains("status: complete"));
    let mut log = json!({"entries":[
        {"frameId":0,"timeStamp":1000.5,"url":"https://example.test/","stage":"error","error":"NS_ERROR_CONNECTION_REFUSED"},
        {"frameId":4,"url":"https://example.test/","stage":"completed"}
    ]});
    assert_eq!(
        firefox_navigation_error(&log, "https://example.test/#fragment", None),
        Some("NS_ERROR_CONNECTION_REFUSED")
    );
    assert_eq!(
        firefox_navigation_error(
            &log,
            "https://example.test/",
            Some(SystemTime::UNIX_EPOCH + Duration::from_millis(1100))
        ),
        None
    );
    log["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({"frameId":0,"url":"https://example.test/","stage":"completed"}));
    assert_eq!(
        firefox_navigation_error(&log, "https://example.test/", None),
        None
    );
    let mut internal_error =
        json!({"tabId":6,"url":"about:neterror?e=dnsNotFound","status":"complete"});
    annotate_firefox_tab_load(&mut internal_error);
    assert_eq!(internal_error["loadState"], "failed");
}

#[test]
fn regression_browser_navigation_and_wait_uses_safe_open() {
    let input = browser_input(json!({
        "action": "navigate_and_wait",
        "url": "https://example.test",
    }));
    let action = normalize_action(&input.action);
    assert_eq!(action, "open");
    let (bridge_action, params, _) = bridge_request(action, &input).unwrap();
    assert_eq!(bridge_action, "navigate");
    assert_eq!(params["wait"], true);
    assert_eq!(params["newTab"], true);
}

#[test]
fn browser_navigation_requires_an_absolute_url_before_opening_a_tab() {
    for action in ["open", "new_tab"] {
        let input = browser_input(json!({"action":action,"url":"/example"}));
        assert!(
            bridge_request(action, &input)
                .unwrap_err()
                .to_string()
                .contains("absolute URL")
        );
    }
    assert!(validate_navigation_url("about:blank").is_ok());
}

#[test]
fn missing_tab_error_is_distinct_from_a_page_reference_error() {
    assert!(missing_tab_error(
        "Error: Tab 5 is no longer available (explicit tab reference). Call listTabs."
    ));
    assert!(missing_tab_error("Error: Tab 199 no longer exists"));
    assert!(missing_tab_error("No active tab is available"));
    assert!(missing_tab_error("tab not found"));
    assert!(missing_tab_error("tab closed: 42"));
    assert!(missing_tab_error("Invalid tab ID: 82"));
    assert!(!missing_tab_error("ReferenceError: Tab is not defined"));
}

/// A false positive here is expensive: it swallows the real error behind a
/// tab hint *and* re-resolves the active tab and replays the request.
/// `"no tab"` sits inside "no table of contents" and `"error: tab"` inside
/// "Error: Table not found".
#[test]
fn missing_tab_error_ignores_page_text_that_merely_starts_the_same() {
    for message in [
        "Evaluate error: ReferenceError: noTable is not defined",
        "Error: Table not found on the page",
        "Evaluate error: TypeError: cannot read properties of undefined (reading 'tab')",
        "TypeError: tabs is not iterable",
        "Error: Tab order does not include the field",
        "Error: No tab was selected in the web application",
    ] {
        assert!(
            !missing_tab_error(message),
            "{message} must not be read as a missing tab"
        );
    }
}

#[test]
fn missing_tab_error_gets_actionable_recovery_hint() {
    let error = enrich_browser_error(
        "eval",
        anyhow::anyhow!(
            "Browser bridge action 'evaluate' failed: Error: Tab 5 is no longer available (explicit tab reference)."
        ),
    );
    let message = error.to_string();
    assert!(message.contains("list_tabs"));
    assert!(message.contains("select_tab"));
}

#[test]
fn tab_id_is_extracted_from_flat_and_nested_bridge_shapes() {
    assert_eq!(tab_id_from_value(&json!({"tabId": 17})), Some(17));
    assert_eq!(tab_id_from_value(&json!({"id": "18"})), Some(18));
    assert_eq!(tab_id_from_value(&json!({"tab": {"id": 19}})), Some(19));
    assert_eq!(
        tab_id_from_value(&json!({"url": "https://example.test"})),
        None
    );
}

/// `waitFor` has no quiet-period mode, and `domStable`/`networkIdle` match
/// nothing in the extension, so those waits silently degraded into a
/// readyState check. They must select the `waitForStable` action.
#[test]
fn wait_quiet_period_modes_route_to_wait_for_stable() {
    for position in ["dom-stable", "network-idle"] {
        let input = browser_input(json!({
            "action": "wait",
            "position": position,
            "timeout_ms": 5000,
        }));
        let (action, params, _) = bridge_request("wait", &input).expect("bridge request");
        assert_eq!(action, "waitForStable", "position {position}");
        assert_eq!(params["timeoutMs"], 5000);
        assert!(params.get("domStable").is_none());
        assert!(params.get("networkIdle").is_none());
    }

    // A target wait still uses `waitFor`.
    let input = browser_input(json!({"action": "wait", "text": "Loaded"}));
    let (action, _, _) = bridge_request("wait", &input).expect("bridge request");
    assert_eq!(action, "waitFor");
}

/// `open` used to return (and render) a full annotated content dump.
#[test]
fn open_suppresses_the_content_dump_and_renders_a_summary() {
    let input = browser_input(json!({"action": "open", "url": "https://example.test"}));
    let (_, params, _) = bridge_request("open", &input).expect("bridge request");
    assert_eq!(params["returnContent"], false);

    let rendered = format_navigate_result(&json!({"tab": {
        "tabId": 4,
        "url": "https://example.test/ok",
        "title": "OK",
        "status": "complete",
    }}));
    assert!(rendered.contains("tab_id: 4"), "{rendered}");
    assert!(
        rendered.contains("url: https://example.test/ok"),
        "{rendered}"
    );
    assert!(rendered.contains("status: complete"), "{rendered}");
    assert!(rendered.contains("snapshot"), "{rendered}");
}

/// Regression for "wait requires one of: selector, text, contains,
/// timeout_ms". An unqualified `wait` must mean "wait for the page to
/// settle", which is the caller's actual intent, instead of burning a turn
/// on an argument error.
#[test]
fn unqualified_wait_defaults_to_dom_stable_instead_of_failing() {
    let input = browser_input(json!({"action": "wait"}));
    let (bridge_action, params, _) =
        bridge_request(normalize_action("wait"), &input).expect("bare wait must not fail");
    assert_eq!(bridge_action, "waitForStable");
    assert_eq!(params["position"], "dom-stable");
}

/// The pin map used to grow one entry per session forever and silently
/// stop working entirely if the mutex was ever poisoned.
#[test]
fn session_tab_pins_stay_bounded_and_keep_working() {
    let existing = {
        let guard = session_tab_pins();
        guard.as_ref().map(|pins| pins.len()).unwrap_or_default()
    };
    for index in 0..(MAX_TRACKED_SESSION_TABS + 32) {
        remember_session_tab(&format!("bounded-session-{index}"), index as i64);
    }
    let total = session_tab_pins()
        .as_ref()
        .map(|pins| pins.len())
        .unwrap_or_default();
    assert!(
        total <= MAX_TRACKED_SESSION_TABS,
        "pin map must stay bounded, got {total}"
    );
    // The most recent pin is always the one that survives.
    let newest = MAX_TRACKED_SESSION_TABS + 31;
    assert_eq!(
        session_tab_pin(&format!("bounded-session-{newest}")),
        Some(newest as i64)
    );
    // Leave the map roughly as we found it for the other pin tests.
    for index in 0..(MAX_TRACKED_SESSION_TABS + 32) {
        forget_session_tab(&format!("bounded-session-{index}"), index as i64);
    }
    let after = session_tab_pins()
        .as_ref()
        .map(|pins| pins.len())
        .unwrap_or_default();
    assert!(after <= existing.max(1), "cleanup left {after} pins behind");
}

#[test]
fn session_tab_pins_survive_a_poisoned_mutex() {
    // A poisoned lock used to be swallowed, which silently disabled tab
    // pinning for the rest of the process.
    static POISON: Mutex<()> = Mutex::new(());
    let _ = std::panic::catch_unwind(|| {
        let _guard = POISON.lock().expect("poison");
        panic!("poison the pin mutex on purpose");
    });
    assert!(POISON.lock().is_err(), "the mutex should be poisoned now");
    POISON.clear_poison();

    let session = "poison-recovery-session";
    remember_session_tab(session, 4321);
    assert_eq!(session_tab_pin(session), Some(4321));
    forget_session_tab(session, 4321);
}

/// `find` was rejected outright, so an agent trying to locate an element had
/// to invent a different action name before it could even start.
#[test]
fn find_style_aliases_resolve_to_interactables() {
    for alias in [
        "find",
        "search",
        "locate",
        "find_element",
        "query",
        "elements",
        "list_interactables",
    ] {
        assert_eq!(
            normalize_action(alias),
            "interactables",
            "alias {alias} was not recognized"
        );
        // And it must survive the KNOWN_ACTIONS gate `execute` applies, or
        // the alias normalizes to a valid action and is then rejected.
        let canonical = normalize_action(alias);
        assert!(
            KNOWN_ACTIONS.contains(&canonical),
            "{alias} normalized to `{canonical}`, which is not a dispatchable action"
        );
        // `bridge_request` is reached with the already-normalized action,
        // exactly as `execute` calls it.
        let input = browser_input(json!({ "action": alias }));
        let (action, params, _) = bridge_request(canonical, &input).expect("should dispatch");
        assert_eq!(
            action, "getInteractables",
            "alias {alias} dispatched wrongly"
        );
        assert!(params.get("selector").is_none());
    }
}

#[test]
fn unsupported_action_message_suggests_interactables_for_find() {
    let message = unsupported_action_message("find");
    assert!(message.contains("'interactables'"), "{message}");
}

/// `interactables` numbered its results 1., 2., 3. while the only way to
/// address a specific element was an `index` the tool could not accept, so
/// the agent read a number that meant nothing and guessed a selector.
#[test]
fn interactables_output_shows_selectors_without_ambiguous_list_indexes() {
    let result = json!({
        "elements": [
            { "index": 0, "type": "button", "tag": "BUTTON", "text": "Cancel", "selector": "#cancel" },
            { "index": 1, "type": "button", "tag": "BUTTON", "text": "Sign in", "selector": "#login" },
        ]
    });
    let rendered = format_interactables_result(&result);
    assert!(rendered.contains("selector: #cancel"), "{rendered}");
    assert!(rendered.contains("selector: #login"), "{rendered}");
    assert!(rendered.contains("Sign in"), "{rendered}");
    // The 1-based ordinal is gone; it could not be used.
    assert!(!rendered.contains("index="), "{rendered}");
}

/// `contains` is documented as the text-matching alias, but `interactables`
/// dropped it — so the one action whose purpose is locating an element
/// ignored its own filter and returned everything.
#[test]
fn interactables_honors_contains_as_a_filter() {
    let input = browser_input(json!({"action": "interactables", "contains": "Sign in"}));
    let (_, params, _) = bridge_request("interactables", &input).expect("bridge request");
    assert_eq!(params["text"], json!("Sign in"));
}

#[test]
fn navigation_timeout_needle_is_lowercase_matched() {
    assert!(is_navigation_timeout(
        "Browser bridge action 'navigate' failed: Timed out waiting for tab to load"
    ));
    assert!(is_navigation_timeout(
        "timed out waiting for tab to load, giving up"
    ));
    assert!(!is_navigation_timeout("Tab loaded successfully"));
    assert!(!is_navigation_timeout("Timeout waiting for the element"));
}

// ---- Bug fix #13: active-tab isolation -------------------------------

#[test]
fn open_defaults_to_a_new_background_tab_instead_of_hijacking_the_active_tab() {
    let input = browser_input(json!({"action": "open", "url": "https://example.test"}));
    let (_, params, _) = bridge_request("open", &input).expect("bridge request");
    assert_eq!(
        params["newTab"], true,
        "open must not navigate the user's tab"
    );
    assert_eq!(params["wait"], true);
}

#[test]
fn open_with_explicit_tab_id_reuses_that_tab() {
    let input = browser_input(json!(
        {"action": "open", "url": "https://example.test", "tab_id": 7}
    ));
    let (_, params, _) = bridge_request("open", &input).expect("bridge request");
    assert_eq!(params["newTab"], false);
    assert_eq!(params["tabId"], 7);
}

#[test]
fn open_with_new_tab_false_keeps_in_place_navigation() {
    let input = browser_input(json!(
        {"action": "open", "url": "https://example.test", "new_tab": false}
    ));
    let (_, params, _) = bridge_request("open", &input).expect("bridge request");
    assert_eq!(params["newTab"], false);
}

#[test]
fn select_tab_does_not_steal_foreground_by_default() {
    let input = browser_input(json!({"action": "select_tab", "tab_id": 9}));
    let (_, params, _) = bridge_request("select_tab", &input).expect("bridge request");
    assert_eq!(params["focus"], false, "select_tab must stay backgrounded");

    let input = browser_input(json!({"action": "select_tab", "tab_id": 9, "focus": true}));
    let (_, params, _) = bridge_request("select_tab", &input).expect("bridge request");
    assert_eq!(params["focus"], true);
}

#[test]
fn session_tab_pin_lifecycle_scopes_and_releases_the_agent_tab() {
    let session = "pin-lifecycle-test-session";
    assert_eq!(session_tab_pin(session), None);

    remember_session_tab(session, 1234);
    assert_eq!(session_tab_pin(session), Some(1234));
    // A different session is unaffected.
    assert_eq!(session_tab_pin("pin-lifecycle-other-session"), None);

    // Forgetting a different tab id leaves the pin intact.
    forget_session_tab(session, 999);
    assert_eq!(session_tab_pin(session), Some(1234));

    forget_session_tab(session, 1234);
    assert_eq!(session_tab_pin(session), None);
}

#[test]
fn apply_session_tab_pin_targets_the_session_tab_without_overriding_explicit_tab_id() {
    let session = "pin-apply-test-session";
    remember_session_tab(session, 55);

    // `apply_session_tab_pin` takes the serialized params (`&mut Value`),
    // which is what `execute_firefox_action` has on hand.
    let mut params = Value::Object(Map::new());
    assert!(apply_session_tab_pin(&mut params, session));
    assert_eq!(params["tabId"], 55);

    let mut explicit = Value::Object(Map::from_iter([("tabId".to_string(), json!(77))]));
    assert!(!apply_session_tab_pin(&mut explicit, session));
    assert_eq!(explicit["tabId"], 77);

    forget_session_tab(session, 55);
    assert_eq!(session_tab_pin(session), None);
}

#[test]
fn tab_scoped_mutating_actions_cover_every_page_mutator() {
    // Every action that mutates state in whichever tab the bridge
    // resolves must be listed, or the agent could click/type/eval in
    // the user's tab when no pin exists.
    for action in [
        "reload",
        "go_back",
        "go_forward",
        "close_tab",
        "click",
        "hover",
        "type",
        "fill_form",
        "select",
        "drag_and_drop",
        "scroll",
        "upload",
        "press",
        "eval",
    ] {
        assert!(
            TAB_SCOPED_MUTATING_ACTIONS.contains(&action),
            "{action} must be tab-scoped"
        );
    }
    // Reads, status, and navigation that opens its own tab stay allowed
    // without a pin.
    for action in ["status", "list_tabs", "new_tab", "open", "snapshot"] {
        assert!(
            !TAB_SCOPED_MUTATING_ACTIONS.contains(&action),
            "{action} must stay allowed without a pin"
        );
    }
}

#[test]
fn in_place_open_is_detected_as_tab_scoped() {
    let input = browser_input(json!({
        "action": "open",
        "url": "https://example.test",
        "new_tab": false,
    }));
    let (_, params, _) = bridge_request("open", &input).expect("bridge request");
    assert_eq!(params["newTab"], false);
    assert!(params.get("tabId").is_none());
    assert!(
        params["newTab"] == json!(false),
        "the guard keys off exactly this value"
    );

    // The default (own new tab) and an explicit tab target stay allowed.
    let fresh = browser_input(json!({"action": "open", "url": "https://example.test"}));
    let (_, params, _) = bridge_request("open", &fresh).expect("bridge request");
    assert_eq!(params["newTab"], true);
    let targeted = browser_input(json!({
        "action": "open",
        "url": "https://example.test",
        "tab_id": 3,
    }));
    let (_, params, _) = bridge_request("open", &targeted).expect("bridge request");
    assert_eq!(params["tabId"], 3);
}

/// `set_cookies` is not tab-scoped: `cookieAction` addresses cookies by
/// url/domain and never resolves a tab, so it must not need a pin.
#[test]
fn cookie_actions_are_not_tab_scoped() {
    for action in [
        "get_cookies",
        "set_cookies",
        "delete_cookie",
        "list_cookies",
    ] {
        assert!(
            !TAB_SCOPED_MUTATING_ACTIONS.contains(&action),
            "{action} is url-addressed, not tab-addressed"
        );
    }
}
