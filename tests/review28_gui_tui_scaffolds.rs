//! Review-28 test scaffolds (items 26), resolved in Phase 3.
//!
//! 1. GUI screenshot: now a real headless-Chrome test in this file
//!    (`gui_screenshot_with_headless_chrome`). It starts the actual
//!    `alphacode gui` server, drives the page over the DevTools protocol,
//!    sends a message, screenshots it, and asserts on the DOM, the
//!    console, and the favicon. It self-skips with a printed reason when
//!    the environment cannot run it (no Chrome/Chromium on PATH, or the
//!    frontend not built into `src/cli/gui/ui/dist`); the dedicated
//!    `gui-screenshot` CI job provides both, so there it always runs.
//!
//! 2. TUI input-border overwrite: resolved as a render-buffer test —
//!    see `composer_border_survives_streamed_reply_transitions` in
//!    `src/alphacode_tui/tui/ui_tests/basic/border_integrity.rs`, which
//!    draws the real page (streaming, just-finished, and
//!    pending-feedback states) into a ratatui `TestBackend` buffer and
//!    asserts the composer border glyphs survive in every state. The
//!    review-28 draw-order analysis (composer drawn after the transcript
//!    within a frame) held up: the layout assigns disjoint chunks per
//!    section, and the one post-composer painter near the composer (the
//!    right fact stack) clips to its inner area with cell-level blank
//!    checks. The scaffold that used to live here is removed; the
//!    in-crate test is the coverage now.

use std::path::PathBuf;

/// Whether this environment must be able to run the GUI screenshot test.
/// Set `ALPHACODE_REQUIRE_GUI_TEST=1` (or `true`) in CI jobs that provide
/// Chrome and the built frontend: the self-skip branches below then fail
/// the test instead of silently passing, so a missing prerequisite can
/// never masquerade as coverage. Unset (local runs) keeps the skip.
fn gui_test_required() -> bool {
    std::env::var("ALPHACODE_REQUIRE_GUI_TEST")
        .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

/// Report a GUI-test prerequisite that is missing: a hard failure when
/// [`gui_test_required`], otherwise the historical self-skip message.
fn skip_or_fail(reason: &str) {
    if gui_test_required() {
        panic!("ALPHACODE_REQUIRE_GUI_TEST is set but {reason}");
    }
    eprintln!("SKIP gui screenshot test: {reason}");
}

/// Locate a Chrome/Chromium binary. Returns `None` when no browser is
/// installed (the test then self-skips).
fn find_headless_chrome() -> Option<PathBuf> {
    let candidates = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
    ];
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in candidates {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// GUI screenshot test: the desktop GUI served by `alphacode gui`,
/// driven in headless Chrome over the DevTools protocol.
///
/// Asserts the page loads, the composer is present and fully inside the
/// viewport (no clipped controls), a sent message appears in the
/// transcript, a screenshot renders non-trivially, the favicon resolves,
/// and the page produces no console errors or uncaught exceptions
/// through load and first render.
///
/// The test self-skips (with a printed reason) when the environment
/// cannot run it — no Chrome/Chromium on PATH, or the frontend has not
/// been built into `src/cli/gui/ui/dist`. The `gui-screenshot` CI job
/// provides both, so in CI this always executes for real; setting
/// `ALPHACODE_REQUIRE_GUI_TEST=1` turns either skip into a failure so a
/// CI job that loses a prerequisite cannot go silently green.
#[tokio::test]
async fn gui_screenshot_with_headless_chrome() {
    use std::time::Duration;
    use tokio::io::AsyncBufReadExt;
    let Some(chrome) = find_headless_chrome() else {
        skip_or_fail("no Chrome/Chromium binary on PATH");
        return;
    };
    let dist_index =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/cli/gui/ui/dist/index.html");
    if !dist_index.is_file() {
        skip_or_fail(&format!(
            "{} not found — build the frontend first \
             (npm ci && npm run build in src/cli/gui/ui)",
            dist_index.display()
        ));
        return;
    }

    // -- start the real GUI server --------------------------------------
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_alphacode"))
        .args(["--no-update", "gui"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn alphacode gui");
    let stdout = server.stdout.take().expect("server stdout piped");
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let base_url = tokio::time::timeout(Duration::from_secs(60), async {
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(start) = line.find("http://") {
                return line[start..]
                    .split_whitespace()
                    .next()
                    .expect("url token")
                    .to_string();
            }
        }
        panic!("alphacode gui exited before announcing its URL");
    })
    .await
    .expect("alphacode gui starts within 60s");

    // -- start headless Chrome -------------------------------------------
    let profile_dir =
        std::env::temp_dir().join(format!("alphacode-gui-test-profile-{}", std::process::id()));
    let mut browser = tokio::process::Command::new(&chrome)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--remote-debugging-port=0",
            "--window-size=1280,800",
            &format!("--user-data-dir={}", profile_dir.display()),
            "about:blank",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn headless chrome");
    let stderr = browser.stderr.take().expect("chrome stderr piped");
    let mut err_lines = tokio::io::BufReader::new(stderr).lines();
    let devtools_url = tokio::time::timeout(Duration::from_secs(30), async {
        while let Ok(Some(line)) = err_lines.next_line().await {
            if let Some(start) = line.find("ws://") {
                return line[start..]
                    .split_whitespace()
                    .next()
                    .expect("devtools url token")
                    .to_string();
            }
        }
        panic!("chrome exited before announcing its DevTools endpoint");
    })
    .await
    .expect("chrome starts within 30s");
    // Keep draining chrome's stderr so its pipe never blocks it.
    tokio::spawn(async move { while let Ok(Some(_)) = err_lines.next_line().await {} });

    let mut cdp = Cdp::connect(&devtools_url).await;
    let target_id = cdp
        .call(
            None,
            "Target.createTarget",
            serde_json::json!({ "url": base_url }),
        )
        .await["targetId"]
        .as_str()
        .expect("targetId")
        .to_string();
    let session_id = cdp
        .call(
            None,
            "Target.attachToTarget",
            serde_json::json!({ "targetId": target_id, "flatten": true }),
        )
        .await["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();
    let session = Some(session_id.as_str());
    cdp.call(session, "Page.enable", serde_json::json!({}))
        .await;
    cdp.call(session, "Runtime.enable", serde_json::json!({}))
        .await;
    cdp.call(session, "Log.enable", serde_json::json!({})).await;

    // -- wait for the composer to render ----------------------------------
    let composer_selector = "document.querySelector('textarea[aria-label=\"Message\"], textarea[aria-label=\"رسالة\"]')";
    let mut composer_box = serde_json::Value::Null;
    for _ in 0..100 {
        composer_box = cdp
            .evaluate(
                session,
                &format!(
                    "(() => {{ const el = {composer_selector}; if (!el) return null; \
                     const r = el.getBoundingClientRect(); \
                     return {{ x: r.x, y: r.y, width: r.width, height: r.height, \
                               vw: window.innerWidth, vh: window.innerHeight }}; }})()"
                ),
            )
            .await;
        if composer_box.is_object() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        composer_box.is_object(),
        "the composer textarea never rendered at {base_url}"
    );
    // No clipped controls: the composer is fully inside the viewport.
    let num = |key: &str| composer_box[key].as_f64().unwrap_or(f64::NAN);
    assert!(
        num("width") > 0.0
            && num("height") > 0.0
            && num("x") >= 0.0
            && num("y") >= 0.0
            && num("x") + num("width") <= num("vw") + 1.0
            && num("y") + num("height") <= num("vh") + 1.0,
        "composer is clipped by the viewport: {composer_box}"
    );
    // Load and first render must be error-free.
    assert!(
        cdp.page_errors.is_empty(),
        "console/log errors during page load: {:?}",
        cdp.page_errors
    );
    assert!(
        cdp.exceptions.is_empty(),
        "uncaught exceptions during page load: {:?}",
        cdp.exceptions
    );

    // -- favicon resolves ---------------------------------------------------
    let favicon_url = cdp
        .evaluate(
            session,
            "document.querySelector('link[rel~=\"icon\"]')?.href ?? ''",
        )
        .await
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(!favicon_url.is_empty(), "the page declares no icon link");
    let (status, content_type, body) = http_get(&favicon_url).await;
    assert_eq!(status, 200, "favicon GET {favicon_url}");
    assert!(
        content_type.contains("image") || body.starts_with(b"<svg") || body.starts_with(b"\x89PNG"),
        "favicon is not an image (content-type: {content_type})"
    );

    // -- send a message and see it in the transcript ------------------------
    let probe = "GUI smoke test message 7f3a1c";
    let filled = cdp
        .evaluate(
            session,
            &format!(
                "(() => {{ const el = {composer_selector}; if (!el) return false; \
                 el.focus(); \
                 const setter = Object.getOwnPropertyDescriptor(\
                     window.HTMLTextAreaElement.prototype, 'value').set; \
                 setter.call(el, {probe:?}); \
                 el.dispatchEvent(new Event('input', {{ bubbles: true }})); \
                 return el.value === {probe:?}; }})()"
            ),
        )
        .await;
    assert_eq!(filled, serde_json::json!(true), "composer accepts text");
    cdp.call(
        session,
        "Input.dispatchKeyEvent",
        serde_json::json!({
            "type": "keyDown", "key": "Enter", "code": "Enter",
            "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
        }),
    )
    .await;
    cdp.call(
        session,
        "Input.dispatchKeyEvent",
        serde_json::json!({
            "type": "keyUp", "key": "Enter", "code": "Enter",
            "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
        }),
    )
    .await;
    let mut appeared = false;
    for _ in 0..75 {
        let found = cdp
            .evaluate(
                session,
                &format!("document.body.innerText.includes({probe:?})"),
            )
            .await;
        if found == serde_json::json!(true) {
            appeared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        appeared,
        "the sent message never appeared in the transcript DOM"
    );
    assert!(
        cdp.exceptions.is_empty(),
        "uncaught exceptions after sending: {:?}",
        cdp.exceptions
    );

    // -- Arabic message fixture (v1.1.36 R-4) -------------------------------
    // The GUI renders Arabic through the browser's native shaping; the
    // fixture pins the contract that an Arabic message round-trips into
    // the transcript DOM byte-for-byte (no mojibake, no dropped or
    // reordered characters at the DOM level) and renders without
    // exceptions. The screenshot below then captures Arabic content, so
    // a visual regression is visible in the kept artifact as well.
    let arabic_probe = "اختبار العربية في الواجهة 1234";
    let filled_arabic = cdp
        .evaluate(
            session,
            &format!(
                "(() => {{ const el = {composer_selector}; if (!el) return false; \
                 el.focus(); \
                 const setter = Object.getOwnPropertyDescriptor(\
                     window.HTMLTextAreaElement.prototype, 'value').set; \
                 setter.call(el, {arabic_probe:?}); \
                 el.dispatchEvent(new Event('input', {{ bubbles: true }})); \
                 return el.value === {arabic_probe:?}; }})()"
            ),
        )
        .await;
    assert_eq!(
        filled_arabic,
        serde_json::json!(true),
        "composer accepts Arabic text"
    );
    cdp.call(
        session,
        "Input.dispatchKeyEvent",
        serde_json::json!({
            "type": "keyDown", "key": "Enter", "code": "Enter",
            "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
        }),
    )
    .await;
    cdp.call(
        session,
        "Input.dispatchKeyEvent",
        serde_json::json!({
            "type": "keyUp", "key": "Enter", "code": "Enter",
            "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13
        }),
    )
    .await;
    let mut arabic_appeared = false;
    for _ in 0..75 {
        let found = cdp
            .evaluate(
                session,
                &format!("document.body.innerText.includes({arabic_probe:?})"),
            )
            .await;
        if found == serde_json::json!(true) {
            arabic_appeared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(
        arabic_appeared,
        "the Arabic message never appeared intact in the transcript DOM"
    );
    assert!(
        cdp.exceptions.is_empty(),
        "uncaught exceptions after sending Arabic: {:?}",
        cdp.exceptions
    );

    // -- screenshot ----------------------------------------------------------
    let shot = cdp
        .call(
            session,
            "Page.captureScreenshot",
            serde_json::json!({ "format": "png" }),
        )
        .await;
    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        shot["data"].as_str().expect("screenshot data"),
    )
    .expect("screenshot is base64");
    assert!(
        png.starts_with(b"\x89PNG") && png.len() > 8_000,
        "screenshot is not a non-trivial PNG ({} bytes)",
        png.len()
    );

    let _ = browser.kill().await;
    let _ = server.kill().await;
    let _ = std::fs::remove_dir_all(&profile_dir);
}

/// Minimal HTTP/1.0 GET over a raw socket: (status, content-type, body).
async fn http_get(url: &str) -> (u16, String, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let without_scheme = url.strip_prefix("http://").unwrap_or(url);
    let (authority, path) = match without_scheme.find('/') {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, "/"),
    };
    let mut stream = tokio::net::TcpStream::connect(authority)
        .await
        .expect("favicon host connects");
    stream
        .write_all(
            format!("GET {path} HTTP/1.0\r\nHost: {authority}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .expect("favicon request writes");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("favicon reads");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("response has a header block");
    let head = String::from_utf8_lossy(&raw[..split]).to_lowercase();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .expect("status code parses");
    let content_type = head
        .lines()
        .find_map(|line| line.strip_prefix("content-type:"))
        .unwrap_or("")
        .trim()
        .to_string();
    (status, content_type, raw[split + 4..].to_vec())
}

/// A minimal Chrome DevTools Protocol client: sequential calls with
/// event collection for console errors and uncaught exceptions.
struct Cdp {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next_id: u64,
    page_errors: Vec<String>,
    exceptions: Vec<String>,
}

impl Cdp {
    async fn connect(url: &str) -> Self {
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("connect to the DevTools endpoint");
        Self {
            ws,
            next_id: 1,
            page_errors: Vec::new(),
            exceptions: Vec::new(),
        }
    }

    fn record_event(&mut self, message: &serde_json::Value) {
        match message["method"].as_str() {
            Some("Runtime.consoleAPICalled") if message["params"]["type"] == "error" => {
                self.page_errors
                    .push(format!("console.error: {}", message["params"]["args"]));
            }
            Some("Log.entryAdded") if message["params"]["entry"]["level"] == "error" => {
                self.page_errors
                    .push(format!("log: {}", message["params"]["entry"]["text"]));
            }
            Some("Runtime.exceptionThrown") => {
                self.exceptions.push(format!(
                    "exception: {}",
                    message["params"]["exceptionDetails"]["text"]
                ));
            }
            _ => {}
        }
    }

    async fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        use futures::{SinkExt, StreamExt};
        let id = self.next_id;
        self.next_id += 1;
        let mut request = serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(session) = session {
            request["sessionId"] = serde_json::Value::String(session.to_string());
        }
        self.ws
            .send(tokio_tungstenite::tungstenite::Message::Text(
                request.to_string().into(),
            ))
            .await
            .expect("CDP send");
        loop {
            let frame = self
                .ws
                .next()
                .await
                .expect("CDP stream open")
                .expect("CDP frame");
            let tokio_tungstenite::tungstenite::Message::Text(text) = frame else {
                continue;
            };
            let message: serde_json::Value =
                serde_json::from_str(&text).expect("CDP message is JSON");
            if message["id"].as_u64() == Some(id) {
                assert!(
                    message.get("error").is_none(),
                    "CDP {method} failed: {}",
                    message["error"]
                );
                return message["result"].clone();
            }
            self.record_event(&message);
        }
    }

    async fn evaluate(&mut self, session: Option<&str>, expression: &str) -> serde_json::Value {
        let result = self
            .call(
                session,
                "Runtime.evaluate",
                serde_json::json!({
                    "expression": expression,
                    "returnByValue": true,
                }),
            )
            .await;
        if let Some(details) = result.get("exceptionDetails") {
            self.exceptions
                .push(format!("evaluate exception: {details}"));
            return serde_json::Value::Null;
        }
        result["result"]["value"].clone()
    }
}
