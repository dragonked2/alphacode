//! Media transfer regression scenarios.
use super::*;

fn upload_context(working_dir: &std::path::Path) -> ToolContext {
    ToolContext {
        session_id: format!("browser-upload-{}", uuid::Uuid::new_v4()),
        message_id: String::new(),
        tool_call_id: String::new(),
        working_dir: Some(working_dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
    }
}

/// The extension reads `files: [{name, type, data}]` with base64 data;
/// `filePath` appears nowhere in it, so every upload failed with
/// "uploadFile requires file or files".
#[tokio::test]
async fn upload_sends_inline_base64_files() {
    let dir = std::env::temp_dir().join(format!("alphacode-upload-test-{}", std::process::id()));
    tokio::fs::create_dir_all(&dir).await.expect("temp dir");
    let path = dir.join("payload.json");
    tokio::fs::write(&path, br#"{"a":1}"#)
        .await
        .expect("write fixture");

    let input = browser_input(json!({
        "action": "upload",
        "path": "payload.json",
        "selector": "input[type=file]",
    }));
    let ctx = upload_context(&dir);
    let mut params = upload_params(&input, &ctx)
        .await
        .expect("upload params");
    apply_common_targeting(&mut params, &input);

    let files = params["files"].as_array().expect("files array");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["name"], "payload.json");
    assert_eq!(files[0]["type"], "application/json");
    assert_eq!(files[0]["data"], STANDARD.encode(br#"{"a":1}"#));
    assert_eq!(params["selector"], "input[type=file]");
    assert!(
        params.get("filePath").is_none(),
        "filePath is not a bridge parameter"
    );

    tokio::fs::remove_dir_all(&dir).await.ok();
}

#[tokio::test]
async fn upload_reports_a_missing_file_clearly() {
    let dir = std::env::temp_dir().join(format!(
        "alphacode-upload-missing-{}",
        std::process::id()
    ));
    tokio::fs::create_dir_all(&dir).await.expect("temp dir");
    let input = browser_input(json!({
        "action": "upload",
        "path": "alphacode-missing.bin",
    }));
    let ctx = upload_context(&dir);
    let error = upload_params(&input, &ctx)
        .await
        .expect_err("missing file must fail");
    assert!(error.to_string().contains("no such file"), "{error}");
    tokio::fs::remove_dir_all(&dir).await.ok();
}

#[test]
fn media_type_inference_covers_common_uploads() {
    assert_eq!(media_type_for("a/b/report.pdf"), "application/pdf");
    assert_eq!(media_type_for("shot.PNG"), "image/png");
    assert_eq!(media_type_for("notes.txt"), "text/plain");
    assert_eq!(media_type_for("noextension"), "application/octet-stream");
}

/// The reported failure was `Browser bridge action 'uploadFile' failed:
/// Error: uploadFile requires file or files` — the extension rejecting a
/// payload that carried a path instead of inline bytes.
#[test]
fn upload_bridge_error_names_the_inline_bytes_requirement() {
    let error = enrich_browser_error(
        "upload",
        anyhow::anyhow!(
            "Browser bridge action 'uploadFile' failed: Error: uploadFile requires file or files"
        ),
    );
    let message = error.to_string();
    assert!(message.contains("files"), "{message}");
    assert!(message.contains("base64"), "{message}");
}

#[test]
fn upload_missing_file_input_suggests_finding_the_input() {
    let error = enrich_browser_error(
        "upload",
        anyhow::anyhow!("Browser bridge action 'uploadFile' failed: Error: No file input found"),
    );
    let message = error.to_string();
    assert!(message.contains("interactables"), "{message}");
    assert!(message.contains("selector"), "{message}");
}

#[test]
fn screenshot_decodes_the_data_url_the_bridge_actually_returns() {
    let result = json!({
        "tabId": 12,
        "method": "captureTab",
        "dataUrl": "data:image/png;base64,aGVsbG8=",
    });
    let (media_type, payload) = screenshot_data_url(&result).expect("data url");
    assert_eq!(media_type, "image/png");
    assert_eq!(payload, "aGVsbG8=");
    assert_eq!(
        STANDARD.decode(payload).expect("decode"),
        b"hello".to_vec(),
        "the payload is already base64 and must be passed through as-is"
    );
}

#[test]
fn screenshot_rejects_a_non_base64_or_missing_data_url() {
    assert!(screenshot_data_url(&json!({"dataUrl": "data:image/png,raw"})).is_none());
    assert!(screenshot_data_url(&json!({"dataUrl": "data:image/png;base64,"})).is_none());
    assert!(screenshot_data_url(&json!({"dataUrl": "data:text/plain;base64,aGVsbG8="})).is_none());
    assert!(screenshot_data_url(&json!({"tabId": 3, "method": "captureTab"})).is_none());
}

#[test]
fn screenshot_accepts_only_the_requested_output_path() {
    let requested = Path::new("private-temp/capture.png");
    assert!(is_requested_screenshot(
        &json!({"saved": requested}),
        requested
    ));
    assert!(!is_requested_screenshot(
        &json!({"saved": "unrelated.png"}),
        requested
    ));
}

/// Playwright spells file upload `setInputFiles`; Puppeteer/Selenium users
/// write `set_files` / `setFiles`. All three used to be rejected outright
/// even though `upload` does exactly what they mean.
#[test]
fn file_upload_aliases_normalize_to_upload() {
    for alias in [
        "set_files",
        "setFiles",
        "set_input_files",
        "setInputFiles",
        "upload_file",
        "upload_files",
        "uploadFile",
        "attach_file",
        "file_upload",
    ] {
        assert_eq!(normalize_action(alias), "upload", "alias {alias}");
        assert!(
            KNOWN_ACTIONS.contains(&normalize_action(alias)),
            "{alias} must normalize to a dispatchable action"
        );
    }
}

/// A normalized alias has to work end to end, not just reach the dispatch
/// table: it must still build a real `uploadFile` bridge request.
#[test]
fn upload_alias_reaches_the_upload_file_bridge_action() {
    let input = browser_input(json!({"action": "set_files", "path": "payload.php"}));
    let (bridge_action, _params, _) =
        bridge_request(normalize_action("set_files"), &input).expect("bridge request");
    assert_eq!(bridge_action, "uploadFile");
}

/// The extension's `captureVisibleTab` fallback does
/// `tabs.update(tabId, {active: true})`, so an untargeted screenshot
/// raises the tab in front of the user — it is not the pure read it looks
/// like. `screenshot` is tab-scoped for exactly that reason.
#[test]
fn screenshot_is_tab_scoped_because_it_can_raise_the_users_tab() {
    assert!(TAB_SCOPED_MUTATING_ACTIONS.contains(&"screenshot"));
}
