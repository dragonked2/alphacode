//! Browser automation tool (Firefox + AlphaCode Browser Agent from AMO).
//!
//! # Bridge contract
//!
//! Every wire action name and parameter key below was verified against the
//! published AlphaCode Browser Agent release (`background.js` = the
//! tab/native side, `content.js` = the page side). Several are *not* the
//! obvious guess, and a wrong guess fails at runtime as a bridge-side
//! validation error rather than a compile error, so re-verify this table
//! whenever the Firefox Add-ons release changes.
//!
//! | tool action | bridge action | notes |
//! |---|---|---|
//! | `list_tabs` | `listTabs` | |
//! | `new_tab` | `newSession` | alias of `createTab`; returns a flat `summarizeTab` |
//! | `select_tab` | `setActiveTab` | requires `tabId`; focuses the window unless `focus: false` |
//! | `get_active_tab` | `getActiveTab` | |
//! | `list_frames` | `listFrames` | |
//! | `open` | `navigate` | `newTab` creates a *background* tab (`active: focus === true`) |
//! | `reload` | `reload` | |
//! | `go_back` / `go_forward` | `back` / `forward` | **not** `goBack`/`goForward` |
//! | `close_tab` | `closeTab` | |
//! | `snapshot` | `getContent` + `format: annotated` | |
//! | `get_content` | `getContent` | length cap key is `maxChars` (`textMaxChars` for annotated), **not** `maxLength` |
//! | `interactables` | `getInteractables` | |
//! | `click` / `hover` / `type` | same names | `selector`, `text`, or `x`+`y` all resolve through `resolveElement` |
//! | `fill_form` / `select` | `fillForm` | `<select>` fields route to `selectOption` (`value` / `values`) |
//! | `drag_and_drop` | `drag` | params are `source`/`target`, **not** `sourceSelector`/`targetSelector` |
//! | `wait` | `waitFor` / `waitForStable` | `waitFor` has no quiet-period mode; `waitForStable` is a separate action |
//! | `screenshot` | `screenshot` | extension returns `dataUrl`; the CLI can save it to a requested `filename` |
//! | `eval` | `evaluate` | `pageWorld: true` runs in the page's own JS world |
//! | `scroll` | `scroll` | `scrollTo: {x, y}`, `position`, `behavior` |
//! | `upload` | `uploadFile` | needs base64 `files: [{name, type, data}]`; **no** `filePath` |
//! | `press` | `press` | native key handling: real value mutation, Tab/Escape/Enter, `form.requestSubmit()` |
//! | `get_cookies` | `listCookies` | singular cookie actions only; there is no batch `setCookies` |
//! | `set_cookies` | `setCookie` | fanned out, one call per cookie |
//! | `delete_cookie` | `removeCookie` | needs a `url`; `cookies.remove` matches on it |
//! | `list_cookies` | `evaluate` | legacy `document.cookie`; cannot see HttpOnly |
//! | `get_content format=text_dump` | `evaluate` (isolated world) | raw `innerText` read directly, never the bridge's `getContent` text; the same path is the automatic fallback when structured extraction fails or extracts empty |
//! | `force_recover` | `getTab` + `reload` + `getContent` probe | reattaches a wedged tab session; page state is reset, cookies/session kept |
//! | `network_log` | `getNetworkLog` | method/status/url only — the extension registers its `webRequest` listeners without header capture, so response/request headers are **not** exposed by the bridge |
//!
//! # Tab isolation (bug fix #13)
//!
//! `resolveTabId` in the extension falls back to the **user's currently
//! active tab** whenever a request carries no `tabId`, and the bridge's
//! internal tab cache only lives ~900 ms. Left alone, the agent's
//! click/type/eval calls silently land in whatever tab the user is looking
//! at. So: `open` uses an owned background tab, and every session pins the
//! tab it opened or selected and that id is injected into follow-up
//! actions, an untargeted mutating action refuses instead of guessing, and
//! tab-loss recovery never repoints a targeted request at the active tab.
//!
//! # Bugs fixed
//! 1. **The tool did not compile.** Two tests passed a `&mut Map<String,
//!    Value>` to `apply_session_tab_pin`, which takes `&mut Value`, and one
//!    chained `.or_else(|| input.tab_id)` where clippy's
//!    `unnecessary_lazy_evaluations` (CI runs `-D warnings`) rejects it.
//! 2. **`screenshot` never returned an image.** The extension answers with
//!    `{tabId, dataUrl, method}`; there is no `filename` parameter and no
//!    `saved` field. The old code looked for `result.saved`, fell back to a
//!    temp path the bridge never writes, silently failed to read it, and
//!    then reported "Captured browser screenshot to <temp path>" — a file
//!    that did not exist. It now decodes `dataUrl` and attaches the image.
//! 3. **`upload` could not work.** `uploadFile` reads `files`/`file` with
//!    base64 payloads; the `filePath`/`fileName` keys we sent appear
//!    nowhere in the extension, so every upload died with "uploadFile
//!    requires file or files". The file is now read and base64-encoded here.
//! 4. **`max_length` was a no-op.** The content script clamps with
//!    `maxChars` (and `textMaxChars` for the annotated text section);
//!    `maxLength` appears nowhere in the extension.
//! 5. **`wait position='dom-stable'` / `'network-idle'` were no-ops.** Both
//!    were sent as `domStable`/`networkIdle`, which also appear nowhere;
//!    `waitFor` has no quiet-period mode, so it silently degraded into a
//!    `document.readyState` check that returned immediately. Both now route
//!    to the extension's real `waitForStable` action.
//! 6. **`wait` with only `timeout_ms` returned instantly** for the same
//!    reason (the readiness check was already true), despite the schema
//!    promising a fixed delay. A bare `timeout_ms` is now honoured locally.
//! 7. **`press` bypassed the extension's real key handling.** It was routed
//!    to `evaluate` with a hand-rolled script that assigned `el.value`
//!    directly — which React-controlled inputs ignore, since they override
//!    the DOM value setter — and that could not move focus with Tab or
//!    dismiss a dialog with Escape. The extension already ships a native
//!    `press` action built on the prototype value setter; use it.
//! 8. **`type submit=true` was silently dropped** — the content script's
//!    `typeInto` never looks at `submit`. A native Enter press (which does
//!    `form.requestSubmit()`) is now issued after the text lands.
//! 9. **In-place `open` could still hijack the user's tab.** `open` with an
//!    explicit `new_tab: false` and no `tab_id` navigates the active tab
//!    once `newTab: false` reaches `resolveTabId`; that case is now covered
//!    by the isolation guard too.
//! 10. **`screenshot` could raise the user's tab**: the extension's
//!     `captureVisibleTab` fallback does `tabs.update(tabId, {active:true})`,
//!     so an untargeted screenshot was not the pure read it looked like.
//! 11. **`missing_tab_error` false-positived on page errors.** The needle
//!     `"no tab"` matched "no table of contents" and `"error: tab"` matched
//!     "Error: Table not found", which then triggered a pointless tab
//!     re-resolution and replaced the real error with a tab hint. Matching
//!     now guards both token edges.
//! 12. **Unbounded, poison-fragile session pin map.** One entry per session
//!     id was kept for the life of the process and silently dropped every
//!     write if the mutex was ever poisoned. It is now bounded (oldest pin
//!     evicted) and recovers from poisoning.
//! 13. **A wedged bridge process hung the tool forever.** `output()` has no
//!     timeout; the child is now spawned with a deadline and killed.
//! 14. **`open` dumped the whole page into the tool result.** `navigate`
//!     returns a full annotated content dump by default, which landed in
//!     both the rendered text and the metadata on every navigation. It is
//!     now suppressed (`returnContent: false`) and `open` renders a short
//!     summary instead.
//! 15. **Action typos reported the wrong error.** An unknown action ran the
//!     readiness probe first, so on a not-ready bridge the agent was told
//!     "browser not ready" instead of "unknown action". The action is now
//!     validated up front against `KNOWN_ACTIONS`.
//! 16. **`provider_command` params were mutated.** The raw passthrough
//!     payload had the session tab pin injected into it, adding a `tabId`
//!     the caller never asked for; it is now left untouched.
//! 17. **A long `MAX_RETRIES` comment claimed 2 attempts** for a loop that
//!     runs 3; the comment now matches the code.

use super::readable;
use super::{Tool, ToolContext, ToolOutput};
use anyhow::{Context, Result};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

pub struct BrowserTool;

static FIREFOX_PROVIDER: FirefoxBridgeProvider = FirefoxBridgeProvider;

/// Session → agent-owned tab pin.
///
/// The browser bridge resolves an untargeted action to the *user's currently
/// active tab*, and its internal tab cache expires after ~900 ms and rejects
/// inactive tabs. Left unmanaged, the agent's click/type/eval calls silently
/// land on whatever tab the user is looking at. This pin records the tab the
/// agent opened or explicitly selected for its own session so every
/// follow-up action carries an explicit `tabId` and can never hijack the
/// user's tab.
static SESSION_TAB_PINS: Mutex<Option<HashMap<String, PinnedTab>>> = Mutex::new(None);

/// Insertion counter, used only to pick which pin to evict when the map is
/// full. Monotonic, so the smallest value is always the oldest pin.
static PIN_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Upper bound on tracked session pins.
///
/// Sessions are never torn down explicitly, so without a bound the map grows
/// by one entry per session id for the lifetime of the process. Well above any
/// realistic number of concurrently live sessions, low enough to stay trivial.
const MAX_TRACKED_SESSION_TABS: usize = 256;

/// A session's pinned tab plus the sequence number it was claimed at.
#[derive(Clone, Copy)]
struct PinnedTab {
    tab_id: i64,
    seq: u64,
}

/// Lock the pin map, recovering from poisoning.
///
/// A poisoned lock used to be swallowed with `.ok()`, which silently disabled
/// pinning for the rest of the process: every `remember_session_tab` became a
/// no-op and each mutating action then failed the isolation guard even though
/// the agent owned a tab. The map holds only plain data, so the poison is
/// meaningless and the inner value is perfectly usable.
fn session_tab_pins() -> MutexGuard<'static, Option<HashMap<String, PinnedTab>>> {
    SESSION_TAB_PINS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn session_tab_pin(session_id: &str) -> Option<i64> {
    session_tab_pins()
        .as_ref()
        .and_then(|pins| pins.get(session_id).map(|pin| pin.tab_id))
}

fn remember_session_tab(session_id: &str, tab_id: i64) {
    let seq = PIN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut guard = session_tab_pins();
    let pins = guard.get_or_insert_with(HashMap::new);
    if !pins.contains_key(session_id)
        && pins.len() >= MAX_TRACKED_SESSION_TABS
        && let Some(oldest) = pins
            .iter()
            .min_by_key(|(_, pin)| pin.seq)
            .map(|(id, _)| id.clone())
    {
        pins.remove(&oldest);
    }
    pins.insert(session_id.to_string(), PinnedTab { tab_id, seq });
}

fn forget_session_tab(session_id: &str, tab_id: i64) {
    let mut guard = session_tab_pins();
    if let Some(pins) = guard.as_mut()
        && pins.get(session_id).map(|pin| pin.tab_id) == Some(tab_id)
    {
        pins.remove(session_id);
    }
}

/// Inject the pinned session tab into `params` unless the caller already
/// supplied an explicit target (tab_id / fork). Returns true when a pin was
/// applied so callers can report the targeting they actually used.
fn apply_session_tab_pin(params: &mut Value, session_id: &str) -> bool {
    let Some(object) = params.as_object_mut() else {
        return false;
    };
    if object.contains_key("tabId") {
        return false;
    }
    if let Some(tab_id) = session_tab_pin(session_id) {
        object.insert("tabId".into(), json!(tab_id));
        return true;
    }
    false
}

/// Tabs where page-world eval was refused (CSP / Firefox restriction),
/// keyed by (session, tab). The refusal is a property of the page, so
/// retrying page_world:true on the same tab only burns calls; later
/// evals are forced to the isolated world with a note.
static CSP_BLOCKED_TABS: Mutex<Option<std::collections::HashSet<(String, i64)>>> = Mutex::new(None);

fn csp_blocked_tabs() -> MutexGuard<'static, Option<std::collections::HashSet<(String, i64)>>> {
    CSP_BLOCKED_TABS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn remember_csp_blocked(session_id: &str, tab_id: Option<i64>) {
    if let Some(tab_id) = tab_id {
        let mut guard = csp_blocked_tabs();
        let set = guard.get_or_insert_with(Default::default);
        if set.len() < 1024 {
            set.insert((session_id.to_string(), tab_id));
        }
    }
}

fn page_world_known_blocked(session_id: &str, tab_id: Option<i64>) -> bool {
    tab_id.is_some_and(|tab_id| {
        csp_blocked_tabs()
            .as_ref()
            .is_some_and(|set| set.contains(&(session_id.to_string(), tab_id)))
    })
}

/// Same eval error signature seen repeatedly in one session: guidance
/// was given and not applied, so the repeat gets a worked example and
/// a stop-retrying instruction instead of the same hint again.
static EVAL_ERROR_COUNTS: Mutex<Option<HashMap<(String, String), u32>>> = Mutex::new(None);

fn note_eval_error(session_id: &str, signature: &str) -> u32 {
    let mut guard = EVAL_ERROR_COUNTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() > 1024 {
        map.clear();
    }
    let count = map
        .entry((session_id.to_string(), signature.to_string()))
        .or_insert(0);
    *count += 1;
    *count
}

fn eval_error_signature(message: &str) -> String {
    // First line, digits stripped: the same TypeError on different
    // values is the same mistake.
    message
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_ascii_digit())
        .take(160)
        .collect()
}

impl BrowserTool {
    pub fn new() -> Self {
        Self
    }
}

impl Default for BrowserTool {
    fn default() -> Self {
        Self::new()
    }
}

fn browser_tool_description_text() -> &'static str {
    // Kept under the shared tool-description token cap: this text is sent on
    // every request, and `tool_descriptions_stay_under_token_cap` guards it.
    // Per-action detail lives in the `action` parameter description and in
    // runtime errors, which only cost tokens when they actually happen.
    "Control JavaScript-heavy interactive pages; use webfetch/websearch for read-only research. \
     Use `list_tabs` to inspect Firefox tabs; check `status` for connection issues. `open` creates \
     an agent-owned tab; then use `snapshot`. Fill known selectors in one `fill_form` call; use \
     `interactables` when selectors are unknown. `get_content` reads visible text; `text_dump` helps \
     with API/error pages, `force_recover` reattaches a wedged tab, and `network_log` lists requests. \
     `get_cookies` sees HttpOnly; set/delete write cookies. Eval supports top-level await and should \
     end with `return <expr>`; read fetch responses with `await (await fetch(u)).text()`. Use action \
     `fetch` for API/GraphQL calls with the tab's session cookies. Also supports click/type, navigation, \
     hover, drag_and_drop, and reload."
}

#[derive(Debug, Deserialize)]
struct BrowserInput {
    action: String,
    #[serde(default)]
    browser: Option<String>,
    #[serde(default)]
    provider_action: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default, alias = "tabId", deserialize_with = "optional_browser_id")]
    tab_id: Option<i64>,
    #[serde(default, alias = "windowId", deserialize_with = "optional_browser_id")]
    window_id: Option<i64>,
    /// Firefox container (contextual identity) cookie store, e.g.
    /// `firefox-container-3`. pwnfox isolates its tabs by container, so this is
    /// how the agent scopes `list_tabs` to one pwnfox profile, or opens a new
    /// tab inside a specific profile instead of the default (uncontained) one.
    #[serde(
        default,
        alias = "cookieStoreId",
        alias = "container_id",
        alias = "containerId"
    )]
    cookie_store_id: Option<String>,
    #[serde(default, alias = "frameId", deserialize_with = "optional_browser_id")]
    frame_id: Option<i64>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    all_frames: Option<bool>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    values: Option<Vec<String>>,
    #[serde(default)]
    contains: Option<String>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
    #[serde(default)]
    target_selector: Option<String>,
    /// Nth match of the selector, 0-based.
    ///
    /// `interactables` numbers its results and the extension's `resolveElement`
    /// honours an `index`, but this tool had no way to pass one. An agent
    /// holding "3. [button] Sign in" had no faithful way to express the target,
    /// so it guessed a selector instead — which is how a correct answer turned
    /// into "Element not found".
    #[serde(default)]
    index: Option<i64>,
    /// Include elements that are present but not visible.
    ///
    /// The extension filters candidates through `visible()` unless told
    /// otherwise, so an element inside a collapsed section, a `display:none`
    /// widget, or an off-screen menu item resolved to nothing at all. Reaching
    /// those is sometimes exactly what is needed.
    #[serde(
        default,
        alias = "includeHidden",
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    include_hidden: Option<bool>,
    #[serde(default)]
    format: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    wait: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    new_tab: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    focus: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    clear: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    submit: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    page_world: Option<bool>,
    #[serde(default)]
    position: Option<String>,
    #[serde(default)]
    behavior: Option<String>,
    #[serde(default, alias = "timeoutMs")]
    timeout_ms: Option<u64>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default, alias = "maxLength", alias = "maxChars")]
    max_length: Option<usize>,
    #[serde(default)]
    fields: Option<Vec<BrowserField>>,
    #[serde(default)]
    scroll_to: Option<ScrollTo>,
    #[serde(default)]
    cookie_name: Option<String>,
    #[serde(default)]
    cookie_domain: Option<String>,
    #[serde(default)]
    cookie_path: Option<String>,
    #[serde(default)]
    cookies: Option<Vec<CookieInput>>,
    /// For get_content/snapshot: when structured extraction *and* the
    /// text-dump fallback both fail, reload the tab (resetting page state)
    /// and retry once. Off by default because a reload is state-changing;
    /// `action='force_recover'` does the same reset explicitly.
    #[serde(
        default,
        alias = "forceRecover",
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    force_recover: Option<bool>,
    /// For action='fetch': HTTP method (default GET).
    #[serde(default)]
    method: Option<String>,
    /// For action='fetch': request headers object.
    #[serde(default)]
    headers: Option<Value>,
    /// For action='fetch': request body string.
    #[serde(default)]
    body: Option<String>,
}

/// Models sometimes copy the bridge's IDs as strings. Accept only an exact
/// non-negative integer representation; never coerce a float, boolean, invalid
/// target or overflow into an omitted ID (which could select the user's tab).
fn optional_browser_id<'de, D>(deserializer: D) -> std::result::Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let value = Option::<Value>::deserialize(deserializer)?;
    let Some(value) = value else {
        return Ok(None);
    };
    let id = match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse::<i64>().ok()
        }
        _ => None,
    };
    id.filter(|id| *id >= 0).map(Some).ok_or_else(|| {
        D::Error::custom(
            "browser target ID must be a non-negative integer or decimal integer string",
        )
    })
}

#[derive(Debug, Deserialize)]
struct BrowserField {
    selector: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    values: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    checked: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ScrollTo {
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct CookieInput {
    name: String,
    value: String,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    secure: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    http_only: Option<bool>,
    #[serde(default)]
    expires: Option<f64>,
}

/// Every action the dispatch table accepts (aliases already normalized).
///
/// Also used for the model-facing action enum and diagnostics.
const KNOWN_ACTIONS: &[&str] = &[
    "status",
    "setup",
    "list_tabs",
    "new_tab",
    "select_tab",
    "get_active_tab",
    "list_frames",
    "open",
    "reload",
    "go_back",
    "go_forward",
    "close_tab",
    "snapshot",
    "get_content",
    "interactables",
    "click",
    "hover",
    "type",
    "fill_form",
    "select",
    "drag_and_drop",
    "wait",
    "screenshot",
    "eval",
    "scroll",
    "upload",
    "press",
    "get_cookies",
    "set_cookies",
    "delete_cookie",
    "list_cookies",
    "force_recover",
    "network_log",
    "fetch",
    "provider_command",
];

/// Actions that are pure reads and therefore safe to retry on a transient
/// bridge failure. Mutating actions (click/type/press/upload/eval/
/// fill_form/select/scroll/drag/hover) are never retried automatically
/// because a retry after a failed-but-partially-applied mutation could
/// double-submit or double-click.
const RETRYABLE_ACTIONS: &[&str] = &[
    "status",
    "list_tabs",
    "get_active_tab",
    "list_frames",
    "get_content",
    "interactables",
    "snapshot",
    "wait",
    "get_cookies",
    "list_cookies",
    "network_log",
];

/// Retries after the first attempt, so the loop below runs up to 3 times.
const MAX_RETRIES: u32 = 2;
const RETRY_BACKOFF: Duration = Duration::from_millis(250);
/// Browser page bodies can be much larger than useful model context. The
/// bridge receives this cap so large DOMs are cut before they cross IPC; the
/// result is capped again locally in case an older bridge ignores it.
const MAX_BROWSER_CONTENT_CHARS: usize = 30_000;
const MAX_BROWSER_COOKIE_BATCH: usize = 100;
const MAX_RENDERED_BROWSER_ENTRIES: usize = 200;
const DEFAULT_PAGE_WAIT_TIMEOUT_MS: u64 = 30_000;
const MAX_PAGE_WAIT_TIMEOUT_MS: u64 = 90_000;

/// The bridge's navigation failure: the extension waited for the tab's load
/// state until the caller's timeout budget expired. SPAs (Discord, YouTube,
/// Gmail) keep `document.readyState` in `loading` while the session can
/// actually be used, so agents hit this on pages they could proceed with.
fn is_navigation_timeout(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message
        .split("timed out waiting for tab ")
        .skip(1)
        .any(|suffix| {
            suffix.starts_with("to load")
                || suffix.split_once(" to load").is_some_and(|(id, _)| {
                    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
                })
        })
}

/// Actions that change page/tab state and are scoped to whichever tab the
/// bridge resolves. When neither the caller nor the session pin names a tab,
/// the bridge would target the user's currently active tab — so these refuse
/// with guidance instead of silently mutating the user's page (bug fix #13).
///
/// `screenshot` is in the list because it is not the pure read it looks like:
/// the extension's `captureVisibleTab` fallback path does
/// `tabs.update(tabId, { active: true })`, i.e. it raises the tab in front of
/// the user. (`open` is handled separately: it is only tab-scoped when the
/// caller asks for an in-place navigation, because its default creates its own
/// tab.)
const TAB_SCOPED_MUTATING_ACTIONS: &[&str] = &[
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
    "screenshot",
    // force_recover reloads the tab: never aim it at the user's tab by default.
    "force_recover",
    // fetch runs with the tab session cookies: never the user tab by default.
    "fetch",
];

#[async_trait]
trait BrowserProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn supported_browsers(&self) -> &'static [&'static str];

    async fn status(&self, ctx: &ToolContext) -> Result<ToolOutput>;
    async fn setup(&self) -> Result<ToolOutput>;
    async fn ensure_ready(&self) -> Result<Option<String>>;
    async fn execute(
        &self,
        action: &str,
        input: &BrowserInput,
        ctx: &ToolContext,
    ) -> Result<ToolOutput>;
}

struct FirefoxBridgeProvider;

#[async_trait]
impl BrowserProvider for FirefoxBridgeProvider {
    fn id(&self) -> &'static str {
        "firefox_agent_bridge"
    }

    fn supported_browsers(&self) -> &'static [&'static str] {
        &["auto", "firefox"]
    }

    async fn status(&self, ctx: &ToolContext) -> Result<ToolOutput> {
        Ok(attach_browser_metadata(
            firefox_status(self, ctx).await?,
            self.id(),
            "firefox",
        ))
    }

    async fn setup(&self) -> Result<ToolOutput> {
        Ok(attach_browser_metadata(
            firefox_setup(self).await?,
            self.id(),
            "firefox",
        ))
    }

    async fn ensure_ready(&self) -> Result<Option<String>> {
        ensure_firefox_ready().await
    }

    async fn execute(
        &self,
        action: &str,
        input: &BrowserInput,
        ctx: &ToolContext,
    ) -> Result<ToolOutput> {
        Ok(attach_browser_metadata(
            execute_firefox_action(self, action, input, ctx).await?,
            self.id(),
            "firefox",
        ))
    }
}

#[async_trait]
impl Tool for BrowserTool {
    fn name(&self) -> &str {
        "browser"
    }

    fn description(&self) -> &str {
        browser_tool_description_text()
    }

    fn execution_class(&self, input: &Value) -> super::ToolExecutionClass {
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .map(normalize_action)
            .unwrap_or_default();
        if matches!(
            action,
            "status"
                | "list_tabs"
                | "get_active_tab"
                | "list_frames"
                | "snapshot"
                | "get_content"
                | "interactables"
                | "wait"
                | "get_cookies"
                | "list_cookies"
                | "network_log"
        ) {
            super::ToolExecutionClass::ReadOnly
        } else {
            super::ToolExecutionClass::Mutating
        }
    }

    fn parameters_schema(&self) -> Value {
        let mut properties = Map::new();
        properties.insert("human_gate".into(), json!({"type":"string","enum":["captcha","turnstile","mfa","sso"],"description":"Guarded hunts only: identify the irreducible human gate; use httpflow for ordinary HTTP."}));
        properties.insert("intent".into(), super::intent_schema_property());
        properties.insert(
            "action".into(),
            json!({
                "type": "string",
                "enum": KNOWN_ACTIONS,
                "description": "open navigates; snapshot inspects structure. get_content returns text (alias get_page_content). Use format=text_dump for raw innerText if extraction fails. force_recover reloads and reattaches. network_log lists method/status/URL only (no headers). fill_form can set fields and submit. wait with only timeout_ms is local."
            }),
        );
        properties.insert(
            "browser".into(),
            json!({
                "type": "string",
                "enum": FIREFOX_PROVIDER.supported_browsers(),
                "description": "Both options use the connected Firefox browser."
            }),
        );
        properties.insert(
            "provider_action".into(),
            json!({
                "type": "string",
                "description": "Provider command name (only used with action='provider_command')."
            }),
        );
        properties.insert(
            "params".into(),
            json!({
                "type": "object",
                "description": "Raw provider params (only used with action='provider_command')."
            }),
        );
        for (name, schema) in [
            ("url", json!({"type": "string"})),
            ("tab_id", json!({"type": "integer"})),
            (
                "window_id",
                json!({"type": "integer", "description": "Scope the action to one browser window when multiple agents share the browser."}),
            ),
            ("frame_id", json!({"type": "integer"})),
            ("all_frames", json!({"type": "boolean"})),
            (
                "selector",
                json!({"type": "string", "description": "CSS selector for the target element. Used by click, hover, type, select, scroll, and as the drag source for drag_and_drop. For get_content with text/markdown, a simple selector (tag, tag#id, tag.class) limits extraction to that subtree."}),
            ),
            (
                "text",
                json!({"type": "string", "description": "Text to type, or text to match against for click/wait 'contains text' matching."}),
            ),
            (
                "contains",
                json!({"type": "string", "description": "Alias for text-matching on click/wait when a literal selector isn't known."}),
            ),
            ("script", json!({"type": "string"})),
            (
                "key",
                json!({"type": "string", "description": "Key name for 'press', e.g. 'Enter', 'Tab', 'Escape', 'Backspace', 'ArrowDown', or a single printable character."}),
            ),
            ("x", json!({"type": "number"})),
            ("y", json!({"type": "number"})),
            (
                "target_selector",
                json!({"type": "string", "description": "For drag_and_drop: CSS selector of the drop target. 'selector' is the drag source."}),
            ),
            (
                "index",
                json!({"type": "integer", "minimum": 0, "description": "With a CSS selector, choose its zero-based match. Copy the selector shown by interactables."}),
            ),
            (
                "include_hidden",
                json!({"type": "boolean", "description": "Act on elements that exist but are not visible (collapsed menus, display:none widgets, off-screen items). Default false."}),
            ),
            (
                "cookie_store_id",
                json!({"type": "string", "description": "Firefox container / contextual identity id, e.g. 'firefox-container-3'. Use with list_tabs to see only the tabs of one pwnfox profile, or with new_tab/open to create the tab inside that profile instead of the default container."}),
            ),
            ("wait", json!({"type": "boolean"})),
            (
                "new_tab",
                json!({"type": "boolean", "description": "For open: true allocates a separate background tab. By default, open reuses the session's working tab or allocates one on first use."}),
            ),
            (
                "focus",
                json!({"type": "boolean", "description": "For select_tab/new_tab: raise the tab in front of the user (default false — background). Only set true when the user explicitly wants to watch this tab."}),
            ),
            ("clear", json!({"type": "boolean"})),
            ("submit", json!({"type": "boolean"})),
            (
                "page_world",
                json!({"type": "boolean", "description": "For eval: run in the page's own JS world (true) to access page-defined functions/variables, form handlers, and framework state. The default isolated world cannot see anything the page itself defined — if the script touches page JS, set this true."}),
            ),
            (
                "force_recover",
                json!({"type": "boolean", "description": "For get_content/snapshot: if extraction and the text-dump fallback both fail, reload the tab (page state resets) and retry once. Default false; action='force_recover' performs the reset explicitly."}),
            ),
            (
                "method",
                json!({"type": "string", "description": "For action='fetch': HTTP method, default GET. Example GraphQL: {\"action\":\"fetch\",\"url\":\"https://host/graphql\",\"method\":\"POST\",\"headers\":{\"content-type\":\"application/json\"},\"body\":\"{\\\"query\\\":\\\"{ me { id } }\\\"}\"}"}),
            ),
            (
                "headers",
                json!({"type": "object", "description": "For action='fetch': request headers object."}),
            ),
            (
                "body",
                json!({"type": "string", "description": "For action='fetch': request body string."}),
            ),
            ("position", json!({"type": "string"})),
            ("behavior", json!({"type": "string"})),
            (
                "timeout_ms",
                json!({"type": "integer", "description": "Timeout in milliseconds. Navigation defaults to 30000 (maximum 90000); eval defaults to 10000 (range 100–120000). Also used by wait."}),
            ),
            (
                "path",
                json!({"type": "string", "description": "Local file path for 'upload' (maximum 64 MiB)."}),
            ),
            (
                "max_length",
                json!({"type": "integer", "description": "Maximum characters for snapshot/get_content, capped at 30000. Default 30000."}),
            ),
            (
                "value",
                json!({"type": "string", "description": "Option value for select (text is also accepted). For single-select only; use 'values' for multi-select."}),
            ),
            (
                "values",
                json!({"type": "array", "items": {"type": "string"}, "description": "Option values for a multi-select <select multiple>. Selects all matching options."}),
            ),
            (
                "cookie_name",
                json!({"type": "string", "description": "Cookie name: for get_cookies (return only that cookie) and delete_cookie."}),
            ),
            (
                "cookie_domain",
                json!({"type": "string", "description": "For get_cookies: return cookies for this exact domain and its subdomains. Required in hunt mode (or pass an in-scope url): unfiltered get_cookies is refused there, and returned cookies are filtered to in-scope domains. For delete_cookie: the domain the cookie belongs to."}),
            ),
            ("cookie_path", json!({"type": "string"})),
            (
                "cookies",
                json!({
                    "type": "array",
                    "maxItems": MAX_BROWSER_COOKIE_BATCH,
                    "description": "One or more cookies to set, for action='set_cookies'.",
                    "items": {
                        "type": "object",
                        "required": ["name", "value"],
                        "properties": {
                            "name": {"type": "string"},
                            "value": {"type": "string"},
                            "domain": {"type": "string"},
                            "path": {"type": "string"},
                            "secure": {"type": "boolean"},
                            "http_only": {"type": "boolean"},
                            "expires": {"type": "number", "description": "Unix timestamp (seconds) expiry."}
                        }
                    }
                }),
            ),
        ] {
            properties.insert(name.into(), schema);
        }
        properties.insert(
            "format".into(),
            json!({
                "type": "string",
                "enum": ["annotated", "text", "html", "title", "markdown", "md", "text_dump"],
                "description": "Output format for get_content. text returns readable plain text, markdown/md add heading, list, and link structure, html returns the raw document, annotated keeps element references, text_dump returns the raw innerText dump (use on API/error/challenge pages where structured extraction fails)."
            }),
        );
        properties.insert(
            "fields".into(),
            json!({
                "type": "array",
                "description": "For fill_form, include every known field in one call. Use checked=true/false for checkbox or radio state. With top-level submit=true, the bridge requests native form submission after filling; GET forms are serialized by the browser and page submit handlers can run. For select, use one field.",
                "items": {
                    "type": "object",
                    "required": ["selector"],
                    "properties": {
                        "selector": { "type": "string" },
                        "value": { "type": "string" },
                        "values": { "type": "array", "items": {"type": "string"}, "description": "For a multi-select field within fill_form." },
                        "checked": { "type": "boolean" }
                    }
                }
            }),
        );
        properties.insert(
            "scroll_to".into(),
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number" },
                    "y": { "type": "number" }
                }
            }),
        );
        Value::Object(Map::from_iter([
            ("type".into(), json!("object")),
            ("required".into(), json!(["action"])),
            ("properties".into(), Value::Object(properties)),
        ]))
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        // Keep the raw input for the error path: a bare "invalid input" with
        // no field-level reason sends the agent guessing (and retrying blind).
        let params: BrowserInput = match super::serde_coerce::from_value_ref(&input) {
            Ok(params) => params,
            Err(error) => return Err(invalid_input_error(&input, &error)),
        };
        let provider = resolve_provider(params.browser.as_deref())?;
        let action = normalize_action(&params.action);

        // Validate the action *before* the readiness probe: `ensure_ready`
        // talks to Firefox and can take seconds, and when the bridge is not
        // running it reports "browser not ready" for every action — including
        // typos. A misspelled action used to hide behind that message and
        // send the agent into a pointless install loop.
        if !KNOWN_ACTIONS.contains(&action) {
            anyhow::bail!(unsupported_action_message(action));
        }

        if is_fixed_delay_wait(&params) {
            let waited_ms = params.timeout_ms.unwrap_or(0).min(MAX_FIXED_DELAY_WAIT_MS);
            tokio::time::sleep(Duration::from_millis(waited_ms)).await;
            return Ok(attach_browser_metadata(
                render_browser_output(
                    action,
                    "browser wait".into(),
                    json!({
                        "waited": true, "ms": waited_ms, "source": "local"
                    }),
                ),
                provider.id(),
                "firefox",
            ));
        }

        match action {
            "status" => provider.status(&ctx).await,
            "setup" => provider.setup().await,
            other => {
                let setup_message = provider.ensure_ready().await?;
                // A successful action is stronger liveness evidence than
                // the readiness ping, so it refreshes the readiness cache
                // and the next action skips the ping process. Any failure
                // clears the cache: the next action re-pings (and re-runs
                // setup if the bridge died) instead of trusting a stale
                // ready. Page-level failures keep it (TTL 120s): only a
                // bridge-dead error clears readiness, so a page error
                // does not force a ping+respawn on the next action.
                let output = match provider.execute(other, &params, &ctx).await {
                    Ok(output) => {
                        crate::browser::note_browser_bridge_alive();
                        output
                    }
                    Err(error) => {
                        crate::browser::note_browser_action_failed(&error);
                        return Err(error);
                    }
                };
                Ok(match setup_message {
                    Some(message) if !message.is_empty() => prepend_setup_message(output, &message),
                    _ => output,
                })
            }
        }
    }
}

/// Field-level reason plus a truncated echo of what was received, so a
/// mistyped browser argument fails with something actionable instead of a
/// bare "invalid input".
fn invalid_input_error(input: &Value, error: &serde_json::Error) -> anyhow::Error {
    if input
        .get("cookies")
        .is_some_and(|cookies| !cookies.is_null() && !cookies.is_array())
    {
        return anyhow::anyhow!(
            "Invalid browser tool input: 'cookies' expects a JSON array. Pass [] for an empty array, or omit 'cookies' for action='list_cookies'."
        );
    }
    let raw = serde_json::to_string(input).unwrap_or_default();
    let snippet: String = raw.chars().take(500).collect();
    anyhow::anyhow!(
        "Invalid browser tool input: {error}. Received{}: {snippet}",
        if raw.chars().count() > 500 {
            " (truncated)"
        } else {
            ""
        },
    )
}

/// Map action spellings models actually emit onto the canonical ones.
///
/// `navigate` was documented as an alias for `open` in the description but
/// was never accepted anywhere in the dispatch code — it would have fallen
/// through to the "Unsupported browser action" bail.
///
/// The rest are the Playwright / Puppeteer / Selenium names. A model
/// uploading a file writes `set_files` or `set_input_files` (Playwright's
/// `setInputFiles`) and was told the action did not exist, even though
/// `upload` does exactly that. Accepting the names outright is better than
/// rejecting a correct intent over vocabulary.
pub(crate) fn normalize_action(action: &str) -> &str {
    let trimmed = action.trim();
    let lowercase = trimmed.to_ascii_lowercase();
    match lowercase.as_str() {
        "navigate" | "navigate_to_url" | "navigatetourl" | "navigate_and_wait"
        | "navigateandwait" | "goto" | "visit" => "open",
        "back" => "go_back",
        "forward" => "go_forward",
        "close" => "close_tab",
        "content" | "text" | "html" | "getcontent" | "get_page_content" | "getpagecontent" => {
            "get_content"
        }
        "evaluate" | "js" | "javascript" | "run_script" => "eval",
        "session_fetch" | "browser_fetch" | "fetch_via_session" | "authenticated_fetch" => "fetch",
        "recover_tab" | "force_recover_tab" | "reattach_tab" => "force_recover",
        "get_network_log" | "getnetworklog" => "network_log",
        "press_key" | "presskey" | "key" | "keypress" => "press",
        "fill" => "fill_form",
        "set_files" | "setfiles" | "set_input_files" | "setinputfiles" | "upload_file"
        | "upload_files" | "uploadfile" | "attach_file" | "file_upload" => "upload",
        "frame_list" | "framelist" => "list_frames",
        "tab_list" | "tablist" => "list_tabs",
        "new_browser_tab" | "newbrowsertab" => "new_tab",
        "close_browser_tab" | "closebrowsertab" => "close_tab",
        // Locating an element is what `interactables` does. A model that asks
        // for `find` / `search` / `locate` wants the element list, not a
        // rejection: the previous behaviour refused the call outright, the
        // agent retried with a different invented name, and the click it was
        // trying to make never happened.
        "find" | "search" | "locate" | "find_element" | "findelement" | "query" | "elements"
        | "list_elements" | "listelements" | "list_interactables" | "listinteractables" => {
            "interactables"
        }
        // Synchronous load-wait spellings. `open` already waits for the page to
        // load, so a model that asks for an explicit load wait is expressing the
        // same intent: accept it rather than failing the turn with
        // "Unsupported browser action: 'wait_for_load'". Silently doing nothing
        // would be worse than a no-op open, because the next `snapshot` would
        // race a page the model believed it had waited for.
        "wait_for_load"
        | "waitforload"
        | "wait_for_navigation"
        | "waitfornavigation"
        | "wait_for_page_load"
        | "wait_until_loaded"
        | "wait_for_ready"
        | "wait_for_dom"
        | "wait_for_network_idle"
        | "wait_for_networkidle"
        | "wait_for_selector"
        | "waitforselector"
        | "wait_for_timeout"
        | "waitfortimeout"
        | "sleep" => "wait",
        _ => KNOWN_ACTIONS
            .iter()
            .copied()
            .find(|known| known.eq_ignore_ascii_case(trimmed))
            .unwrap_or(trimmed),
    }
}

fn merge_into_metadata_object(existing: Option<Value>) -> Map<String, Value> {
    match existing {
        Some(Value::Object(map)) => map,
        Some(other) => {
            let mut map = Map::new();
            map.insert("result".into(), other);
            map
        }
        None => Map::new(),
    }
}

fn prepend_setup_message(mut output: ToolOutput, message: &str) -> ToolOutput {
    output.output = format!("{}\n\n{}", message, output.output);
    if output.title.is_none() {
        output.title = Some("browser".to_string());
    }

    let mut metadata = merge_into_metadata_object(output.metadata.take());
    metadata.insert("setup_ran".into(), json!(true));
    output.metadata = Some(Value::Object(metadata));
    output
}

fn attach_browser_metadata(
    mut output: ToolOutput,
    backend: &'static str,
    browser: &'static str,
) -> ToolOutput {
    let mut metadata = merge_into_metadata_object(output.metadata.take());
    metadata.insert("backend".into(), json!(backend));
    metadata.insert("browser".into(), json!(browser));
    output.metadata = Some(Value::Object(metadata));
    output
}

fn resolve_provider(browser: Option<&str>) -> Result<&'static dyn BrowserProvider> {
    let browser = browser.unwrap_or("auto").trim().to_ascii_lowercase();
    if FIREFOX_PROVIDER
        .supported_browsers()
        .iter()
        .any(|supported| *supported == browser)
    {
        return Ok(&FIREFOX_PROVIDER);
    }

    anyhow::bail!(
        "Browser backend '{}' is not wired into the built-in browser tool yet. Use auto/firefox for now. Supported: {}",
        browser,
        FIREFOX_PROVIDER.supported_browsers().join(", ")
    )
}

async fn firefox_status(
    provider: &FirefoxBridgeProvider,
    _ctx: &ToolContext,
) -> Result<ToolOutput> {
    let status = crate::browser::ensure_browser_ready_noninteractive().await?;
    let mut metadata = json!({
        "setup_complete": status.setup_complete,
        "binary_installed": status.binary_installed,
        "responding": status.responding,
        "compatible": status.compatible,
        "missing_actions": status.missing_actions,
        "ready": status.ready,
        "backend": if status.binary_installed || status.setup_complete || status.ready {
            provider.id()
        } else {
            "unconfigured"
        },
        "browser": "firefox",
    });

    if status.ready {
        return Ok(
            ToolOutput::new("Browser bridge is installed and responding.")
                .with_title("browser status")
                .with_metadata(metadata),
        );
    }

    if status.responding && !status.compatible {
        let missing = if status.missing_actions.is_empty() {
            "unknown required actions".to_string()
        } else {
            status.missing_actions.join(", ")
        };
        return Ok(ToolOutput::new(format!(
            "Browser bridge is connected, but the live Firefox extension is out of date and does not support required actions: {}. Use action='setup' only to repair or update the existing install. You do not need to run setup before every browser task.",
            missing
        ))
        .with_title("browser status")
        .with_metadata(metadata));
    }

    if status.binary_installed {
        return Ok(ToolOutput::new(
            "Browser bridge binaries are installed, but the live bridge is not responding. Use action='setup' only if you want to repair the existing install. You do not need to run setup before every browser task.",
        )
        .with_title("browser status")
        .with_metadata(metadata));
    }

    metadata["backend"] = json!("unconfigured");
    Ok(ToolOutput::new(
        "Browser bridge is not installed yet. Use action='setup' only for first-time install or repair. You do not need to run setup before every browser task.",
    )
    .with_title("browser status")
    .with_metadata(metadata))
}

async fn firefox_setup(provider: &FirefoxBridgeProvider) -> Result<ToolOutput> {
    let log = crate::browser::ensure_browser_setup().await?;
    let status = crate::browser::ensure_browser_ready_noninteractive().await?;
    let title = if status.ready {
        "browser setup"
    } else {
        "browser setup (incomplete)"
    };
    Ok(ToolOutput::new(log).with_title(title).with_metadata(json!({
        "setup_complete": status.setup_complete,
        "binary_installed": status.binary_installed,
        "responding": status.responding,
        "compatible": status.compatible,
        "missing_actions": status.missing_actions,
        "ready": status.ready,
        "backend": provider.id(),
        "browser": "firefox"
    })))
}

async fn ensure_firefox_ready() -> Result<Option<String>> {
    if crate::browser::browser_bridge_responding().await? {
        return Ok(None);
    }

    // Setup handles first install and repair. Keep registry and manifest work
    // off the happy path for an already connected browser.
    let log = match crate::browser::ensure_browser_setup().await {
        Ok(log) => log,
        Err(error) => format!("Automatic browser setup failed: {error}"),
    };
    if crate::browser::browser_bridge_responding()
        .await
        .unwrap_or(false)
    {
        return Ok(Some(log));
    }
    anyhow::bail!(
        "Firefox browser bridge is not responding. Start Firefox with the AlphaCode Browser Agent enabled and check action='status'.\n{log}"
    );
}

#[derive(Clone)]
struct WorkingTab {
    id: i64,
    window: Option<i64>,
    container: Option<String>,
    connection: Option<u64>,
}

impl WorkingTab {
    fn matches(&self, tab: &Value, params: &Value) -> bool {
        tab_id_from_value(tab) == Some(self.id)
            && tab["windowId"].as_i64() == self.window
            && tab["cookieStoreId"].as_str() == self.container.as_deref()
            && params["windowId"]
                .as_i64()
                .is_none_or(|id| Some(id) == self.window)
            && params["cookieStoreId"]
                .as_str()
                .is_none_or(|id| Some(id) == self.container.as_deref())
    }
}

#[derive(Default)]
struct OpenState {
    owned: Vec<WorkingTab>,
    pending: Option<String>,
}

// Serialize allocation and navigation for each session. Sharing a stripe only
// affects concurrency, while each session keeps its own working tab.
static OPEN_LOCKS: [tokio::sync::Mutex<()>; 64] = [const { tokio::sync::Mutex::const_new(()) }; 64];
const DEFAULT_MANAGED_OPEN_TABS: usize = 4;

fn managed_open_limit() -> usize {
    std::env::var("ALPHACODE_BROWSER_MANAGED_TAB_LIMIT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(DEFAULT_MANAGED_OPEN_TABS)
}

static OPEN_STATES: Mutex<Option<HashMap<String, OpenState>>> = Mutex::new(None);

fn open_states() -> MutexGuard<'static, Option<HashMap<String, OpenState>>> {
    OPEN_STATES.lock().unwrap_or_else(|err| err.into_inner())
}

fn forget_open_tab(session: &str, tab_id: i64) {
    if let Some(states) = open_states().as_mut()
        && let Some(state) = states.get_mut(session)
    {
        state.owned.retain(|tab| tab.id != tab_id);
        if state.owned.is_empty() && state.pending.is_none() {
            states.remove(session);
        }
    }
}

/// Whether this session owns `tab_id`: allocated by `open`/`new_tab`
/// for this session, never merely selected or currently active.
fn session_owns_tab(session: &str, tab_id: i64) -> bool {
    open_states()
        .as_ref()
        .and_then(|states| states.get(session))
        .is_some_and(|state| state.owned.iter().any(|tab| tab.id == tab_id))
}

/// Record a tab this session just created (`new_tab`) as owned, so
/// hunt-mode ownership checks recognise the agent's own working tab.
fn register_owned_tab(session: &str, tab: &Value) {
    let Some(id) = tab_id_from_value(tab) else {
        return;
    };
    let working = WorkingTab {
        id,
        window: tab["windowId"].as_i64(),
        container: tab["cookieStoreId"].as_str().map(str::to_owned),
        connection: None,
    };
    let mut states = open_states();
    let states = states.get_or_insert_with(HashMap::new);
    if !states.contains_key(session) && states.len() >= MAX_TRACKED_SESSION_TABS {
        return;
    }
    let state = states.entry(session.to_owned()).or_default();
    state.owned.retain(|owned| owned.id != id);
    state.owned.push(working);
}

/// Hunt-mode tab-ownership refusal, or `None` when the action may run.
///
/// With an engagement scope installed, tab content is target content
/// only when the tab is this session's own working tab. Reading,
/// evaluating in, or selecting an arbitrary tab — the operator's
/// active tab included — would hand the model whatever the operator
/// happens to be looking at, steered by target content or not. The
/// registry gate cannot see tab ownership, so it is enforced here,
/// where the owned set lives. Cookie actions are exempt (the gate
/// scope-checks their domain; they address no tab), as are
/// `list_tabs`/`get_active_tab` (filtered to owned tabs below) and
/// tab creation. Outside hunt mode nothing changes.
fn hunt_tab_refusal(action: &str, input: &BrowserInput, ctx: &ToolContext) -> Option<String> {
    super::scope::session_scope_policy(&ctx.session_id)?;
    if action == "provider_command" {
        return Some(
            "Browser action 'provider_command' is refused in hunt mode: its raw \
             params cannot be scope-checked. Use the typed browser actions."
                .to_string(),
        );
    }
    if matches!(
        action,
        "status"
            | "setup"
            | "list_tabs"
            | "get_active_tab"
            | "new_tab"
            | "get_cookies"
            | "set_cookies"
            | "delete_cookie"
    ) || (action == "wait" && is_fixed_delay_wait(input))
    {
        return None;
    }
    if action == "open" {
        // No explicit tab: `open` allocates/reuses an owned tab.
        // An explicit tab must already be this session's own.
        return match input.tab_id {
            Some(tab_id) if !session_owns_tab(&ctx.session_id, tab_id) => Some(format!(
                "Browser action 'open' refused in hunt mode: tab {tab_id} is not \
                 owned by this session. Open an in-scope URL without tab_id to \
                 get a working tab, or pass a tab_id this session opened."
            )),
            _ => None,
        };
    }
    if !KNOWN_ACTIONS.contains(&action) {
        return None;
    }
    let resolved = input.tab_id.or_else(|| session_tab_pin(&ctx.session_id));
    match resolved {
        Some(tab_id) if session_owns_tab(&ctx.session_id, tab_id) => None,
        Some(tab_id) => Some(format!(
            "Browser action '{action}' refused in hunt mode: tab {tab_id} is not \
             owned by this session, so its content is not engagement surface. \
             Open the in-scope URL first (that allocates a working tab), then \
             act on that tab."
        )),
        None => Some(format!(
            "Browser action '{action}' refused in hunt mode: it names no tab and \
             this session owns none yet, so it would land on the operator's \
             active tab. Open the in-scope URL first, then retry."
        )),
    }
}

/// Drop every cookie whose domain is not explicitly in scope from a
/// `get_cookies` result, before rendering or metadata capture. The
/// registry gate already requires an in-scope domain/URL; this is
/// the second lock, for a bridge that returns more than was asked
/// (a parent-domain or sibling cookie riding along with the target's).
fn filter_cookies_to_scope(result: &mut Value, session_id: &str) {
    let Some(policy) = super::scope::session_scope_policy(session_id) else {
        return;
    };
    let Some(cookies) = result.get_mut("cookies").and_then(Value::as_array_mut) else {
        return;
    };
    let before = cookies.len();
    cookies.retain(|cookie| {
        cookie
            .get("domain")
            .and_then(Value::as_str)
            .map(|domain| domain.trim().trim_start_matches('.'))
            .is_some_and(|domain| {
                matches!(
                    crate::alphacode_security_core::scope_gate::decide(&policy, domain),
                    crate::alphacode_security_core::scope_gate::ScopeDecision::Allowed { .. }
                )
            })
    });
    let omitted = before - cookies.len();
    if omitted > 0
        && let Value::Object(map) = result
    {
        map.insert("omittedOutOfScopeCookies".to_string(), json!(omitted));
    }
}

/// In hunt mode, keep only this session's owned tabs in a
/// `list_tabs`/`get_active_tab` result: the operator's other tabs
/// (titles and URLs included) are not engagement surface.
fn filter_tabs_to_owned(action: &str, result: &mut Value, session_id: &str) {
    if super::scope::session_scope_policy(session_id).is_none() {
        return;
    }
    match action {
        "list_tabs" => {
            if let Some(tabs) = result.get_mut("tabs").and_then(Value::as_array_mut) {
                let before = tabs.len();
                tabs.retain(|tab| {
                    tab_id_from_value(tab).is_some_and(|id| session_owns_tab(session_id, id))
                });
                let omitted = before - tabs.len();
                if omitted > 0
                    && let Value::Object(map) = result
                {
                    map.insert("omittedUnownedTabs".to_string(), json!(omitted));
                }
            }
        }
        "get_active_tab" => {
            let owned =
                tab_id_from_value(result).is_some_and(|id| session_owns_tab(session_id, id));
            if !owned {
                *result = json!({
                    "tab": null,
                    "note": "The active tab is not owned by this session; in hunt mode only session-owned tabs are visible. Open the in-scope URL to get a working tab."
                });
            }
        }
        _ => {}
    }
}

async fn open_in_firefox<F>(
    session: &str,
    mut params: Value,
    mut bridge: impl FnMut(&'static str, Value) -> F,
) -> Result<(Value, bool)>
where
    F: std::future::Future<Output = Result<Value>> + Send,
{
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    session.hash(&mut hash);
    let _guard = OPEN_LOCKS[hash.finish() as usize % OPEN_LOCKS.len()]
        .lock()
        .await;

    let explicit_target = params["tabId"].as_i64().is_some() && params["newTab"] != true;
    let mut reused = false;
    let mut previous_url = None;
    if !explicit_target {
        let connection = bridge("status", json!({})).await?["nativePortOpenedAt"].as_u64();
        let (owned, pending) = {
            let mut states = open_states();
            let states = states.get_or_insert_with(HashMap::new);
            if !states.contains_key(session) && states.len() >= MAX_TRACKED_SESSION_TABS {
                anyhow::bail!(
                    "Browser working-tab registry is full. Close an existing working tab or pass an explicit tab_id."
                );
            }
            let state = states.entry(session.to_owned()).or_default();
            // Firefox can reuse numeric IDs after a restart. Never recycle IDs
            // learned from a different connection, even at the tab limit.
            state.owned.retain(|tab| {
                let same_connection = connection.is_some() && tab.connection == connection;
                if !same_connection {
                    forget_session_tab(session, tab.id);
                }
                same_connection
            });
            (state.owned.clone(), state.pending.clone())
        };
        let mut target = None;
        if let Some(marker) = pending {
            let tabs = bridge("listTabs", json!({})).await?;
            let matches: Vec<_> = tabs["tabs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|tab| tab["url"].as_str() == Some(&marker))
                .collect();
            if let [tab] = matches.as_slice() {
                target = Some((*tab).clone());
            } else {
                anyhow::bail!(
                    "Previous Firefox allocation is unconfirmed. Check list_tabs for {marker} and pass its tab_id to continue."
                );
            }
        } else if params["newTab"] != true && connection.is_some() {
            for tab in owned.iter().rev().filter(|tab| {
                connection == tab.connection
                    && params["windowId"]
                        .as_i64()
                        .is_none_or(|id| Some(id) == tab.window)
                    && params["cookieStoreId"]
                        .as_str()
                        .is_none_or(|id| Some(id) == tab.container.as_deref())
            }) {
                match bridge("getTab", json!({"tabId": tab.id})).await {
                    Ok(current) if tab.matches(&current, &params) => {
                        target = Some(current);
                        reused = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(error) if missing_tab_error(&error.to_string()) => {
                        if let Some(state) = open_states()
                            .as_mut()
                            .and_then(|states| states.get_mut(session))
                        {
                            state.owned.retain(|owned| {
                                owned.id != tab.id || owned.connection != connection
                            });
                        }
                        forget_session_tab(session, tab.id);
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        // `new_tab=true` is a preference, not a reason to dead-end the whole
        // browser tool. Once this session owns its bounded number of tabs,
        // recycle the least-recently-used compatible live tab. Reusing is safe:
        // only tabs allocated/claimed by this session are in `owned`, and every
        // subsequent action remains explicitly pinned to the selected tab id.
        if target.is_none() {
            let limit = managed_open_limit();
            let at_capacity = open_states()
                .as_ref()
                .and_then(|states| states.get(session))
                .is_some_and(|state| state.owned.len() >= limit);
            if at_capacity {
                let inventory = bridge("listTabs", json!({})).await?;
                let tabs = inventory["tabs"]
                    .as_array()
                    .context("Firefox returned no tab inventory")?;
                let live_ids: std::collections::HashSet<_> = tabs
                    .iter()
                    .map(|tab| tab_id_from_value(tab).context("Firefox tab has no ID"))
                    .collect::<Result<_>>()?;
                if let Some(state) = open_states()
                    .as_mut()
                    .and_then(|states| states.get_mut(session))
                {
                    state.owned.retain(|tab| live_ids.contains(&tab.id));
                    if state.owned.len() >= limit {
                        target = state.owned.iter().find_map(|owned| {
                            tabs.iter().find(|tab| owned.matches(tab, &params)).cloned()
                        });
                        anyhow::ensure!(
                            target.is_some(),
                            "This session owns {limit} browser tabs, but none match the requested window or container. Pass an owned tab_id, close one, or omit the window/container constraint."
                        );
                        reused = true;
                    }
                }
                if let Some(id) = session_tab_pin(session)
                    && !live_ids.contains(&id)
                {
                    forget_session_tab(session, id);
                }
            }
        }
        let tab = match target {
            Some(tab) => tab,
            None => {
                let marker = format!("about:blank#alphacode-{}", uuid::Uuid::new_v4());
                if let Some(state) = open_states()
                    .as_mut()
                    .and_then(|states| states.get_mut(session))
                {
                    state.pending = Some(marker.clone());
                }
                let mut allocation = json!({"url": marker, "focus": false, "wait": false});
                for key in ["windowId", "cookieStoreId"] {
                    if let Some(value) = params.get(key) {
                        allocation[key] = value.clone();
                    }
                }
                bridge("newSession", allocation).await.with_context(|| {
                    format!("Firefox allocation outcome is unconfirmed. Check list_tabs for {marker} before retrying.")
                })?
            }
        };
        let id = tab_id_from_value(&tab).context("Firefox allocation returned no tab ID")?;
        let working = WorkingTab {
            id,
            window: tab["windowId"].as_i64(),
            container: tab["cookieStoreId"].as_str().map(str::to_owned),
            connection,
        };
        if !working.matches(&tab, &params) {
            // Keep a pending allocation recoverable when Firefox returns a
            // tab outside the requested scope. Clearing the marker or claiming
            // the tab before this check would leave stale ownership behind.
            anyhow::bail!(
                "Firefox tab {id} belongs to a different window or container. Select the intended tab explicitly."
            );
        }
        if let Some(state) = open_states()
            .as_mut()
            .and_then(|states| states.get_mut(session))
        {
            state.pending = None;
            state
                .owned
                .retain(|tab| tab.id != id || tab.connection != connection);
            state.owned.push(working.clone());
        }
        previous_url = tab["url"].as_str().map(str::to_owned);
        remember_session_tab(session, id);
        params["tabId"] = json!(id);
    } else if params["wait"] != false {
        let tab = bridge("getTab", json!({"tabId": params["tabId"]})).await?;
        previous_url = tab["url"].as_str().map(str::to_owned);
    }

    params["newTab"] = json!(false);
    let id = params["tabId"].clone();
    let wait = params["wait"] != false;
    let requested_url = params["url"].as_str().map(str::to_owned);
    let timeout_ms = params["timeoutMs"]
        .as_u64()
        .unwrap_or(DEFAULT_PAGE_WAIT_TIMEOUT_MS)
        .clamp(1_000, MAX_PAGE_WAIT_TIMEOUT_MS);
    params["timeoutMs"] = json!(timeout_ms);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    match bridge("navigate", params).await {
        Ok(mut result) => {
            // Older extensions can observe the completed previous document
            // immediately after tabs.update, before the new load has started.
            let stale_url =
                previous_url.filter(|previous| requested_url.as_deref() != Some(previous));
            let awaiting_first_page = stale_url
                .as_deref()
                .is_some_and(|url| url.starts_with("about:blank"))
                && requested_url
                    .as_deref()
                    .is_some_and(|url| !url.starts_with("about:blank"));
            let is_new_document = |url: &str| {
                !url.is_empty()
                    && Some(url) != stale_url.as_deref()
                    && !(awaiting_first_page && url.starts_with("about:blank"))
            };
            let still_loading = result["tab"]["status"] == "loading";
            let previous_document =
                stale_url.is_some() && !result["tab"]["url"].as_str().is_some_and(is_new_document);
            if wait && (still_loading || previous_document) {
                while let Ok(current) = tokio::time::timeout_at(deadline, async {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    bridge("getTab", json!({"tabId": id})).await
                })
                .await
                {
                    let current = current?;
                    let ready = current["status"] == "complete"
                        && current["url"].as_str().is_some_and(is_new_document);
                    result["tab"] = current;
                    if ready {
                        return Ok((result, reused));
                    }
                }
                result["readinessTimedOut"] = json!(true);
            }
            Ok((result, reused))
        }
        Err(error) if is_navigation_timeout(&error.to_string()) => {
            let tab = bridge("getTab", json!({"tabId": id}))
                .await
                .with_context(|| format!("Navigation readiness timed out for Firefox tab {id}"))?;
            Ok((json!({"tab": tab, "readinessTimedOut": true}), reused))
        }
        Err(error) => Err(error),
    }
}

async fn execute_firefox_action(
    _provider: &FirefoxBridgeProvider,
    action: &str,
    input: &BrowserInput,
    ctx: &ToolContext,
) -> Result<ToolOutput> {
    // Bug fix #13: scope every untargeted action to the tab this session
    // owns (opened via new_tab/open, or explicitly select_tab'd). Without
    // the pin the bridge resolves untargeted actions against the user's
    // currently active tab, so the agent would read, click, and type in the
    // tab the user is working in.
    let (bridge_action, mut bridge_params, title) = bridge_request(action, input)?;

    // Hunt mode: tab content/actions only on this session's own tabs.
    if let Some(refusal) = hunt_tab_refusal(action, input, ctx) {
        anyhow::bail!(refusal);
    }

    // `uploadFile` needs the file bytes inline (base64), so the payload is
    // built here rather than in the pure `bridge_request` mapping. Done
    // before the pin so the injected `tabId` lands in the final params.
    if action == "upload" {
        let mut upload = upload_params(input, ctx).await?;
        apply_common_targeting(&mut upload, input);
        bridge_params = Value::Object(upload);
    }

    if action == "open" {
        // The wire mapping defaults to newTab for older bridge callers. Here
        // the default is reuse, with allocation handled before navigation.
        bridge_params["newTab"] = json!(input.new_tab.unwrap_or(false));
        let started = SystemTime::now();
        let (mut result, reused) =
            open_in_firefox(&ctx.session_id, bridge_params, |action, params| {
                firefox_run_bridge_command(action, params, ctx)
            })
            .await
            .map_err(|error| enrich_browser_error(action, error))?;
        if let Some(tab_id) = tab_id_from_value(&result) {
            remember_session_tab(&ctx.session_id, tab_id);
        }
        if let Some(tab) = result.get_mut("tab") {
            annotate_firefox_tab_load(tab);
            if input.wait != Some(false) {
                check_firefox_navigation(tab, Some(started), ctx).await?;
            }
        }
        let result = if reused {
            annotate_pinned_targeting(result)
        } else {
            result
        };
        return Ok(render_browser_output(action, title, result));
    }

    // `provider_command` is a raw passthrough: the caller owns the whole wire
    // payload, so the pin must not inject a `tabId` it never asked for.
    let pinned = if action == "provider_command" {
        false
    } else {
        apply_session_tab_pin(&mut bridge_params, &ctx.session_id)
    };

    if !pinned
        && bridge_params.get("tabId").and_then(Value::as_i64).is_none()
        && TAB_SCOPED_MUTATING_ACTIONS.contains(&action)
    {
        anyhow::bail!(
            "Browser action '{action}' requires a target. Open a working tab first or pass an explicit tab_id."
        );
    }

    if action == "force_recover" {
        let result = force_recover_tab(&bridge_params, ctx)
            .await
            .map_err(|error| enrich_browser_error(action, error))?;
        if let Some(tab_id) = tab_id_from_value(&result) {
            remember_session_tab(&ctx.session_id, tab_id);
        }
        let result = if pinned {
            annotate_pinned_targeting(result)
        } else {
            result
        };
        return Ok(render_browser_output(action, title, result));
    }

    if bridge_action == "screenshot" {
        return screenshot_via_bridge(&bridge_params, title, ctx).await;
    }

    // The wire has no batch cookie-set: one `setCookie` call per cookie.
    // Writes are never retried (a retry after a partial apply would duplicate
    // work). All cookies are validated up front so a bad entry fails before
    // anything is written instead of leaving a partial apply.
    if action == "set_cookies" {
        let cookies = input.cookies.as_ref().ok_or_else(|| {
            anyhow::anyhow!("set_cookies requires 'cookies' (array of {{name, value, ...}})")
        })?;
        anyhow::ensure!(
            cookies.len() <= MAX_BROWSER_COOKIE_BATCH,
            "set_cookies accepts at most {MAX_BROWSER_COOKIE_BATCH} cookies per call; received {}.",
            cookies.len()
        );
        let mut calls = Vec::with_capacity(cookies.len());
        for cookie in cookies {
            let mut params = set_cookie_params(cookie, input.url.as_deref())?;
            apply_common_targeting(&mut params, input);
            calls.push((cookie.name.clone(), Value::Object(params)));
        }
        // No tab pin here: `cookieAction` addresses cookies by url/domain and
        // never resolves a tab, so a `tabId` would be dead weight.
        let mut applied = Vec::with_capacity(calls.len());
        for (name, params) in calls {
            let one = match firefox_run_bridge_command("setCookie", params, ctx).await {
                Ok(result) => result,
                Err(error) => {
                    let error = enrich_browser_error(action, error);
                    anyhow::bail!(
                        "set_cookies applied {} cookie(s), then failed while setting '{}': {error}. Earlier cookies remain changed; inspect cookie state before retrying.",
                        applied.len(),
                        name
                    );
                }
            };
            applied.push(json!({"name": name, "result": one}));
        }
        return Ok(render_browser_output(
            action,
            title,
            json!({"set": applied}),
        ));
    }

    // `type`'s `submit` flag is silently ignored by the content script
    // (`typeInto` never reads it), so capture the targeting keys now — before
    // `bridge_params` is moved into the bridge call — and issue a native Enter
    // press afterwards, which is what actually calls `form.requestSubmit()`.
    let submit_press = if action == "type" && input.submit == Some(true) {
        let mut enter = Map::new();
        enter.insert("key".into(), json!("Enter"));
        enter.insert("submit".into(), json!(true));
        for key in ["tabId", "frameId"] {
            if let Some(value) = bridge_params.get(key) {
                enter.insert(key.into(), value.clone());
            }
        }
        Some(Value::Object(enter))
    } else {
        None
    };

    // CSP memory: page-world eval already refused on this tab; do not
    // burn another call rediscovering it.
    let mut csp_note: Option<String> = None;
    if action == "eval"
        && bridge_params.get("pageWorld").and_then(Value::as_bool) == Some(true)
        && page_world_known_blocked(
            &ctx.session_id,
            bridge_params.get("tabId").and_then(Value::as_i64),
        )
    {
        bridge_params["pageWorld"] = json!(false);
        csp_note = Some(
            "page_world forced to false: page-world eval was already refused (CSP) on this tab in this session."
                .to_string(),
        );
    }

    let started = SystemTime::now();
    let extraction =
        matches!(action, "snapshot" | "get_content") && input.format.as_deref() != Some("title");
    let primary = if action == "upload" {
        run_firefox_upload(bridge_params.clone(), ctx).await
    } else {
        firefox_run_bridge_command_with_retry(action, &bridge_action, bridge_params.clone(), ctx)
            .await
    };
    let mut result = match primary {
        Ok(value) if extraction => {
            // Decide *after* readable extraction, not on the raw bridge
            // payload: for text/markdown the payload is the raw document,
            // which is non-empty even when extraction yields nothing, so a
            // pre-extraction emptiness check never fired and the caller got
            // script/style markup back. An empty extraction (or an empty
            // structured result) falls back to the innerText dump, whose
            // text is the evidence on API/error/challenge documents.
            extraction_result_or_dump(value, action, &bridge_params, input, ctx).await
        }
        Ok(value) => value,
        Err(error) if extraction => {
            // An explicit text_dump already took the isolated-world dump
            // path; repeating it as its own fallback cannot change the
            // outcome, so only force_recover remains below.
            let dump_attempt = if explicit_text_dump(input) {
                Err(anyhow::anyhow!(
                    "explicit text_dump already used the isolated-world innerText path"
                ))
            } else {
                text_dump_fallback(&bridge_params, input, ctx).await
            };
            match dump_attempt {
                Ok(mut dump) => {
                    annotate_extraction_fallback(&mut dump, &error.to_string());
                    dump
                }
                Err(dump_error) => {
                    if input.force_recover == Some(true) {
                        // Last resort, explicitly opted into: reset the tab
                        // session (reload) and retry extraction once.
                        force_recover_tab(&bridge_params, ctx).await.map_err(|recover| {
                            enrich_browser_error(
                                action,
                                anyhow::anyhow!(
                                    "{error}\n\nText-dump fallback also failed: {dump_error}\n\nforce_recover failed: {recover}"
                                ),
                            )
                        })?;
                        match firefox_run_bridge_command_with_retry(
                            action,
                            &bridge_action,
                            bridge_params.clone(),
                            ctx,
                        )
                        .await
                        {
                            Ok(value) => {
                                // The retry is judged post-extraction too:
                                // a recovered tab whose readable extraction
                                // is still empty gets the dump, not markup.
                                let mut value = extraction_result_or_dump(
                                    value,
                                    action,
                                    &bridge_params,
                                    input,
                                    ctx,
                                )
                                .await;
                                annotate_extraction_fallback(
                                    &mut value,
                                    "recovered after force_recover reload",
                                );
                                value
                            }
                            Err(retry_error) => {
                                return Err(enrich_browser_error(action, retry_error));
                            }
                        }
                    } else if explicit_text_dump(input) {
                        return Err(enrich_browser_error(action, error));
                    } else {
                        return Err(enrich_browser_error(
                            action,
                            anyhow::anyhow!(
                                "{error}\n\nText-dump fallback also failed: {dump_error}"
                            ),
                        ));
                    }
                }
            }
        }
        Err(error)
            if action == "eval"
                && bridge_params.get("pageWorld").and_then(Value::as_bool) == Some(true)
                && eval_error_category(&error.to_string().to_ascii_lowercase()) == "restricted" =>
        {
            // CSP refused the injected script before it ran, so an
            // isolated-world retry cannot double-apply side effects.
            remember_csp_blocked(
                &ctx.session_id,
                bridge_params.get("tabId").and_then(Value::as_i64),
            );
            let mut retry_params = bridge_params.clone();
            retry_params["pageWorld"] = json!(false);
            match firefox_run_bridge_command_with_retry(action, &bridge_action, retry_params, ctx)
                .await
            {
                Ok(mut value) => {
                    if let Some(object) = value.as_object_mut() {
                        object.insert(
                            "pageWorldFallback".into(),
                            json!("page-world eval refused (CSP); retried automatically in the isolated world. Later evals on this tab default to isolated."),
                        );
                    }
                    value
                }
                Err(retry_error) => {
                    return Err(enrich_browser_error(
                        action,
                        anyhow::anyhow!(
                            "page-world eval refused (CSP) and the automatic isolated-world retry also failed: {retry_error}"
                        ),
                    ));
                }
            }
        }
        Err(error) => {
            let enriched = enrich_browser_error(action, error);
            if action == "eval" {
                let count = note_eval_error(
                    &ctx.session_id,
                    &eval_error_signature(&enriched.to_string()),
                );
                if count >= 2 {
                    return Err(anyhow::anyhow!(
                        "{enriched}\n\n[repeated eval error #{count} in this session] The same failure already happened and the hint above was not applied. Stop retrying variants of the same script. For session API/GraphQL calls use action='fetch' (url/method/headers/body) — no hand-written promise code. For DOM reads use action='snapshot' or get_content format=text_dump."
                    ));
                }
            }
            return Err(enriched);
        }
    };
    if let Some(note) = csp_note
        && let Some(object) = result.as_object_mut()
    {
        object.insert("pageWorldFallback".into(), json!(note));
    }

    if let Some(mut press_params) = submit_press {
        if press_params.get("frameId").is_none()
            && let Some(frame_id) = result["frameId"].as_i64()
        {
            press_params["frameId"] = json!(frame_id);
        }
        let pressed = match firefox_run_bridge_command("press", press_params, ctx).await {
            Ok(result) => result,
            Err(error) => {
                let error = enrich_browser_error("press", error);
                anyhow::bail!(
                    "Browser type action succeeded, but the follow-up Enter press failed; the text may already be present and form submission is unconfirmed. Inspect the page before retrying. {error}"
                );
            }
        };
        if let Some(object) = result.as_object_mut() {
            object.insert(
                "submit".into(),
                json!({"submitted": true, "result": pressed}),
            );
        }
    }

    if matches!(action, "snapshot" | "get_content") {
        if action == "get_content" && input.format.as_deref() == Some("title") {
            retain_content_titles(&mut result);
        } else {
            // Extraction already ran inside `extraction_result_or_dump`
            // (that is where the fallback decision is made). A dump that
            // replaced the extraction must not be re-extracted here: its
            // innerText may legitimately *show* markup as text. The cap
            // below is what bounds the extracted/dumped result to the
            // caller's maxChars, even though the bridge was asked for a
            // larger raw document to extract from.
            cap_browser_page_content(&mut result, content_limit(input));
        }
    }

    // Learn/maintain the session tab pin from the actions that create or
    // retarget the session's tab, and drop it when that tab is closed.
    match action {
        "new_tab" | "select_tab" => {
            if action == "new_tab" {
                register_owned_tab(&ctx.session_id, &result);
            }
            if let Some(tab_id) = tab_id_from_value(&result) {
                remember_session_tab(&ctx.session_id, tab_id);
            }
        }
        "close_tab" => {
            let closed = tab_id_from_value(&result)
                .or(input.tab_id)
                .or_else(|| session_tab_pin(&ctx.session_id));
            if let Some(tab_id) = closed {
                forget_open_tab(&ctx.session_id, tab_id);
                forget_session_tab(&ctx.session_id, tab_id);
            }
        }
        _ => {}
    }

    match action {
        "new_tab" | "reload" | "go_back" | "go_forward" => {
            annotate_firefox_tab_load(&mut result);
            if input.wait != Some(false) {
                check_firefox_navigation(&result, Some(started), ctx).await?;
            }
        }
        "get_active_tab" => annotate_firefox_tab_load(&mut result),
        "list_tabs" => {
            if let Some(tabs) = result["tabs"].as_array_mut() {
                tabs.iter_mut().for_each(annotate_firefox_tab_load);
            }
        }
        _ => {}
    }

    // The render-side cookie filter keys off the result's `domain`
    // field, but the bridge is not obliged to echo the requested
    // filter back. Record the caller's filter here so the local
    // filter in `format_cookies_result` always applies: an unfiltered
    // get_cookies render can dump every cookie in the browser
    // (thousands, across every domain) into the model's context.
    if action == "get_cookies"
        && let Some(domain) = input.cookie_domain.as_deref()
        && let Value::Object(map) = &mut result
    {
        map.entry("domain".to_string())
            .or_insert_with(|| json!(domain));
    }
    // Hunt mode second locks, applied before rendering/metadata so
    // out-of-scope cookies and unowned tabs never reach the model.
    if action == "get_cookies" {
        filter_cookies_to_scope(&mut result, &ctx.session_id);
    }
    filter_tabs_to_owned(action, &mut result, &ctx.session_id);

    let result = if pinned {
        annotate_pinned_targeting(result)
    } else {
        result
    };
    Ok(render_browser_output(action, title, result))
}

fn annotate_firefox_tab_load(tab: &mut Value) {
    let url = tab["url"].as_str().unwrap_or("");
    let internal_error = ["about:neterror", "about:certerror", "about:blocked"]
        .iter()
        .any(|name| url.split(['?', '#']).next() == Some(name));
    let error_title = tab["title"]
        .as_str()
        .is_some_and(|title| title.trim().eq_ignore_ascii_case("Problem loading page"));

    if internal_error {
        tab["loadState"] = json!("failed");
    } else if error_title && tab["status"] == "complete" {
        // Firefox can expose the requested HTTP URL and a complete tab even
        // when it is showing browser error UI. A page can share the title.
        tab["loadState"] = json!("possible_error");
    }
}

async fn check_firefox_navigation(
    tab: &Value,
    navigation_started: Option<SystemTime>,
    ctx: &ToolContext,
) -> Result<()> {
    let (Some(id), Some(url)) = (tab_id_from_value(tab), tab["url"].as_str()) else {
        return Ok(());
    };
    if tab["loadState"] == "failed" {
        anyhow::bail!(
            "Firefox could not load tab {id} ({url}). Firefox is showing a browser error page."
        );
    }
    // Firefox can report a complete error document before it updates the
    // title, and the title is localized. Check recent main-frame failures
    // even if the title appears normal.
    if (url.starts_with("http://") || url.starts_with("https://"))
        && let Ok(Ok(log)) = tokio::time::timeout(
            Duration::from_secs(2),
            firefox_run_bridge_command(
                "getNetworkLog",
                json!({"tabId": id, "type": "main_frame", "limit": 8}),
                ctx,
            ),
        )
        .await
        && let Some(reason) = firefox_navigation_error(&log, url, navigation_started)
    {
        anyhow::bail!(
            "Firefox could not load tab {id} ({url}): {reason}. The tab is still open. Check the address and connection, then use reload if appropriate."
        );
    }
    Ok(())
}

fn firefox_navigation_error<'a>(
    log: &'a Value,
    url: &str,
    navigation_started: Option<SystemTime>,
) -> Option<&'a str> {
    let (url, _) = url.split_once('#').unwrap_or((url, ""));
    let latest = log["entries"]
        .as_array()?
        .iter()
        .rev()
        .find(|entry| entry["frameId"] == 0 && entry["url"].as_str() == Some(url))?;
    let started_ms = navigation_started
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as f64);
    if latest["stage"] != "error"
        || started_ms.is_some_and(|started| {
            latest["timeStamp"]
                .as_f64()
                .is_none_or(|time| time < started)
        })
    {
        return None;
    }
    latest["error"]
        .as_str()
        .filter(|reason| reason.starts_with("NS_ERROR_") && *reason != "NS_ERROR_ABORT")
}

/// Ceiling for a locally honored `wait` delay, so a mistyped `timeout_ms`
/// cannot pin a tool call open for hours.
const MAX_FIXED_DELAY_WAIT_MS: u64 = 120_000;

/// True when `wait` asked for nothing but a delay.
///
/// The extension's `waitFor` resolves a targetless request against
/// `document.readyState`, so `timeout_ms` on its own never actually waits.
fn is_fixed_delay_wait(input: &BrowserInput) -> bool {
    matches!(
        input.action.trim().to_ascii_lowercase().as_str(),
        "wait" | "wait_for_timeout" | "waitfortimeout" | "sleep"
    ) && input.timeout_ms.is_some()
        && input.selector.is_none()
        && input.text.is_none()
        && input.contains.is_none()
        && input.position.is_none()
}

/// Record in the tool metadata that an action was scoped to the session's
/// own tab, so operators can see the agent is not touching their tab.
fn annotate_pinned_targeting(mut result: Value) -> Value {
    if let Some(object) = result.as_object_mut() {
        object.insert("pinnedTab".to_string(), json!(true));
    }
    result
}

/// Turns common raw bridge/eval failures into actionable hints instead of
/// leaving the agent to guess. Only `eval` produces JavaScript syntax/runtime
/// errors now — `press` uses the extension's native key handling — so the
/// eval-specific hints are keyed on the action or on the bridge's own
/// `Evaluate error:` prefix.
/// Category tag for an eval failure: `syntax`, `timeout`, `restricted`,
/// `runtime`, or `bridge`.
///
/// The extension collapses every evaluation failure into one message —
/// "Firefox script evaluation failed: … Check page permissions and the
/// script syntax." — whose advice points at permissions even when the
/// failure is a plain syntax error in the script itself (SpiderMonkey's
/// "missing ) in parenthetical" is exactly that). The tag names the real
/// failure class so the caller can self-correct in one step; the full
/// original message is always preserved alongside it. Takes the
/// lowercased message text.
fn eval_error_category(lower: &str) -> &'static str {
    if lower.contains("evaluate timed out") || lower.contains("evaluation_timeout") {
        return "timeout";
    }
    if lower.contains("content security policy")
        || lower.contains("unsafe-eval")
        || lower.contains("page world is not supported")
        || lower.contains("main world is not supported")
        || lower.contains("evaluation_restricted")
        || lower.contains("restricted_page")
        || lower.contains("page_world_eval_restricted")
        || lower.contains("missing host permission")
    {
        return "restricted";
    }
    const SYNTAX_MARKERS: &[&str] = &[
        "syntaxerror",
        "syntax error",
        "missing ) in parenthetical",
        "missing ) after argument list",
        "missing ] in index expression",
        "missing } in compound statement",
        "missing : after property",
        "missing ; before statement",
        "missing operand",
        "missing formal parameter",
        "unexpected token",
        "unexpected end of input",
        "invalid or unexpected token",
        "unterminated string",
        "unterminated comment",
        "invalid regular expression",
        "expected expression",
        "redeclaration of",
    ];
    if SYNTAX_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return "syntax";
    }
    if lower.contains("illegal return")
        || lower.contains("'return' outside of function")
        || lower.contains("\"return\" outside of function")
        || lower.contains("await is only valid in async")
        || lower.contains("unknown action")
    {
        return "bridge";
    }
    // Everything else — ReferenceError, TypeError, a page-side throw, the
    // bridge's EVALUATION_SCRIPT_ERROR — is the script's runtime behaviour.
    "runtime"
}

fn enrich_browser_error(action: &str, err: anyhow::Error) -> anyhow::Error {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if missing_tab_error(&msg) {
        return anyhow::anyhow!(
            "{msg}\n\nHint: the browser tab changed or closed (often after a bridge/server restart). \
             Run action='list_tabs', then action='select_tab' with a current tab_id, or action='open' \
             to create a fresh tab before retrying. \
             Use an existing tab only if it is the intended target."
        );
    }
    if lower.contains("connection refused")
        || (lower.contains("websocket") && lower.contains("no connection could be made"))
    {
        return anyhow::anyhow!(
            "{msg}\n\nHint: the Firefox bridge is not connected. Run action='status' once, then action='setup' if it is not ready; avoid repeatedly retrying the browser action."
        );
    }
    if lower.contains("missing host permission") || lower.contains("missing host permissions") {
        return anyhow::anyhow!(
            "{msg}\n\nHint: Firefox has not granted the browser extension access to this site, or the page is a restricted browser/internal page. Check the extension's site permissions and the selected tab; browser-internal pages cannot be scripted."
        );
    }
    if action == "eval" || bridge_is_evaluate(&msg) {
        if lower.contains("content security policy")
            || lower.contains("unsafe-eval")
            || lower.contains("page world is not supported")
            || lower.contains("main world is not supported")
            || lower.contains("page-world evaluation is restricted")
            || lower.contains("page world evaluation is restricted")
            || lower.contains("page world is restricted")
        {
            return anyhow::anyhow!(
                "[eval-error: restricted] {msg}\n\nHint: page-world evaluation is blocked on this page — Firefox or the page CSP refused the injected script. Retry the same script with 'page_world': false; the isolated eval world can still read the DOM and most page state. You can also inspect the page with action='snapshot' if available. If the value you need exists only in the page's own JS world, it is unreachable on this page — do not keep retrying page-world eval."
            );
        }
        if lower.contains("evaluate timed out") {
            return anyhow::anyhow!(
                "[eval-error: timeout] {msg}\n\nHint: the script did not finish before its deadline. Use 'timeout_ms' for a longer deadline, or split the operation into smaller steps. A timed-out script may still have performed actions; inspect the page before retrying."
            );
        }
        if lower.contains("not a valid url") || lower.contains("invalid url") {
            return anyhow::anyhow!(
                "[eval-error: runtime] {msg}\n\nHint: relative fetch URLs may be resolved against the extension context. Use an absolute URL (for example, new URL(path, location.href).href), or explicitly use 'page_world': true if page-origin execution is needed. Check the target and permissions before retrying a request that can change state."
            );
        }
        if lower.contains("await is only valid in async") {
            return anyhow::anyhow!(
                "[eval-error: bridge] {msg}\n\nHint: top-level `await` is supported by a current bridge, but this error came from an old extension. Update with action='setup', or wrap manually: `return (async () => {{ ... return await fetch(u).then(r => r.text()); }})()`."
            );
        }
        if lower.contains("illegal return statement")
            || lower.contains("'return' outside of function")
            || lower.contains("\"return\" outside of function")
        {
            return anyhow::anyhow!(
                "[eval-error: bridge] {msg}\n\nHint: this Firefox extension used an older raw-eval path that rejected `return` and top-level `await`. Run browser action='setup' to install the current extension; AlphaCode also wraps new eval calls for backward compatibility."
            );
        }
        if lower.contains("unmatched") && lower.contains("regular expression") {
            return anyhow::anyhow!(
                "[eval-error: syntax] {msg}\n\nHint: a regex literal has an unescaped `)` or `/`. Escape literal parens (`\\(`, `\\)`) and slashes (`\\/`) inside `/.../`, or use `new RegExp(\"...\")` to avoid literal parsing."
            );
        }
        if lower.contains(".then is not a function") || lower.contains("then is not a function") {
            return anyhow::anyhow!(
                "[eval-error: runtime] {msg}\n\nHint: `.then` was called on a non-Promise — usually `(await fetch(u)).then(...)` or `.then` on a string/array. fetch returns a Promise; the awaited Response does not. Use exactly: `const r = await fetch(u, {{credentials: 'include'}}); return await r.text();` For many URLs: `return await Promise.all(urls.map(async u => (await (await fetch(u)).text())));` Or skip hand-written fetch entirely: action='fetch' with url/method/headers/body runs the session fetch for you."
            );
        }
        if lower.contains("is not a function") {
            return anyhow::anyhow!(
                "[eval-error: runtime] {msg}\n\nHint: `.text()` exists on fetch Response objects, not on plain strings/arrays. Use `await (await fetch(url)).text()`, and for many URLs use `await Promise.all(urls.map(u => fetch(u).then(r => r.text())))` — `.map(...).catch` is invalid because arrays have no `.catch`."
            );
        }
        if lower.contains("is not defined") || lower.contains("can't find variable") {
            return anyhow::anyhow!(
                "[eval-error: runtime] {msg}\n\nHint: the script referenced something the isolated eval world cannot see (a page function, variable, or form handler). Retry the same script with 'page_world': true so it runs in the page's own JS context; if the error persists there, the symbol genuinely does not exist on the page."
            );
        }
        if lower.contains("can't access property")
            || (lower.contains("cannot read propert") && lower.contains("undefined"))
        {
            return anyhow::anyhow!(
                "[eval-error: runtime] {msg}\n\nHint: the script ran, but the value it indexed into is undefined in this eval world — the page may not define it, may only set it once it has loaded, or it may live in another frame or the page world. Check it exists before indexing (for example `return typeof window.IJ_values`, or use optional chaining such as `window.IJ_values?.[1]`), wait for the page to finish loading or target the right frame, and do not retry the same indexing unchanged."
            );
        }
        if lower.contains("expected expression") {
            return anyhow::anyhow!(
                "[eval-error: syntax] {msg}\n\nHint: JS syntax error — usually a stray `)` / `}}` or an unfinished arrow function. End eval scripts with `return <value>` and check bracket balance. Prefer small scripts: snapshot first, then one focused eval."
            );
        }
        if eval_error_category(&lower) == "syntax" {
            return anyhow::anyhow!(
                "[eval-error: syntax] {msg}\n\nHint: Firefox's parser rejected the script — this is not a page-permission problem, and switching `page_world` will not repair JavaScript syntax. Check delimiter balance and string/regex escaping, end the eval with `return <value>`, and simplify or split the expression before retrying. If the script is balanced, treat the remaining mismatch as an extension wrapping/parser failure: run a snapshot, then try one small expression. Do not retry the same script unchanged."
            );
        }
        // Preserve the bridge's full diagnostic and always provide a concrete
        // recovery route for errors whose browser/extension wording we do not
        // recognize yet. The TUI status row is intentionally compact, but the
        // tool result now remains useful instead of ending at "Firefox script…".
        let category = eval_error_category(&lower);
        return anyhow::anyhow!(
            "[eval-error: {category}] {msg}\n\nHint: Firefox rejected the script. Run a snapshot to confirm the selected tab and page state, then retry one small expression ending in `return <value>`. If the script uses page-defined variables or functions, set `page_world: true`; otherwise leave it false. Eval is never auto-retried because the first attempt may already have changed the page."
        );
    }
    if matches!(action, "get_content" | "snapshot") {
        return anyhow::anyhow!(
            "{msg}\n\nHint: structured extraction failed on this tab (API, error, and challenge pages commonly defeat it, and page-world eval may be CSP-blocked). The get_content format=text_dump raw innerText dump was already tried. Next: action='force_recover' reloads and reattaches the tab session, action='network_log' shows recent request method/status/url (the bridge does not capture headers — use httpflow when response headers are the evidence), or read the URL directly with httpflow/webfetch if browser state is not needed."
        );
    }
    if (action == "select" || action == "fill_form") && lower.contains("no element") {
        return anyhow::anyhow!(
            "{msg}\n\nHint: the selector didn't match anything at eval time. Run action='interactables' or a snapshot right before select/fill_form — the element may not exist yet (still loading) or the selector may target a wrapper rather than the actual <select>/<input>."
        );
    }
    if (action == "click" || action == "hover" || action == "type")
        && lower.contains("element not found")
    {
        return anyhow::anyhow!(
            "{msg}\n\nHint: nothing on the page matched the given selector/text/coordinates. \
             Run action='interactables' or 'snapshot' and copy the returned selector. If the element is \
             present but hidden (collapsed menu, display:none), add include_hidden=true. If the page \
             was still loading, action='wait' for the text before retrying. Elements inside iframes \
             need action='list_frames' plus frame targeting."
        );
    }
    if action == "drag_and_drop" && lower.contains("unknown action") {
        return anyhow::anyhow!(
            "{msg}\n\nHint: drag_and_drop needs bridge support for a 'drag' action (extension 1.6.0+). Run action='status' to confirm, then action='setup' to update; until then, fall back to eval with manual dragstart/dragover/drop DispatchEvent sequences."
        );
    }
    // The extension rejects an `uploadFile` with no inline file specs, which is
    // the signature of a payload that never carried the bytes. Name the
    // requirement instead of leaving the agent to re-read the bridge source.
    if action == "upload" && lower.contains("requires file or files") {
        return anyhow::anyhow!(
            "{msg}\n\nHint: the bridge expects the file's bytes inline as 'files: [{{name, type, data}}]' with base64 data (it cannot read the agent's filesystem). Alphacode now sends that automatically; if you reached this via action='provider_command', pass 'files' yourself rather than a filesystem path."
        );
    }
    if action == "upload" && lower.contains("no file input") {
        return anyhow::anyhow!(
            "{msg}\n\nHint: the page has no usable <input type=\"file\"> (it may be hidden, disabled, or inside a frame). Run action='interactables' to find a file input, pass its 'selector', and target the right frame via action='list_frames' + frame_id."
        );
    }
    err
}

fn bridge_is_evaluate(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("evaluate error")
        || lower.contains("action 'evaluate' failed")
        || lower.contains("firefox script")
}

/// The classification view of an eval script: the source with leading
/// whitespace and comments skipped.
///
/// Classification ("is this a statement or an expression?") used to look
/// at the first character of the raw script, so a script that opens with
/// a comment — `// fetch the rows\nrows.length` — classified as a
/// *statement* (the `/`), was wrapped verbatim, and its value was silently
/// discarded: the caller got `undefined` for a perfectly good expression.
/// A leading regex literal hit the same path. The body that ships is still
/// built from the original source; only the classification reads the view.
fn skip_leading_js_comments(source: &str) -> &str {
    let mut rest = source.trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("//") {
            rest = match after.split_once('\n') {
                Some((_, tail)) => tail.trim_start(),
                None => "",
            };
        } else if let Some(after) = rest.strip_prefix("/*") {
            match after.split_once("*/") {
                Some((_, tail)) => rest = tail.trim_start(),
                // Unterminated block comment: nothing classifiable follows.
                // The pre-flight balance check reports the real problem.
                None => return "",
            }
        } else {
            return rest;
        }
    }
}

/// Convert the public eval forms (`expr`, `return expr`, and top-level
/// `await`) into one expression that older bridge builds can evaluate too.
///
/// Firefox bridge 1.4.1 called raw `eval(code)`, where `return 1` and
/// top-level `await` are syntax errors. The returned async IIFE is an
/// expression, so old bridges can `await` it while current bridges still
/// receive the user's original semantics inside the function body.
fn bridge_compatible_eval_script(script: &str) -> String {
    let trimmed = script.trim();
    let source = if trimmed
        .get(.."javascript:".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("javascript:"))
    {
        trimmed.get("javascript:".len()..).unwrap_or(trimmed)
    } else {
        trimmed
    }
    .trim();
    let view = skip_leading_js_comments(source);
    let starts_with_keyword = |keyword: &str| {
        view.strip_prefix(keyword).is_some_and(|rest| {
            rest.chars()
                .next()
                .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '$')
        })
    };
    const STATEMENT_KEYWORDS: &[&str] = &[
        "return", "await", "let", "const", "var", "if", "for", "while", "function", "class",
        "throw", "switch", "try", "do",
    ];
    let starts_with_statement = STATEMENT_KEYWORDS
        .iter()
        .any(|keyword| starts_with_keyword(keyword))
        || matches!(view.chars().next(), Some('{' | ';'))
        || view.starts_with("\"use strict\"")
        || view.starts_with("'use strict'");
    let body = if let Some(awaited) = bare_await_expression(view) {
        // A bare `await expr` is a *statement*, so its value was discarded and
        // the caller got `null` back from every
        // "await fetch(u).then(r => r.text())" style script. Returning the
        // awaited expression makes the obvious form behave as it reads.
        format!("return (await ({awaited}));")
    } else if starts_with_statement {
        source.to_string()
    } else {
        format!("return (\n{source}\n);")
    };
    format!("(async () => {{\n{body}\n}})()")
}

/// The operand of a script that is exactly `await <expression>`.
///
/// Returns `None` for anything more involved (`await x; return y`,
/// `const a = await x`), which stays on the statement path because there the
/// author is explicitly controlling what gets returned.
fn bare_await_expression(source: &str) -> Option<&str> {
    let rest = source.strip_prefix("await")?;
    // `await` must be a whole word, not the prefix of an identifier.
    if rest
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
    {
        return None;
    }
    let rest = rest.trim();
    if rest.is_empty() || rest.contains(';') {
        return None;
    }
    Some(rest)
}

/// Pre-flight delimiter/string sanity check for eval scripts.
///
/// The bridge wraps the script and ships it to Firefox; a mangled script
/// (a dropped parenthesis, an unterminated string) came back as a generic
/// "script evaluation failed" that conflated syntax with page
/// permissions, costing a full round-trip and a guessing game. This
/// scanner catches *definite* problems locally: an unbalanced or
/// mismatched delimiter, an unterminated string/template/regex/comment.
/// It is deliberately conservative — anything ambiguous scans clean and
/// Firefox remains the authority — so a clean result never blocks a valid
/// script. Returns a description of the first definite problem.
fn eval_script_balance_error(script: &str) -> Option<String> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Code,
        LineComment,
        BlockComment,
        SingleQuote,
        DoubleQuote,
        Template,
        Regex,
        RegexClass,
    }
    struct Open {
        ch: char,
        at: usize,
        template_expr: bool,
        control_head: bool,
    }
    const CONTROL_HEADS: &[&str] = &["if", "for", "while", "with", "catch", "switch"];
    const REGEX_PREFIX_KEYWORDS: &[&str] = &[
        "return",
        "typeof",
        "instanceof",
        "in",
        "of",
        "new",
        "delete",
        "void",
        "do",
        "else",
        "case",
        "yield",
        "await",
        "throw",
    ];

    let chars: Vec<(usize, char)> = script.char_indices().collect();
    let mut stack: Vec<Open> = Vec::new();
    let mut state = State::Code;
    let mut state_start = 0usize;
    let mut class_fresh = false;
    // Previous significant token, for the regex-vs-division call.
    let mut last_word = String::new();
    let mut word_buf = String::new();
    let mut last_char: Option<char> = None;
    let mut last_close_was_control = false;

    let mut i = 0usize;
    while i < chars.len() {
        let (at, ch) = chars[i];
        let next = chars.get(i + 1).map(|(_, c)| *c);
        match state {
            State::LineComment => {
                if ch == '\n' {
                    state = State::Code;
                }
            }
            State::BlockComment => {
                if ch == '*' && next == Some('/') {
                    state = State::Code;
                    i += 1;
                }
            }
            State::SingleQuote | State::DoubleQuote => {
                let quote = if state == State::SingleQuote {
                    '\''
                } else {
                    '"'
                };
                if ch == '\\' {
                    i += 1;
                } else if ch == quote {
                    state = State::Code;
                    last_char = Some('x');
                    last_word.clear();
                } else if ch == '\n' {
                    return Some(format!(
                        "unterminated string literal starting at character {state_start}"
                    ));
                }
            }
            State::Template => match ch {
                '\\' => i += 1,
                '`' => {
                    state = State::Code;
                    last_char = Some('x');
                    last_word.clear();
                }
                '$' if next == Some('{') => {
                    stack.push(Open {
                        ch: '{',
                        at,
                        template_expr: true,
                        control_head: false,
                    });
                    state = State::Code;
                    i += 1;
                }
                _ => {}
            },
            State::Regex => match ch {
                '\\' => i += 1,
                '[' => {
                    state = State::RegexClass;
                    class_fresh = true;
                }
                '/' => {
                    state = State::Code;
                    last_char = Some('x');
                    last_word.clear();
                }
                '\n' => {
                    return Some(format!(
                        "unterminated regular expression starting at character {state_start}"
                    ));
                }
                _ => {}
            },
            State::RegexClass => match ch {
                '\\' => {
                    i += 1;
                    class_fresh = false;
                }
                ']' if !class_fresh => state = State::Regex,
                '\n' => {
                    return Some(format!(
                        "unterminated regular expression starting at character {state_start}"
                    ));
                }
                _ => class_fresh = false,
            },
            State::Code => {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
                    word_buf.push(ch);
                    i += 1;
                    continue;
                }
                if !word_buf.is_empty() {
                    last_word = std::mem::take(&mut word_buf);
                    last_char = Some('x');
                    last_close_was_control = false;
                }
                match ch {
                    '/' if next == Some('/') => {
                        state = State::LineComment;
                        i += 1;
                    }
                    '/' if next == Some('*') => {
                        state = State::BlockComment;
                        state_start = at;
                        i += 1;
                    }
                    '/' => {
                        let regex_allowed = match last_char {
                            None => true,
                            Some(')') => last_close_was_control,
                            Some('x') => REGEX_PREFIX_KEYWORDS.contains(&last_word.as_str()),
                            Some(c) => "(,=:[!&|?;{}+-*%<>~^".contains(c),
                        };
                        if regex_allowed {
                            state = State::Regex;
                            state_start = at;
                        } else {
                            last_char = Some('/');
                        }
                    }
                    '\'' => {
                        state = State::SingleQuote;
                        state_start = at;
                    }
                    '"' => {
                        state = State::DoubleQuote;
                        state_start = at;
                    }
                    '`' => {
                        state = State::Template;
                        state_start = at;
                    }
                    '(' | '[' | '{' => {
                        stack.push(Open {
                            ch,
                            at,
                            template_expr: false,
                            control_head: ch == '(' && CONTROL_HEADS.contains(&last_word.as_str()),
                        });
                        last_char = Some(ch);
                        last_close_was_control = false;
                    }
                    ')' | ']' | '}' => {
                        let want = match ch {
                            ')' => '(',
                            ']' => '[',
                            _ => '{',
                        };
                        match stack.pop() {
                            None => {
                                return Some(format!(
                                    "unexpected '{ch}' at character {at} with nothing open to close"
                                ));
                            }
                            Some(open) if open.ch != want => {
                                return Some(format!(
                                    "'{ch}' at character {at} closes the '{}' opened at character {}",
                                    open.ch, open.at
                                ));
                            }
                            Some(open) => {
                                if open.template_expr {
                                    state = State::Template;
                                }
                                last_close_was_control = open.control_head;
                                last_char = Some(ch);
                            }
                        }
                    }
                    c if c.is_whitespace() => {}
                    c => {
                        last_char = Some(c);
                        last_close_was_control = false;
                    }
                }
            }
        }
        i += 1;
    }
    match state {
        State::SingleQuote | State::DoubleQuote => {
            return Some(format!(
                "unterminated string literal starting at character {state_start}"
            ));
        }
        State::Template => {
            return Some(format!(
                "unterminated template literal starting at character {state_start}"
            ));
        }
        State::Regex | State::RegexClass => {
            return Some(format!(
                "unterminated regular expression starting at character {state_start}"
            ));
        }
        State::BlockComment => {
            return Some(format!(
                "unterminated block comment starting at character {state_start}"
            ));
        }
        _ => {}
    }
    if let Some(open) = stack.last() {
        return Some(format!(
            "unclosed '{}' opened at character {} (end of script reached)",
            open.ch, open.at
        ));
    }
    None
}

/// Which bridge action backs a given logical action.
///
/// See the bridge contract table at the top of this file: the wire names are
/// not all derivable from the camelCase convention, and a wrong one fails as
/// "Unknown action" at runtime.
fn bridge_action_for(action: &str, input: &BrowserInput) -> Result<Cow<'static, str>> {
    let mapped = match action {
        "list_tabs" => "listTabs",
        "new_tab" => "newSession",
        "select_tab" => "setActiveTab",
        "get_active_tab" => "getActiveTab",
        "list_frames" => "listFrames",
        "open" => "navigate",
        "reload" => "reload",
        "go_back" => "back",
        "go_forward" => "forward",
        "close_tab" => "closeTab",
        "snapshot" => "getContent",
        // Explicit text_dump reads innerText through isolated-world
        // evaluate directly (see `bridge_request`), not through the
        // bridge's own text extraction.
        "get_content" if explicit_text_dump(input) => "evaluate",
        "get_content" => "getContent",
        "interactables" => "getInteractables",
        "click" => "click",
        "hover" => "hover",
        "type" => "type",
        "fill_form" => "fillForm",
        "select" => "fillForm",
        "drag_and_drop" => "drag",
        "wait" => wait_bridge_action(input),
        "screenshot" => "screenshot",
        "eval" => "evaluate",
        // Session fetch is an isolated-world evaluate with a generated,
        // correct fetch script (cookies included) — no raw eval needed.
        "fetch" => "evaluate",
        "scroll" => "scroll",
        "upload" => "uploadFile",
        "press" => "press",
        "get_cookies" => "listCookies",
        "set_cookies" => "setCookie",
        "delete_cookie" => "removeCookie",
        "list_cookies" => "evaluate",
        // Executed as a getTab + reload + probe sequence in
        // `execute_firefox_action`; `reload` is the wire action that
        // reattaches the tab session.
        "force_recover" => "reload",
        "network_log" => "getNetworkLog",
        // The caller names the wire action verbatim, so this one is owned
        // rather than borrowed from the static table above.
        "provider_command" => {
            return input
                .provider_action
                .clone()
                .map(Cow::Owned)
                .ok_or_else(|| {
                    anyhow::anyhow!("provider_action is required when action='provider_command'")
                });
        }
        other => anyhow::bail!(unsupported_action_message(other)),
    };
    Ok(Cow::Borrowed(mapped))
}

/// `wait` has to pick between two different extension actions.
///
/// `waitFor` waits for a *target* (selector/text/url/title/...) and, with no
/// target, falls through to a `document.readyState` check that is normally
/// already true. A quiet-period wait — what `position: 'dom-stable'` and the
/// `network-idle` approximation mean — is a separate action,
/// `waitForStable`. Sending `domStable`/`networkIdle` to `waitFor` (as this
/// used to) matched nothing in the extension and silently degraded to the
/// readyState check.
///
/// An unqualified `wait` (no selector/text/contains/position and no explicit
/// delay) means "wait for the page to settle", so it resolves to `dom-stable`
/// rather than failing. The params builder below uses this same helper, because
/// the bridge action and its parameters are read separately and a mismatch
/// silently degrades back to the readyState check.
fn effective_wait_position(input: &BrowserInput) -> Option<&str> {
    if let Some(position) = input.position.as_deref() {
        return Some(position);
    }
    let action = input.action.trim().to_ascii_lowercase();
    match action.as_str() {
        "wait_for_network_idle" | "wait_for_networkidle" => Some("network-idle"),
        "wait_for_load"
        | "waitforload"
        | "wait_for_navigation"
        | "waitfornavigation"
        | "wait_for_page_load"
        | "wait_until_loaded"
        | "wait_for_ready"
        | "wait_for_dom" => Some("dom-stable"),
        _ => {
            let has_target =
                input.selector.is_some() || input.text.is_some() || input.contains.is_some();
            if !has_target && input.timeout_ms.is_none() {
                Some("dom-stable")
            } else {
                None
            }
        }
    }
}

fn wait_bridge_action(input: &BrowserInput) -> &'static str {
    match effective_wait_position(input) {
        Some("dom-stable") | Some("network-idle") => "waitForStable",
        _ => "waitFor",
    }
}

fn unsupported_action_message(action: &str) -> String {
    // A bare "valid actions:" dump forces the model to diff the whole list by
    // hand. Naming the near-misses gets the intended action accepted on the
    // next turn instead of another wrong guess.
    let mut message = format!("Unsupported browser action: '{action}'.");
    let lower = action.to_ascii_lowercase();
    let canonical = normalize_action(&lower);
    let suggestions = if KNOWN_ACTIONS.contains(&canonical) {
        vec![format!("'{canonical}'")]
    } else {
        super::Registry::closest_tool_names(action, KNOWN_ACTIONS)
            .into_iter()
            .map(|name| format!("'{name}'"))
            .collect()
    };
    if !suggestions.is_empty() {
        message.push_str(&format!(" Did you mean {}?", suggestions.join(", ")));
    }
    message.push_str(" Valid actions: ");
    message.push_str(&KNOWN_ACTIONS.join(", "));
    message.push('.');
    message
}

fn validate_navigation_url(url: &str) -> Result<()> {
    if url.eq_ignore_ascii_case("about:blank") {
        return Ok(());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| {
        anyhow::anyhow!("Browser navigation requires an absolute URL. Include the scheme, or use the current tab's URL to resolve a relative path.")
    })?;
    match parsed.scheme() {
        "http" | "https" => {
            anyhow::ensure!(
                parsed.host_str().is_some()
                    && parsed.username().is_empty()
                    && parsed.password().is_none(),
                "Browser navigation requires a web URL with a host and without embedded credentials."
            );
        }
        "file" => {}
        _ => anyhow::bail!("Browser navigation supports only http, https, and file URLs."),
    }
    Ok(())
}

fn bridge_request(action: &str, input: &BrowserInput) -> Result<(String, Value, String)> {
    let bridge_action = bridge_action_for(action, input)?.into_owned();

    let mut params = Map::new();
    apply_common_targeting(&mut params, input);
    if matches!(action, "click" | "hover" | "type")
        && let Some(index) = input.index
        && (index < 0 || input.selector.is_none())
    {
        anyhow::bail!(
            "{action}: index requires a CSS selector and a non-negative match number. Copy the selector from interactables."
        );
    }

    match action {
        "new_tab" => {
            if let Some(url) = &input.url {
                validate_navigation_url(url)?;
                params.insert("url".into(), json!(url));
            }
            params.insert("focus".into(), json!(input.focus.unwrap_or(false)));
            params.insert("wait".into(), json!(input.wait.unwrap_or(true)));
            params.insert(
                "timeoutMs".into(),
                json!(
                    input
                        .timeout_ms
                        .unwrap_or(DEFAULT_PAGE_WAIT_TIMEOUT_MS)
                        .min(MAX_PAGE_WAIT_TIMEOUT_MS)
                ),
            );
        }
        "select_tab" => {
            let tab_id = input
                .tab_id
                .ok_or_else(|| anyhow::anyhow!("tab_id is required for select_tab"))?;
            params.insert("tabId".into(), json!(tab_id));
            // Bug fix #13: the bridge raises the tab in front of the user
            // unless focus is explicitly false. Selecting a tab is the agent
            // claiming a target for its own work — it must not steal the
            // foreground by default.
            params.insert("focus".into(), json!(input.focus.unwrap_or(false)));
        }
        "close_tab" => {
            // tab_id optional: bridge should default to the active tab if
            // omitted, consistent with how other actions default targeting.
        }
        "open" => {
            let url = input
                .url
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("url is required for open"))?;
            validate_navigation_url(url)?;
            params.insert("url".into(), json!(url));
            params.insert("wait".into(), json!(input.wait.unwrap_or(true)));
            // The executor resolves the working tab before issuing navigate.
            let explicit_target = params.contains_key("tabId");
            params.insert(
                "newTab".into(),
                json!(match input.new_tab {
                    Some(value) => value,
                    None => !explicit_target,
                }),
            );
            if let Some(timeout_ms) = input.timeout_ms {
                params.insert(
                    "timeoutMs".into(),
                    json!(timeout_ms.clamp(1_000, MAX_PAGE_WAIT_TIMEOUT_MS)),
                );
            }
            if let Some(focus) = input.focus {
                params.insert("focus".into(), json!(focus));
            }
            // `navigate` otherwise ships a full annotated content dump back
            // with the navigation result, which landed in both the rendered
            // text and the tool metadata on every single `open`. Navigation
            // should not cost a whole page of context; `snapshot` /
            // `get_content` exist for that.
            params.insert("returnContent".into(), json!(false));
        }
        "reload" | "go_back" | "go_forward" => {
            params.insert(
                "timeoutMs".into(),
                json!(
                    input
                        .timeout_ms
                        .unwrap_or(DEFAULT_PAGE_WAIT_TIMEOUT_MS)
                        .min(MAX_PAGE_WAIT_TIMEOUT_MS)
                ),
            );
            params.insert("wait".into(), json!(input.wait.unwrap_or(true)));
        }
        "snapshot" => {
            params.insert("format".into(), json!("annotated"));
            let max_length = content_limit(input);
            params.insert("maxChars".into(), json!(max_length));
            params.insert("textMaxChars".into(), json!(max_length));
            params.insert(
                "timeoutMs".into(),
                json!(input.timeout_ms.unwrap_or(45_000).clamp(1_000, 120_000)),
            );
        }
        "get_content" if explicit_text_dump(input) => {
            // Explicit text_dump goes straight to the isolated-world
            // innerText evaluate — the same path as the automatic
            // fallback — instead of the bridge's own text extraction,
            // whose output carries script/style noise on exactly the
            // API/error/challenge pages text_dump exists for. Only tab /
            // frame targeting carries over; selector/text/coordinate keys
            // mean nothing to evaluate.
            params.retain(|key, _| matches!(key.as_str(), "tabId" | "frameId" | "allFrames"));
            params.insert(
                "script".into(),
                json!(bridge_compatible_eval_script(&text_dump_script(
                    content_limit(input)
                ))),
            );
            params.insert("pageWorld".into(), json!(false));
            params.insert(
                "timeoutMs".into(),
                json!(input.timeout_ms.unwrap_or(30_000).clamp(1_000, 120_000)),
            );
        }
        "get_content" => {
            let requested = requested_content_format(input);
            // The `html` action alias (no explicit `format`) routes through
            // the same bounded document extraction as text/markdown, so
            // callers who ask for html get the head/script/styles stripped
            // and the readable body rather than a raw document head. An
            // explicit `format=html` stays a raw passthrough at the cap.
            let bounded = matches!(requested, "text" | "markdown" | "md" | "textFast")
                || (input.format.is_none() && requested == "html");
            let format = match requested {
                "annotated" => "annotated",
                // Text is extracted in Rust from the raw document: the content
                // script's own text is CSS-dominated on script-heavy pages.
                // `textFast` is a legacy spelling of the same request; it
                // must take the same path, not the bridge's noisy text.
                "text" | "markdown" | "md" | "textFast" | "html" => "html",
                "title" => "text",
                other => anyhow::bail!(
                    "Unsupported get_content format '{other}'. Use annotated, text, markdown, html, title, or text_dump."
                ),
            };
            params.insert("format".into(), json!(format));
            // The content script clamps with `maxChars` (and `textMaxChars`
            // for annotated output). Always send a bounded default; plain text
            // and annotated DOM dumps used to be unbounded.
            //
            // For text/markdown the bridge returns the raw document and
            // extraction happens here, so clamping the *document* at the
            // caller's limit would spend the whole budget on head/script/
            // style markup and truncate away the readable body before it
            // is ever extracted. Ask for a bounded multiple of the limit
            // instead; the extracted result is capped back to the limit
            // locally (`cap_browser_page_content`).
            let max_length = if requested == "title" {
                1000
            } else {
                content_limit(input)
            };
            let bridge_cap = if bounded {
                html_extraction_bridge_cap(max_length)
            } else {
                max_length
            };
            params.insert("maxChars".into(), json!(bridge_cap));
            params.insert(
                "timeoutMs".into(),
                json!(input.timeout_ms.unwrap_or(45_000).clamp(1_000, 120_000)),
            );
            if format == "annotated" {
                params.insert("textMaxChars".into(), json!(max_length));
            }
        }
        "interactables" => {
            // The bridge filters on `text`, and `contains` is documented as the
            // alias for text-matching. Without this, `contains` was silently
            // dropped and `interactables` returned all 250 elements instead of
            // the handful matching the query — which is exactly what an agent
            // uses this action for, so it then had to pick a selector blind.
            if input.text.is_none()
                && let Some(contains) = &input.contains
            {
                params.insert("text".into(), json!(contains));
            }
        }
        "click" => {
            if input.selector.is_none()
                && input.text.is_none()
                && input.contains.is_none()
                && !matches!((input.x, input.y), (Some(_), Some(_)))
            {
                anyhow::bail!(
                    "click requires one of: selector, text, contains, \
                     or both x and y coordinates"
                );
            }
            // `contains` acts as a text match in the bridge; `text` wins if
            // both are given (documented in the schema description).
            if input.text.is_none()
                && let Some(contains) = &input.contains
            {
                params.insert("text".into(), json!(contains));
            }
        }
        "hover" => {
            if input.selector.is_none()
                && input.text.is_none()
                && input.contains.is_none()
                && !matches!((input.x, input.y), (Some(_), Some(_)))
            {
                anyhow::bail!("hover requires selector, text, or both x and y coordinates");
            }
            if input.text.is_none()
                && let Some(contains) = &input.contains
            {
                params.insert("text".into(), json!(contains));
            }
        }
        "drag_and_drop" => {
            let source = input.selector.as_deref().ok_or_else(|| {
                anyhow::anyhow!("drag_and_drop requires 'selector' as the drag source")
            })?;
            let target = input.target_selector.as_deref().ok_or_else(|| {
                anyhow::anyhow!("drag_and_drop requires 'target_selector' as the drop target")
            })?;
            // The extension's `drag` handler reads `source`/`target` (each a
            // selector string or element descriptor), not sourceSelector/.
            params.insert("source".into(), json!(source));
            params.insert("target".into(), json!(target));
        }
        "type" => {
            let text = input
                .text
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("text is required for type"))?;
            if input.selector.is_none() && !matches!((input.x, input.y), (Some(_), Some(_))) {
                anyhow::bail!("type requires a selector or both x and y coordinates");
            }
            if input.submit == Some(true)
                && input.all_frames == Some(true)
                && input.frame_id.is_none()
            {
                anyhow::bail!(
                    "type with submit requires a single frame. Pass frame_id or omit all_frames."
                );
            }
            // The bridge uses text for both input and target lookup. Keep
            // typed text out of the locator and pass the value separately.
            params.remove("text");
            params.insert("value".into(), json!(text));
            if let Some(clear) = input.clear {
                params.insert("clear".into(), json!(clear));
            }
            // `submit` is deliberately NOT forwarded here: the content
            // script's `typeInto` never reads it, so it was a silent no-op and
            // the agent believed the form had gone out. `execute_firefox_action`
            // issues a real Enter press once the text lands.
        }
        "fill_form" => {
            let fields = input
                .fields
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("fields are required for fill_form"))?;
            if fields.is_empty() {
                anyhow::bail!("fill_form requires at least one entry in 'fields'");
            }
            params.insert(
                "fields".into(),
                Value::Array(fields.iter().map(field_to_json).collect()),
            );
            // Unlike `type`, `fillForm` *does* honor a top-level `submit`
            // (it resolves a submit button and calls `form.requestSubmit()`).
            if let Some(submit) = input.submit {
                params.insert("submit".into(), json!(submit));
            }
        }
        "select" => {
            let selector = input
                .selector
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("selector is required for select"))?;
            // Bug fix #2: support multi-select via `values`. Single-value
            // path (`text` or `value`) is kept for backward compatibility.
            if let Some(values) = &input.values {
                if values.is_empty() {
                    anyhow::bail!("select: 'values' was provided but is empty");
                }
                params.insert(
                    "fields".into(),
                    json!([{ "selector": selector, "values": values }]),
                );
            } else {
                let value = input
                    .text
                    .as_deref()
                    .or(input.value.as_deref())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "select requires the option value in 'text', 'value', or (for multi-select) 'values'"
                        )
                    })?;
                params.insert(
                    "fields".into(),
                    json!([{ "selector": selector, "value": value }]),
                );
            }
        }
        "wait" => {
            let requested_action = input.action.trim().to_ascii_lowercase();
            if matches!(
                requested_action.as_str(),
                "wait_for_selector" | "waitforselector"
            ) && input.selector.is_none()
            {
                anyhow::bail!("wait_for_selector requires a selector");
            }
            if matches!(
                requested_action.as_str(),
                "wait_for_timeout" | "waitfortimeout" | "sleep"
            ) && input.timeout_ms.is_none()
            {
                anyhow::bail!("wait_for_timeout requires timeout_ms");
            }
            // A `wait` with no target used to be a hard error, which cost a whole
            // turn: the model asked to wait for a load, was told the arguments
            // were wrong, and had to guess a spelling. Waiting for the document
            // to settle is the only sensible reading of an unqualified "wait",
            // and it is strictly safer than failing — the caller's intent
            // (proceed once the page is usable) is satisfied instead of denied.
            // An explicit target still takes precedence.
            // Default the mode through the same helper the bridge action uses,
            // so the two can never disagree.
            if input.position.is_none()
                && let Some(position) = effective_wait_position(input)
            {
                params.insert("position".into(), json!(position));
            }
            // Reject an unknown position up front: the bridge action is chosen
            // from `position` (see `wait_bridge_action`), so a typo would
            // otherwise silently fall back to a plain `waitFor`.
            if let Some(position) = input.position.as_deref()
                && !matches!(position, "dom-stable" | "network-idle")
                && input.selector.is_none()
                && input.text.is_none()
                && input.contains.is_none()
            {
                anyhow::bail!(
                    "wait position '{position}' is invalid here; use 'dom-stable' or 'network-idle', or wait on a selector/text"
                );
            }
            // The extension reads `timeoutMs`/`intervalMs`, not `timeout`.
            // It is the same key for `waitFor` and `waitForStable`.
            if let Some(timeout_ms) = input.timeout_ms {
                params.insert("timeoutMs".into(), json!(timeout_ms));
            }
            // The extension matches `text`, not `contains`.
            if input.text.is_none()
                && let Some(contains) = &input.contains
            {
                params.insert("text".into(), json!(contains));
            }
            // Nothing left to insert for the quiet-period modes: the action
            // itself (`waitForStable`, not `waitFor`) is what carries them.
            // Tool::execute handles a bare delay locally.
        }
        "screenshot" => {}
        "fetch" => {
            // First-class session-bound fetch: isolated-world evaluate
            // with a generated script, so the tab's cookies ride along
            // and the model never hand-writes promise chains. This is
            // the path when the session lives in the browser and
            // httpflow (no browser cookies) gets a different answer.
            let url = input
                .url
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("url is required for fetch, e.g. {{\"action\":\"fetch\",\"url\":\"https://host/api\"}}"))?;
            let method = input
                .method
                .as_deref()
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let headers = input.headers.clone().unwrap_or_else(|| json!({}));
            let body = input.body.clone();
            let script = format!(
                "const r = await fetch(new URL({}, location.href).href, {{method: {}, headers: {}, body: {}, credentials: 'include'}}); const t = await r.text(); const h = {{}}; r.headers.forEach((v, k) => {{ h[k] = v; }}); return {{status: r.status, url: r.url, headers: h, body: t.slice(0, 200000), truncated: t.length > 200000}};",
                serde_json::to_string(url).unwrap_or_else(|_| "\"\"".into()),
                serde_json::to_string(&method).unwrap_or_else(|_| "\"GET\"".into()),
                serde_json::to_string(&headers).unwrap_or_else(|_| "{}".into()),
                match &body {
                    Some(body) =>
                        serde_json::to_string(body).unwrap_or_else(|_| "undefined".into()),
                    None => "undefined".to_string(),
                },
            );
            params.insert(
                "script".into(),
                json!(bridge_compatible_eval_script(&script)),
            );
            params.insert("pageWorld".into(), json!(false));
            params.insert(
                "timeoutMs".into(),
                json!(input.timeout_ms.unwrap_or(30_000).clamp(100, 120_000)),
            );
        }
        "eval" => {
            let script = input
                .script
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("script is required for eval"))?;
            if script.trim().is_empty() {
                anyhow::bail!("eval requires a non-empty script");
            }
            // Pre-flight: a definitely-broken script (unbalanced delimiter,
            // unterminated string) fails here with the exact problem and
            // position instead of after a bridge round-trip as a generic
            // "script evaluation failed" that blames page permissions.
            if let Some(problem) = eval_script_balance_error(script) {
                anyhow::bail!(
                    "[eval-error: syntax] the script was not sent to Firefox: {problem}. \
                     This is a syntax error in the script itself. \
                     Fix the script and re-issue the eval."
                );
            }
            // The wrapped form is checked too, and the two failures are
            // tagged differently on purpose: a script can be perfectly
            // valid while the bridge-compatible wrapping breaks it (a
            // trailing line comment inside a bare-await expression eats
            // the wrapper's closing parens). Six consecutive field
            // failures read identically ("missing ) in parenthetical")
            // because nothing separated "your JS is wrong" from "the
            // wrapping/parser rejected valid JS" — the tags now do.
            let wrapped = bridge_compatible_eval_script(script);
            if let Some(problem) = eval_script_balance_error(&wrapped) {
                anyhow::bail!(
                    "[eval-error: bridge] the script was not sent to Firefox: the script itself \
                     is balanced, but the bridge-wrapped form is not ({problem}). This is a \
                     wrapping/parser limit, not a syntax error in your script — simplify it \
                     (move a trailing comment out of the expression, split it into smaller \
                     steps) and re-issue the eval."
                );
            }
            params.insert("script".into(), json!(wrapped));
            if let Some(page_world) = input.page_world {
                params.insert("pageWorld".into(), json!(page_world));
            }
            // Default 30s (was 10s) to avoid premature extension-side timeouts on
            // slower pages while still bounding runaway scripts.
            params.insert(
                "timeoutMs".into(),
                json!(input.timeout_ms.unwrap_or(30_000).clamp(100, 120_000)),
            );
        }
        "scroll" => {
            if let Some(x) = input.x {
                params.insert("x".into(), json!(x));
            }
            if let Some(y) = input.y {
                params.insert("y".into(), json!(y));
            }
            if let Some(position) = &input.position {
                params.insert("position".into(), json!(position));
            }
            if let Some(behavior) = &input.behavior {
                params.insert("behavior".into(), json!(behavior));
            }
            if let Some(scroll_to) = &input.scroll_to {
                let mut target = Map::new();
                if let Some(x) = scroll_to.x {
                    target.insert("x".into(), json!(x));
                }
                if let Some(y) = scroll_to.y {
                    target.insert("y".into(), json!(y));
                }
                params.insert("scrollTo".into(), Value::Object(target));
            }
            if !params.contains_key("x")
                && !params.contains_key("y")
                && !params.contains_key("selector")
                && !params.contains_key("position")
                && !params.contains_key("scrollTo")
            {
                anyhow::bail!("scroll requires x/y, selector, position, or scroll_to");
            }
        }
        "upload" => {
            // Validation only. The real payload is built in
            // `execute_firefox_action` (`upload_params`), because
            // `uploadFile` needs the file's bytes inline as base64 and this
            // function is pure.
            input
                .path
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("path is required for upload"))?;
        }
        "press" => {
            // The extension has a real `press` action that mutates the value
            // through the *prototype* value setter (so React-controlled inputs
            // actually see it) and implements Tab/Escape/Enter/Space
            // semantics. It previously went to `evaluate` with a hand-rolled
            // script that assigned `el.value` directly — invisible to React,
            // and unable to move focus or close a dialog.
            let key = input
                .key
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("key is required for press"))?;
            if key.is_empty() {
                anyhow::bail!("press requires a non-empty key");
            }
            params.insert("key".into(), json!(key));
            // `submit: true` makes the extension call `form.requestSubmit()`
            // for Enter (and to activate a focused submit button).
            if let Some(submit) = input.submit {
                params.insert("submit".into(), json!(submit));
            }
        }
        "get_cookies" => {
            // cookieAction/listCookies reads {url, domain, name, storeId}.
            if let Some(url) = &input.url {
                validate_navigation_url(url)?;
                params.insert("url".into(), json!(url));
            }
            if let Some(domain) = &input.cookie_domain {
                params.insert("domain".into(), json!(domain));
            }
            if let Some(name) = &input.cookie_name {
                params.insert("name".into(), json!(name));
            }
        }
        "set_cookies" => {
            // Validation only here: the wire has no batch set, so
            // `execute_firefox_action` fans out to one `setCookie` call per
            // cookie via `set_cookie_params`.
            let cookies = input.cookies.as_ref().ok_or_else(|| {
                anyhow::anyhow!("set_cookies requires 'cookies' (array of {{name, value, ...}})")
            })?;
            if cookies.is_empty() {
                anyhow::bail!("set_cookies: 'cookies' was provided but is empty");
            }
            anyhow::ensure!(
                cookies.len() <= MAX_BROWSER_COOKIE_BATCH,
                "set_cookies accepts at most {MAX_BROWSER_COOKIE_BATCH} cookies per call; received {}.",
                cookies.len()
            );
        }
        "delete_cookie" => {
            let name = input
                .cookie_name
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("delete_cookie requires 'cookie_name'"))?;
            params.insert("name".into(), json!(name));
            // cookieAction/removeCookie forwards to browser.cookies.remove,
            // which requires a URL (matched against the cookie's domain+path).
            let url = cookie_action_url(input.url.as_deref(), input.cookie_domain.as_deref(), input.cookie_path.as_deref()).ok_or_else(|| {
                anyhow::anyhow!(
                    "delete_cookie requires 'url' or 'cookie_domain' so the bridge can address the cookie"
                )
            })?;
            validate_navigation_url(&url)?;
            params.insert("url".into(), json!(url));
        }
        "list_cookies" => {
            // Legacy path, kept for backward compatibility: emulated via
            // eval of document.cookie. Cannot see HttpOnly cookies — that's
            // why get_cookies (real bridge call) is now the recommended
            // action; see schema description. Parsed into a structured
            // {cookies: [...], raw} shape rather than the bare string so
            // format_cookie_string_result can render it as one line per
            // cookie like the real get_cookies path does.
            let script = "return (() => { const raw = document.cookie || ''; const cookies = raw.split(';').map(s => s.trim()).filter(Boolean).map(pair => { const idx = pair.indexOf('='); return idx === -1 ? { name: pair, value: '' } : { name: pair.slice(0, idx), value: pair.slice(idx + 1) }; }); return { cookies, raw }; })()";
            params.insert(
                "script".into(),
                json!(bridge_compatible_eval_script(script)),
            );
        }
        "force_recover" => {
            params.insert(
                "timeoutMs".into(),
                json!(
                    input
                        .timeout_ms
                        .unwrap_or(DEFAULT_PAGE_WAIT_TIMEOUT_MS)
                        .clamp(1_000, MAX_PAGE_WAIT_TIMEOUT_MS)
                ),
            );
            params.insert("wait".into(), json!(true));
        }
        "network_log" => {
            // The bridge buffers method/status/url per request; it does
            // not capture headers (its webRequest listeners are registered
            // without header access), so there is no header parameter to
            // forward. `url` narrows by substring, `max_length` caps rows.
            params.insert(
                "limit".into(),
                json!(input.max_length.unwrap_or(50).clamp(1, 200)),
            );
            if let Some(url) = &input.url {
                params.insert("urlIncludes".into(), json!(url));
            }
            if let Some(text) = &input.text {
                params.insert("type".into(), json!(text));
            }
        }
        "provider_command" => {
            if let Some(raw) = &input.params {
                return Ok((bridge_action, raw.clone(), format!("browser {}", action)));
            }
        }
        _ => {}
    }

    Ok((
        bridge_action,
        Value::Object(params),
        format!("browser {}", action),
    ))
}

/// Build the `uploadFile` payload for one local file.
///
/// The extension cannot read the agent's filesystem, so `uploadFile` expects
/// the bytes inline: `files: [{name, type, data}]` where `data` is base64 (an
/// optional `data:<mime>;base64,` prefix is tolerated) and is turned back into
/// a `File` by `base64ToFile`. The `filePath`/`fileName` keys this used to
/// send appear nowhere in the extension, so every upload failed with
/// "uploadFile requires file or files".
async fn upload_params(input: &BrowserInput, ctx: &ToolContext) -> Result<Map<String, Value>> {
    const MAX_UPLOAD_BYTES: u64 = 64 * 1024 * 1024;
    let path = input
        .path
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("path is required for upload"))?;
    let file = ctx.resolve_path_guarded(Path::new(path))?;
    if !file.exists() {
        anyhow::bail!("upload: no such file: {path}");
    }
    if file.is_dir() {
        anyhow::bail!("upload: '{path}' is a directory, not a file");
    }
    let metadata = tokio::fs::metadata(&file)
        .await
        .with_context(|| format!("upload: failed to inspect '{path}'"))?;
    if metadata.len() > MAX_UPLOAD_BYTES {
        anyhow::bail!(
            "upload: '{path}' is {} bytes; browser uploads are limited to {} bytes",
            metadata.len(),
            MAX_UPLOAD_BYTES
        );
    }
    use tokio::io::AsyncReadExt as _;
    let handle = tokio::fs::File::open(&file)
        .await
        .with_context(|| format!("upload: failed to open '{path}'"))?;
    let mut bytes = Vec::with_capacity(metadata.len().min(MAX_UPLOAD_BYTES) as usize + 1);
    handle
        .take(MAX_UPLOAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .with_context(|| format!("upload: failed to read '{path}'"))?;
    if bytes.len() as u64 > MAX_UPLOAD_BYTES {
        anyhow::bail!(
            "upload: '{path}' grew beyond the {} byte limit while being read",
            MAX_UPLOAD_BYTES
        );
    }
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("upload")
        .to_string();
    let mut params = Map::new();
    params.insert(
        "files".into(),
        json!([{
            "name": name,
            "type": media_type_for(path),
            "data": STANDARD.encode(&bytes),
        }]),
    );
    // The extension picks the first visible `input[type=file]` when no
    // selector is given; forward the caller's `selector` (already added by
    // `apply_common_targeting`) so a specific input can be targeted.
    Ok(params)
}

/// Best-effort MIME type from a file extension.
///
/// The extension defaults to `application/octet-stream`, which some upload
/// endpoints reject outright, so the common cases are worth mapping. Anything
/// unrecognized stays `application/octet-stream` rather than guessing wrong.
fn media_type_for(path: &str) -> &'static str {
    let extension = Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

fn field_to_json(field: &BrowserField) -> Value {
    let mut obj = Map::new();
    obj.insert("selector".into(), json!(field.selector));
    if let Some(value) = &field.value {
        obj.insert("value".into(), json!(value));
    }
    if let Some(values) = &field.values {
        obj.insert("values".into(), json!(values));
    }
    if let Some(checked) = field.checked {
        obj.insert("checked".into(), json!(checked));
    }
    Value::Object(obj)
}

/// Build the single-cookie params for one `setCookie` bridge call.
///
/// The extension has no batch endpoint: it reads a flat
/// {url, name, value, domain, path, secure, httpOnly, expirationDate,
/// sameSite, storeId} object per call. `browser.cookies.set` requires a
/// URL, so when the caller only gave a domain we synthesize an `https://`
/// URL from domain+path (a leading `.` is stripped first).
fn set_cookie_params(
    cookie: &CookieInput,
    default_url: Option<&str>,
) -> Result<Map<String, Value>> {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(cookie.name));
    obj.insert("value".into(), json!(cookie.value));
    let url = match default_url {
        Some(explicit) => Some(explicit.to_string()),
        None => match cookie.domain.as_deref() {
            Some(domain) => cookie_action_url(None, Some(domain), cookie.path.as_deref()),
            None => None,
        },
    }
    .ok_or_else(|| {
        anyhow::anyhow!(
            "set_cookies: cookie '{}' needs 'url' or 'domain' so the bridge can address it",
            cookie.name
        )
    })?;
    validate_navigation_url(&url)?;
    obj.insert("url".into(), json!(url));
    if let Some(domain) = &cookie.domain {
        obj.insert("domain".into(), json!(domain));
    }
    if let Some(path) = &cookie.path {
        obj.insert("path".into(), json!(path));
    }
    if let Some(secure) = cookie.secure {
        obj.insert("secure".into(), json!(secure));
    }
    if let Some(http_only) = cookie.http_only {
        obj.insert("httpOnly".into(), json!(http_only));
    }
    if let Some(expires) = cookie.expires {
        obj.insert("expirationDate".into(), json!(expires));
    }
    Ok(obj)
}

/// Resolve the URL cookie actions need: explicit `url` wins, otherwise an
/// `https://` URL synthesized from domain+path (cookies.remove/set match on
/// it). Returns `None` when neither is available.
fn cookie_action_url(
    url: Option<&str>,
    domain: Option<&str>,
    path: Option<&str>,
) -> Option<String> {
    if let Some(url) = url {
        return Some(url.to_string());
    }
    let domain = domain?.trim().trim_start_matches('.');
    if domain.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(domain.len() + 9);
    out.push_str("https://");
    out.push_str(domain);
    match path {
        Some(p) if p.starts_with('/') => out.push_str(p),
        Some(p) if !p.is_empty() => {
            out.push('/');
            out.push_str(p);
        }
        _ => out.push('/'),
    }
    Some(out)
}

fn apply_common_targeting(params: &mut Map<String, Value>, input: &BrowserInput) {
    if let Some(tab_id) = input.tab_id {
        params.insert("tabId".into(), json!(tab_id));
    }
    if let Some(window_id) = input.window_id {
        params.insert("windowId".into(), json!(window_id));
    }
    if let Some(frame_id) = input.frame_id {
        params.insert("frameId".into(), json!(frame_id));
    }
    if let Some(all_frames) = input.all_frames {
        params.insert("allFrames".into(), json!(all_frames));
    }
    if let Some(selector) = &input.selector {
        params.insert("selector".into(), json!(selector));
    }
    if let Some(text) = &input.text {
        params.insert("text".into(), json!(text));
    }
    // click/hover accept x/y coordinates (e.g. from a screenshot), and the
    // bridge resolves them via elementFromPoint. They were previously
    // accepted by validation but silently dropped here, so every
    // coordinate click failed with "Element not found".
    if let Some(x) = input.x {
        params.insert("x".into(), json!(x));
    }
    if let Some(y) = input.y {
        params.insert("y".into(), json!(y));
    }
    // The extension's `resolveElement` reads `index` to pick the nth match and
    // `includeHidden` to stop filtering candidates through `visible()`. Both
    // were accepted by the schema's spirit but had no parameter to carry them,
    // so an element that `interactables` had just listed could not be acted on.
    if let Some(index) = input.index {
        params.insert("index".into(), json!(index));
    }
    if let Some(include_hidden) = input.include_hidden {
        params.insert("includeHidden".into(), json!(include_hidden));
    }
    // Firefox container targeting (pwnfox): scope a tab list to one contextual
    // identity, or create a tab inside it. The extension filters `listTabs` by
    // `cookieStoreId` and honours it on `createTab`.
    if let Some(cookie_store_id) = &input.cookie_store_id {
        params.insert("cookieStoreId".into(), json!(cookie_store_id));
    }
}

/// Match the native bridge's errors for tab resolution, not arbitrary text
/// about tabs returned by a page or from an eval exception.
fn missing_tab_error(message: &str) -> bool {
    let message = message
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let message = message
        .strip_prefix("browser bridge action '")
        .and_then(|details| details.split_once("' failed: "))
        .map_or(message.as_str(), |(_, details)| details);
    let cause = message.strip_prefix("error: ").unwrap_or(message);
    if cause.starts_with("no active tab found")
        || cause == "no active tab is available"
        || matches!(
            cause,
            "tab not found" | "active tab not found" | "tab is closed"
        )
    {
        return true;
    }
    if let Some(id) = cause
        .strip_prefix("invalid tab id:")
        .or_else(|| cause.strip_prefix("invalid tab identifier:"))
        .or_else(|| cause.strip_prefix("no tab with id:"))
        .or_else(|| cause.strip_prefix("tab closed:"))
    {
        return id.trim().trim_end_matches('.').parse::<u64>().is_ok();
    }
    cause
        .strip_prefix("tab ")
        .and_then(|detail| detail.split_once(' '))
        .is_some_and(|(id, detail)| {
            id.parse::<u64>().is_ok()
                && (detail.starts_with("is no longer available (")
                    || matches!(
                        detail.trim_end_matches('.'),
                        "no longer exists" | "does not exist" | "not found" | "is closed"
                    ))
        })
}

/// Extract a Firefox tab id from the shapes returned by bridge versions.
pub(super) fn tab_id_from_value(value: &Value) -> Option<i64> {
    let object = value.as_object()?;
    let direct = ["tabId", "tab_id", "id"]
        .into_iter()
        .find_map(|key| object.get(key))
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
        });
    direct.or_else(|| {
        object
            .get("tab")
            .and_then(Value::as_object)
            .and_then(|tab| {
                ["tabId", "tab_id", "id"]
                    .into_iter()
                    .find_map(|key| tab.get(key))
            })
            .and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
            })
    })
}

/// Ask the bridge for the current tab and add it to a request. A restarted
/// bridge/session can invalidate the caller's old tab id; resolving the active
/// tab once keeps evaluate and other targeted actions usable without retrying
/// arbitrary page mutations.
async fn recover_active_tab(params: &mut Value, ctx: &ToolContext) -> bool {
    let Ok(active) = firefox_run_bridge_command("getActiveTab", json!({}), ctx).await else {
        return false;
    };
    let Some(tab_id) = tab_id_from_value(&active) else {
        return false;
    };
    let Some(object) = params.as_object_mut() else {
        return false;
    };
    object.insert("tabId".to_string(), json!(tab_id));
    true
}

/// True when a get_content/snapshot result carries no usable page text.
///
/// Structured extraction can "succeed" with an empty body on API, error,
/// and challenge documents. That empty success is a failure for the caller:
/// the document's raw text is the evidence, so it triggers the text-dump
/// fallback exactly like a bridge error does.
fn content_is_empty(result: &Value) -> bool {
    let text = ["content", "text", "html", "body"]
        .iter()
        .find_map(|key| result.get(key).and_then(Value::as_str));
    match text {
        Some(text) => text.trim().is_empty(),
        // Frame-array shapes: empty only when every frame is empty.
        None => match result.as_array() {
            Some(frames) => frames.iter().all(content_is_empty),
            None => true,
        },
    }
}

/// True when the caller explicitly asked for the raw innerText dump.
fn explicit_text_dump(input: &BrowserInput) -> bool {
    matches!(
        requested_content_format(input),
        "text_dump" | "text-dump" | "dump"
    )
}

/// Bridge cap for the raw document behind a text/markdown extraction:
/// a bounded multiple of the caller's limit, so head/script/style markup
/// does not consume the budget before the readable body is reached. The
/// extracted result is capped back to the caller's limit locally.
/// Bounded at 4× the hard content ceiling so an oversized or default
/// request never pulls an unbounded document through the bridge, while a
/// full-budget caller still leaves room for head/script/style markup.
fn html_extraction_bridge_cap(limit: usize) -> usize {
    limit
        .saturating_mul(4)
        .min(MAX_BROWSER_CONTENT_CHARS.saturating_mul(4))
}

/// The read-only isolated-world script behind the text dump (explicit
/// `format=text_dump` and the automatic fallback share it).
///
/// Isolated-world `evaluate` runs through `tabs.executeScript`, so it does
/// not need the content script that structured extraction depends on and is
/// not subject to the page's CSP the way page-world eval is. That is what
/// makes it a real fallback for API/error/challenge tabs instead of a second
/// attempt down the same broken path.
///
/// `innerText` is the dump: it is the rendered text, with script/style
/// content already excluded. There is deliberately no bare `textContent`
/// fallback — that reintroduces exactly the script/style noise the dump
/// exists to avoid. When `innerText` is unavailable or empty (non-HTML
/// documents, hidden roots), a clone with script/style/noscript/template
/// subtrees removed supplies the text instead, so API/XML evidence still
/// reads without the noise.
fn text_dump_script(limit: usize) -> String {
    format!(
        "return (() => {{ const root = document.body || document.documentElement; \
         let raw = root && typeof root.innerText === 'string' ? root.innerText : ''; \
         if (!raw.trim() && root) {{ const clone = root.cloneNode(true); \
         clone.querySelectorAll('script,style,noscript,template').forEach((el) => el.remove()); \
         raw = clone.textContent || ''; }} \
         return {{ title: document.title || '', url: location.href, \
         contentType: document.contentType || '', readyState: document.readyState, \
         text: String(raw).slice(0, {limit}) }}; }})()"
    )
}

/// Build the `evaluate` params for a text dump, carrying the caller's tab /
/// frame targeting so the fallback reads the same document that failed.
fn text_dump_params(source_params: &Value, limit: usize) -> Value {
    let mut params = Map::new();
    for key in ["tabId", "frameId", "allFrames"] {
        if let Some(value) = source_params.get(key) {
            params.insert(key.into(), value.clone());
        }
    }
    params.insert(
        "script".into(),
        json!(bridge_compatible_eval_script(&text_dump_script(limit))),
    );
    params.insert("pageWorld".into(), json!(false));
    params.insert("timeoutMs".into(), json!(30_000));
    Value::Object(params)
}

/// Normalize an `evaluate` text-dump reply into the get_content shape.
fn text_dump_result(eval_result: &Value, source_params: &Value) -> Option<Value> {
    let inner = eval_result.get("result")?;
    let text = inner.get("text").and_then(Value::as_str)?;
    let mut out = Map::new();
    out.insert("format".into(), json!("text_dump"));
    out.insert("content".into(), json!(text));
    for key in ["title", "url", "contentType", "readyState"] {
        if let Some(value) = inner.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    if let Some(tab_id) = source_params.get("tabId") {
        out.insert("tabId".into(), tab_id.clone());
    }
    Some(Value::Object(out))
}

async fn text_dump_fallback(
    source_params: &Value,
    input: &BrowserInput,
    ctx: &ToolContext,
) -> Result<Value> {
    let params = text_dump_params(source_params, content_limit(input));
    let eval_result = firefox_run_bridge_command("evaluate", params, ctx).await?;
    text_dump_result(&eval_result, source_params)
        .ok_or_else(|| anyhow::anyhow!("text-dump fallback returned no document text"))
}

/// Judge a successful snapshot/get_content bridge result and, when it
/// carries no usable text, replace it with the innerText dump.
///
/// The judgement runs *after* readable extraction: for text/markdown the
/// bridge payload is the raw document, so checking it first (the old
/// order) saw non-empty markup, skipped the fallback, and returned the
/// markup when extraction then produced nothing. An explicit text_dump
/// result is already the dump — it is only normalized into the
/// get_content shape, never re-judged or re-dumped. When the dump also
/// comes back empty or fails, the extracted result stands: for
/// text/markdown that is the extraction note, never raw markup.
async fn extraction_result_or_dump(
    mut value: Value,
    action: &str,
    bridge_params: &Value,
    input: &BrowserInput,
    ctx: &ToolContext,
) -> Value {
    if explicit_text_dump(input) {
        return text_dump_result(&value, bridge_params).unwrap_or(value);
    }
    let extracted_empty = action == "get_content" && !extract_readable_content(&mut value, input);
    if !extracted_empty && !content_is_empty(&value) {
        return value;
    }
    match text_dump_fallback(bridge_params, input, ctx).await {
        Ok(mut dump) if !content_is_empty(&dump) => {
            annotate_extraction_fallback(
                &mut dump,
                if extracted_empty {
                    "readable extraction returned empty content"
                } else {
                    "structured extraction returned empty content"
                },
            );
            dump
        }
        _ => value,
    }
}

/// Record that a result came from a fallback path, and why, so the caller
/// never mistakes a raw dump (or a post-reload retry) for the structured
/// extraction it asked for.
fn annotate_extraction_fallback(result: &mut Value, reason: &str) {
    if let Some(object) = result.as_object_mut() {
        object.insert("extractionFallback".into(), json!(true));
        object.insert(
            "extractionFallbackReason".into(),
            json!(truncate_chars(reason, 500)),
        );
    }
}

/// Reset and reattach one tab session: verify the tab is alive, reload it
/// (which re-injects the content script and drops wedged page state while
/// keeping cookies/session), then probe extraction so the caller learns
/// whether the tab is actually readable again — not just that a reload was
/// issued. A dead tab is reported as dead with the live-tab hint; it is
/// never silently repointed at the user's active tab.
async fn force_recover_tab(params: &Value, ctx: &ToolContext) -> Result<Value> {
    let tab_id = params
        .get("tabId")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow::anyhow!("force_recover requires a target tab"))?;
    let before = match firefox_run_bridge_command("getTab", json!({"tabId": tab_id}), ctx).await {
        Ok(tab) => tab,
        Err(error) if missing_tab_error(&error.to_string()) => {
            forget_session_tab(&ctx.session_id, tab_id);
            forget_open_tab(&ctx.session_id, tab_id);
            let hint = live_session_tabs_hint(ctx).await;
            anyhow::bail!(
                "force_recover: tab {tab_id} no longer exists, so there is no session to reattach.{}",
                if hint.is_empty() {
                    String::new()
                } else {
                    format!("\n\n{hint}")
                }
            );
        }
        Err(error) => return Err(error),
    };
    let timeout_ms = params
        .get("timeoutMs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_PAGE_WAIT_TIMEOUT_MS);
    let reloaded = firefox_run_bridge_command(
        "reload",
        json!({"tabId": tab_id, "wait": true, "timeoutMs": timeout_ms}),
        ctx,
    )
    .await?;
    let probe = firefox_run_bridge_command(
        "getContent",
        json!({"tabId": tab_id, "format": "text", "maxChars": 1000, "timeoutMs": 30_000}),
        ctx,
    )
    .await;
    let (probe_ok, probe_detail) = match &probe {
        Ok(value) if !content_is_empty(value) => (true, "extraction probe returned page text"),
        Ok(_) => (false, "extraction probe returned empty content"),
        Err(_) => (false, "extraction probe failed"),
    };
    let mut out = Map::new();
    out.insert("recovered".into(), json!(probe_ok));
    out.insert("tabId".into(), json!(tab_id));
    out.insert(
        "urlBefore".into(),
        before.get("url").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "urlAfter".into(),
        reloaded
            .get("url")
            .or_else(|| reloaded.get("tab").and_then(|tab| tab.get("url")))
            .cloned()
            .unwrap_or_else(|| before.get("url").cloned().unwrap_or(Value::Null)),
    );
    out.insert("extractionProbe".into(), json!(probe_detail));
    if let Err(error) = &probe {
        out.insert(
            "extractionProbeError".into(),
            json!(truncate_chars(&error.to_string(), 500)),
        );
    }
    out.insert(
        "note".into(),
        json!(
            "Tab reloaded: page state was reset, cookies and the browser session were kept. \
             Re-run snapshot/get_content to read the page; if extraction still fails, use \
             get_content format='text_dump' or action='network_log'."
        ),
    );
    Ok(Value::Object(out))
}

/// Render the bridge network log. The extension records method/status/url
/// per request but captures no headers, and the render says so explicitly:
/// an agent that needs response headers must not keep re-asking the bridge
/// for data it never recorded.
fn format_network_log_result(result: &Value) -> String {
    let entries = result
        .get("entries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut lines = vec![format!(
        "{} network entr{} (method status stage url)",
        entries.len(),
        if entries.len() == 1 { "y" } else { "ies" }
    )];
    for entry in entries.iter().take(MAX_RENDERED_BROWSER_ENTRIES) {
        let method = entry.get("method").and_then(Value::as_str).unwrap_or("?");
        let status = entry
            .get("statusCode")
            .and_then(Value::as_i64)
            .map(|code| code.to_string())
            .unwrap_or_else(|| "-".to_string());
        let stage = entry.get("stage").and_then(Value::as_str).unwrap_or("?");
        let url = entry.get("url").and_then(Value::as_str).unwrap_or("");
        let error = entry
            .get("error")
            .and_then(Value::as_str)
            .map(|error| format!(" error={error}"))
            .unwrap_or_default();
        lines.push(format!("{method} {status} {stage} {url}{error}"));
    }
    if entries.len() > MAX_RENDERED_BROWSER_ENTRIES {
        lines.push(format!(
            "... {} more entr{} omitted; narrow with url= or a smaller max_length.",
            entries.len() - MAX_RENDERED_BROWSER_ENTRIES,
            if entries.len() - MAX_RENDERED_BROWSER_ENTRIES == 1 {
                "y"
            } else {
                "ies"
            }
        ));
    }
    lines.push(String::new());
    lines.push(
        "Note: the browser bridge does not capture request/response headers. \
         When headers are the evidence, fetch the URL with httpflow instead."
            .to_string(),
    );
    lines.join("\n")
}

/// Bounded settle-and-retry for a live tab whose document refused a
/// bridge action. A loading document is polled (500 ms, ~10 s cap)
/// until it settles; a settled document gets one short pause for
/// late content-script injection. The original action is then
/// retried exactly once against the same tab. Returns the retry's
/// value on success, `None` when the document still refuses — the
/// caller then reports the terminal error it has always reported.
async fn retry_bridge_action_after_document_settles(
    bridge_action: &str,
    params: &Value,
    tab_id: i64,
    tab: &Value,
    ctx: &ToolContext,
) -> Option<Value> {
    if tab["status"] == "loading" {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let Ok(fresh) =
                firefox_run_bridge_command("getTab", json!({ "tabId": tab_id }), ctx).await
            else {
                break;
            };
            if fresh["status"] != "loading" || std::time::Instant::now() >= deadline {
                break;
            }
        }
    } else {
        tokio::time::sleep(Duration::from_millis(750)).await;
    }
    firefox_run_bridge_command(bridge_action, params.clone(), ctx)
        .await
        .ok()
}

async fn run_bridge_with_tab_recovery(
    logical_action: &str,
    bridge_action: &str,
    params: Value,
    ctx: &ToolContext,
) -> Result<Value> {
    let first = firefox_run_bridge_command(bridge_action, params.clone(), ctx).await;
    let err = match first {
        Ok(value) => return Ok(value),
        Err(err) => err,
    };
    if !missing_tab_error(&err.to_string()) {
        return Err(err);
    }

    // Bug fix #13: never repoint a targeted or session-pinned request at
    // the user's active tab wholesale. The request names a tab (explicitly
    // or via the session pin) and the bridge reports it gone — closed,
    // crashed, or invalidated by a bridge/extension restart.
    if let Some(dead_tab_id) = params.get("tabId").and_then(Value::as_i64) {
        // A session pin that names a dead tab is stale by definition. Forget
        // it unconditionally: keeping it made every follow-up action retry the
        // same dead id and fail identically (the agent loop reported on
        // Discord admin sessions).
        // The extension can report a missing tab on content delivery to a
        // live error document. Verify the ID using the tabs API before
        // discarding the session target.
        if bridge_action != "getTab" {
            match firefox_run_bridge_command("getTab", json!({"tabId": dead_tab_id}), ctx).await {
                Ok(mut tab) => {
                    annotate_firefox_tab_load(&mut tab);
                    check_firefox_navigation(&tab, None, ctx).await?;
                    // The tab is alive — the failure is in its current
                    // document, and that state is usually transient: the
                    // document is still loading, or the content script
                    // has not injected yet. This used to be a terminal
                    // dead end (the caller was told to wait, but nothing
                    // waited). Wait for the document to settle, bounded,
                    // and retry the action once against the SAME tab —
                    // never repointed at the user's active tab (bug
                    // fix #13 still holds).
                    if let Some(value) = retry_bridge_action_after_document_settles(
                        bridge_action,
                        &params,
                        dead_tab_id,
                        &tab,
                        ctx,
                    )
                    .await
                    {
                        return Ok(value);
                    }
                    let hint = if tab["status"] == "loading" {
                        "Firefox reports that the tab is loading. Wait for navigation to finish."
                    } else {
                        "Check the tab's current URL and the extension's access to the document."
                    };
                    anyhow::bail!(
                        "Firefox tab {dead_tab_id} is open. The bridge could not run '{logical_action}' in its current document. {hint}"
                    );
                }
                Err(probe_error) if missing_tab_error(&probe_error.to_string()) => {}
                Err(_) => return Err(err),
            }
        }
        forget_session_tab(&ctx.session_id, dead_tab_id);
        forget_open_tab(&ctx.session_id, dead_tab_id);
        let hint = live_session_tabs_hint(ctx).await;
        if hint.is_empty() {
            return Err(err);
        }
        return Err(anyhow::anyhow!("{}\n\n{}", err, hint));
    }

    if !RETRYABLE_ACTIONS.contains(&logical_action) {
        return Err(err);
    }
    let mut recovered_params = params;
    if !recover_active_tab(&mut recovered_params, ctx).await {
        return Err(err);
    }
    firefox_run_bridge_command(bridge_action, recovered_params, ctx).await
}

/// One-line-per-tab summary of the tabs currently open in Firefox, for error
/// hints that turn a dead pinned tab into a single-`select_tab` recovery.
///
/// Empty string when the bridge is unreachable or exposes no tabs, so callers
/// can append it unconditionally.
async fn live_session_tabs_hint(ctx: &ToolContext) -> String {
    let Ok(tabs) = firefox_run_bridge_command("listTabs", json!({}), ctx).await else {
        return String::new();
    };
    let items: &[Value] = match tabs.get("tabs").and_then(Value::as_array) {
        Some(array) => array,
        None => match tabs.as_array() {
            Some(array) => array,
            None => &[],
        },
    };
    if items.is_empty() {
        return String::new();
    }
    const MAX_TABS_IN_HINT: usize = 12;
    let mut lines = vec![format!("Tabs currently open in Firefox ({}):", items.len())];
    for (position, tab) in items.iter().enumerate().take(MAX_TABS_IN_HINT) {
        let _ = position;
        let id = tab_id_from_value(tab);
        // `str::get` is char-boundary safe (None on a split multibyte char).
        let title = tab
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .get(..40)
            .unwrap_or("")
            .trim_end()
            .to_string();
        let url = tab
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .get(..60)
            .unwrap_or("")
            .to_string();
        let active = tab.get("active").and_then(Value::as_bool).unwrap_or(false);
        let active = if active { " [active]" } else { "" };
        match id {
            Some(id) => lines.push(format!("  tab_id={id} \"{title}\" {url}{active}")),
            None => lines.push(format!("  \"{title}\" {url}{active}")),
        }
    }
    if items.len() > MAX_TABS_IN_HINT {
        lines.push(format!("  …{} more", items.len() - MAX_TABS_IN_HINT));
    }
    lines.push(
        "Recover with action='select_tab' using one of the tab_ids above, or action='open' to \
         start a fresh tab (prefer an already-authenticated one: reuse its server session)."
            .to_string(),
    );
    truncate_chars(&lines.join("\n"), MAX_BROWSER_CONTENT_CHARS)
}

/// Element-targeted mutations (click/hover/type). These are never
/// retried after a failure that might have taken effect — but an
/// "Element not found" failure is proof the mutation never ran: the
/// bridge resolved no element, so nothing was clicked, hovered, or
/// typed into. Dynamic pages render late, so that failure gets a
/// bounded wait-and-retry instead of an instant dead end.
const ELEMENT_TARGETED_ACTIONS: &[&str] = &["click", "hover", "type"];

fn element_not_found_error(message: &str) -> bool {
    message.to_ascii_lowercase().contains("element not found")
}

/// Run an element-targeted action, polling for the element to appear
/// when the bridge reports it missing (~7.5 s across 5 attempts).
/// The final not-found error states what was waited and where the
/// tab actually is now, so the caller can adapt (re-snapshot, fix
/// the selector, wait for navigation) instead of guessing.
async fn run_element_action_with_wait(
    logical_action: &str,
    bridge_action: &str,
    params: Value,
    ctx: &ToolContext,
) -> Result<Value> {
    const WAIT_DELAYS_MS: [u64; 4] = [500, 1_000, 2_000, 4_000];
    let mut waited_ms: u64 = 0;
    let mut result =
        run_bridge_with_tab_recovery(logical_action, bridge_action, params.clone(), ctx).await;
    for delay in WAIT_DELAYS_MS {
        match result {
            Ok(value) => return Ok(value),
            Err(err) if element_not_found_error(&err.to_string()) => {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                waited_ms += delay;
                result = run_bridge_with_tab_recovery(
                    logical_action,
                    bridge_action,
                    params.clone(),
                    ctx,
                )
                .await;
            }
            Err(err) => return Err(err),
        }
    }
    match result {
        Ok(value) => Ok(value),
        Err(err) => {
            let mut message = format!(
                "{err}\n\nWaited {waited_ms} ms across {} attempts for the element to appear \
                 before reporting it not found.",
                WAIT_DELAYS_MS.len() + 1
            );
            if let Some(tab_id) = params.get("tabId").and_then(Value::as_i64)
                && let Ok(tab) =
                    firefox_run_bridge_command("getTab", json!({ "tabId": tab_id }), ctx).await
            {
                let url = tab["url"].as_str().unwrap_or("unknown URL");
                let status = tab["status"].as_str().unwrap_or("unknown");
                message.push_str(&format!(
                    "\nTab {tab_id} is now at {url} (load status: {status})."
                ));
            }
            Err(anyhow::anyhow!(message))
        }
    }
}

/// Retry only idempotent bridge reads. Writes may already have taken effect.
async fn firefox_run_bridge_command_with_retry(
    logical_action: &str,
    bridge_action: &str,
    params: Value,
    ctx: &ToolContext,
) -> Result<Value> {
    if ELEMENT_TARGETED_ACTIONS.contains(&logical_action) {
        return run_element_action_with_wait(logical_action, bridge_action, params, ctx).await;
    }
    if !RETRYABLE_ACTIONS.contains(&logical_action) {
        return run_bridge_with_tab_recovery(logical_action, bridge_action, params, ctx).await;
    }

    let mut last_err = None;
    for attempt in 0..=MAX_RETRIES {
        match run_bridge_with_tab_recovery(logical_action, bridge_action, params.clone(), ctx).await
        {
            Ok(value) => return Ok(value),
            Err(err) => {
                if !transient_browser_transport_error(&err.to_string()) {
                    return Err(err);
                }
                last_err = Some(err);
                if attempt < MAX_RETRIES {
                    tokio::time::sleep(RETRY_BACKOFF * (attempt + 1)).await;
                }
            }
        }
    }
    Err(last_err
        .unwrap_or_else(|| anyhow::anyhow!("browser bridge command failed with no error detail")))
}

fn transient_browser_transport_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    [
        "connection reset",
        "connection refused",
        "actively refused",
        "broken pipe",
        "unexpected eof",
        "websocket protocol error",
    ]
    .iter()
    .any(|text| lower.contains(text))
}

async fn run_firefox_upload(params: Value, ctx: &ToolContext) -> Result<Value> {
    // The CLI rewrites direct uploadFile commands as path-only uploads.
    // Sending the extension command inside a batch preserves tab and frame.
    let response = firefox_run_bridge_command(
        "batch",
        json!({"commands": [{"action": "uploadFile", "params": params}]}),
        ctx,
    )
    .await?;
    let first = &response["results"][0];
    if first["ok"] != true {
        let reason = first["error"]
            .as_str()
            .unwrap_or("no upload result from Firefox");
        anyhow::bail!("Browser bridge action 'uploadFile' failed: {reason}");
    }
    first
        .get("result")
        .cloned()
        .context("Firefox returned no upload result")
}

/// Hard deadline for one bridge CLI invocation.
///
/// `output()` waits forever, so a wedged native-messaging host (Firefox
/// closed mid-request, a stuck pipe) parked the tool call indefinitely with no
/// error and no way for the agent to move on. Generous, because a cold page
/// load plus `waitForStable` legitimately takes a while, but bounded.
const BRIDGE_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

/// Read the browser's cookies for `url` (HttpOnly included).
///
/// Used by provider login flows that authenticate with an existing browser
/// session instead of an OAuth redirect - notably Muse.ai. Reuses the same
/// bridge invocation as the `browser` tool, so it inherits the install checks,
/// timeout and error messages.
pub async fn read_cookies_for_url(url: &str, session_id: &str) -> Result<Value> {
    let ctx = crate::alphacode_tool_core::ToolContext {
        session_id: session_id.to_string(),
        message_id: String::new(),
        tool_call_id: String::new(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
    };
    firefox_run_bridge_command("listCookies", serde_json::json!({ "url": url }), &ctx).await
}

pub(super) async fn firefox_run_bridge_command(
    action: &str,
    params: Value,
    _ctx: &ToolContext,
) -> Result<Value> {
    let bin = crate::browser::browser_binary_path();
    if !bin.exists() {
        crate::browser::ensure_browser_setup().await?;
    }
    let bin = crate::browser::browser_binary_path();
    if !bin.exists() {
        anyhow::bail!(
            "Browser bridge installation failed. Ensure network connectivity and try again."
        );
    }

    let params_json = serde_json::to_string(&params)?;
    // Stay well below operating-system argument size limits and keep large
    // payloads such as file uploads out of process arguments.
    let staged_params = if params_json.len() > 8 * 1024 || action == "batch" {
        let file =
            tempfile::NamedTempFile::new().context("Create private browser arguments file")?;
        tokio::fs::write(file.path(), params_json.as_bytes())
            .await
            .context("Write browser arguments file")?;
        Some(file)
    } else {
        None
    };
    let mut command = tokio::process::Command::new(&bin);
    crate::alphacode_base::platform::hide_helper_console(command.as_std_mut());
    command.arg(action);
    if let Some(file) = &staged_params {
        let mut argument = std::ffi::OsString::from("@");
        argument.push(file.path());
        command.arg(argument);
    } else {
        command.arg(&params_json);
    }
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    // Belt-and-braces with the explicit `kill()` below, so the child dies even
    // if this future is dropped mid-await.
    command.kill_on_drop(true);
    // The browser driver runs agent-directed automation, so it gets the standard
    // tool environment rather than alpha's routing configuration.
    crate::alphacode_core::env::strip_internal_env(&mut command);

    #[cfg(not(windows))]
    if std::env::var("BROWSER_SESSION").is_err()
        && let Some(session_name) = crate::browser::ensure_browser_session(&_ctx.session_id).await
    {
        command.env("BROWSER_SESSION", session_name);
    }

    let child = command.spawn().map_err(|error| {
        // This used to report only "Failed to run browser bridge action 'X'."
        // — which names the action the caller asked for, not the thing that
        // actually broke, so it reads like the action is unsupported when the
        // real fault is a spawn that never happened. Name the cause and the
        // most common local reasons for it.
        let mut message = format!(
            "Browser bridge action '{action}' could not start: {error}."
        );
        let detail = match error.kind() {
            std::io::ErrorKind::PermissionDenied => {
                " The bridge binary exists but is not executable, or is blocked by antivirus / Windows Defender."
            }
            std::io::ErrorKind::NotFound => {
                " The bridge binary disappeared between the existence check and the spawn — an install or antivirus quarantine raced this call."
            }
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::ResourceBusy => {
                " Another process holds the bridge binary open."
            }
            _ => "",
        };
        message.push_str(detail);
        message.push_str(
            " Run action='status' to check the bridge, then action='setup' to reinstall it.",
        );
        anyhow::anyhow!(message)
    })?;
    let label = format!("Browser bridge action '{action}'");
    // Allow the extension's requested eval deadline to expire before killing
    // the bridge process, including time for IPC and error delivery.
    let command_timeout = if action == "evaluate" {
        params
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .map(|ms| Duration::from_millis(ms.clamp(100, 120_000)) + Duration::from_secs(15))
            .unwrap_or(BRIDGE_COMMAND_TIMEOUT)
            .max(BRIDGE_COMMAND_TIMEOUT)
    } else {
        BRIDGE_COMMAND_TIMEOUT
    };
    // A 64 MiB image expands to about 85.4 MiB when base64 encoded. Give the
    // screenshot command enough capture room for the supported decoded image
    // size and JSON framing, without raising the cap for ordinary bridge calls.
    const MAX_SCREENSHOT_BRIDGE_OUTPUT_BYTES: usize = 96 * 1024 * 1024;
    let output = if action == "screenshot" {
        super::recon_common::wait_bounded_with_output_limit(
            child,
            &label,
            command_timeout,
            MAX_SCREENSHOT_BRIDGE_OUTPUT_BYTES,
        )
        .await
    } else {
        super::recon_common::wait_bounded(child, &label, command_timeout).await
    }
        .map_err(|error| {
            if error.contains("timed out") {
                anyhow::anyhow!(
                    "Browser bridge action '{action}' did not respond within {}s. Firefox may be showing a modal dialog, or the native bridge host is stuck. Run action='status' to check the bridge, then action='setup' to repair it.",
                    command_timeout.as_secs()
                )
            } else {
                anyhow::anyhow!(error)
            }
        })?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() {
        // Previously the empty case collapsed to `stdout` (i.e. ""), so a
        // bridge that died without writing anything reported
        // "failed: " with no cause at all. Name the exit status instead.
        let details = match (stdout.is_empty(), stderr.is_empty()) {
            (true, true) => format!("exit {} with no diagnostic output", output.status),
            (false, true) => stdout,
            (true, false) => stderr,
            (false, false) => format!("{stderr}\n{stdout}"),
        };
        if details.contains("Unknown action:") {
            anyhow::bail!(
                "The connected Firefox browser bridge is missing required support for action '{}'. This usually means the installed extension is older than the browser CLI expected by alphacode. Use browser action='status' to confirm, then action='setup' to repair or update the extension.\n\nOriginal bridge error: {}",
                action,
                details
            );
        }
        anyhow::bail!("Browser bridge action '{}' failed: {}", action, details);
    }

    if stdout.is_empty() {
        return Ok(json!({ "ok": true }));
    }

    serde_json::from_str(&stdout).or_else(|_| Ok(json!({ "raw": stdout })))
}

/// Accept captures returned inline by the extension or saved by the CLI.
async fn screenshot_via_bridge(
    params: &Value,
    title: String,
    ctx: &ToolContext,
) -> Result<ToolOutput> {
    let temp = tempfile::Builder::new()
        .prefix("alphacode-browser-")
        .tempdir()
        .context("Could not reserve a temporary browser screenshot directory")?;
    let file = temp.path().join("capture.png");
    let mut request = params.clone();
    request["filename"] = json!(file);
    let result = firefox_run_bridge_command("screenshot", request, ctx)
        .await
        .map_err(|error| enrich_browser_error("screenshot", error))?;

    let (media_type, payload, bytes) = if let Some((media_type, payload)) =
        screenshot_data_url(&result)
    {
        anyhow::ensure!(
            payload.len() <= super::saved_artifacts::MAX_SCREENSHOT_BYTES.div_ceil(3) * 4,
            "Screenshot exceeds the 64 MiB limit"
        );
        let bytes = STANDARD
            .decode(&payload)
            .context("Invalid screenshot image data")?;
        anyhow::ensure!(
            bytes.len() <= super::saved_artifacts::MAX_SCREENSHOT_BYTES,
            "Screenshot exceeds the 64 MiB limit"
        );
        (media_type, payload, bytes)
    } else if is_requested_screenshot(&result, &file) {
        let metadata = tokio::fs::metadata(&file)
            .await
            .context("Could not inspect browser screenshot")?;
        anyhow::ensure!(
            metadata.len() <= super::saved_artifacts::MAX_SCREENSHOT_BYTES as u64,
            "Screenshot exceeds the 64 MiB limit"
        );
        use tokio::io::AsyncReadExt as _;
        let handle = tokio::fs::File::open(&file)
            .await
            .context("Could not open browser screenshot")?;
        let mut bytes = Vec::with_capacity(
            metadata
                .len()
                .min(super::saved_artifacts::MAX_SCREENSHOT_BYTES as u64) as usize
                + 1,
        );
        handle
            .take(super::saved_artifacts::MAX_SCREENSHOT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .context("Could not read browser screenshot")?;
        anyhow::ensure!(
            bytes.len() <= super::saved_artifacts::MAX_SCREENSHOT_BYTES,
            "Screenshot exceeds the 64 MiB limit"
        );
        let media_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else {
            anyhow::bail!("Browser bridge saved an unrecognized screenshot format");
        };
        (media_type.into(), STANDARD.encode(&bytes), bytes)
    } else {
        anyhow::bail!(
            "Browser bridge did not return a usable screenshot. Bridge response: {}",
            summarize_bridge_result(&result)
        );
    };
    let size = bytes.len();
    let save_type = media_type.clone();
    let saved = tokio::task::spawn_blocking(move || {
        super::saved_artifacts::persist_screenshot(&bytes, &save_type)
    })
    .await??;

    let mut metadata = merge_into_metadata_object(Some(result));
    for key in ["dataUrl", "data_url", "saved"] {
        metadata.remove(key);
    }
    metadata.insert(
        "image".into(),
        json!({"mediaType": media_type, "bytes": size}),
    );
    Ok(ToolOutput::new(format!(
        "Captured a browser screenshot ({size} bytes, {media_type})."
    ))
    .with_title(title)
    .with_metadata(Value::Object(metadata))
    .with_labeled_image(media_type, payload, "browser screenshot".to_string())
    .with_saved_file(&saved))
}

fn is_requested_screenshot(result: &Value, requested: &Path) -> bool {
    result["saved"].as_str().map(Path::new) == Some(requested)
}

/// Extract `(media_type, base64_payload)` from a `data:...;base64,` URL.
fn screenshot_data_url(result: &Value) -> Option<(String, String)> {
    let data_url = result
        .get("dataUrl")
        .or_else(|| result.get("data_url"))
        .and_then(Value::as_str)?;
    let (meta, payload) = data_url.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    let media_type = meta
        .strip_prefix("data:")?
        .trim_end_matches(";base64")
        .to_ascii_lowercase();
    if !matches!(
        media_type.as_str(),
        "image/png" | "image/jpeg" | "image/jpg"
    ) || payload.is_empty()
    {
        return None;
    }
    Some((
        if media_type == "image/jpg" {
            "image/jpeg".to_string()
        } else {
            media_type
        },
        payload.to_string(),
    ))
}

/// Short, log-safe rendering of a bridge response for error messages: a
/// screenshot data URL is megabytes of base64 and must never be inlined.
fn summarize_bridge_result(result: &Value) -> String {
    const MAX_SUMMARY: usize = 400;
    let mut summary = String::new();
    if let Some(object) = result.as_object() {
        for (key, value) in object {
            if !summary.is_empty() {
                summary.push_str(", ");
            }
            match value {
                Value::String(text) if text.len() > 80 => {
                    summary.push_str(&format!("{key}=<string {} chars>", text.len()));
                }
                other => {
                    let rendered = other.to_string();
                    if rendered.len() > 80 {
                        summary.push_str(&format!("{key}=<{}>", truncate_chars(&rendered, 80)));
                    } else {
                        summary.push_str(&format!("{key}={rendered}"));
                    }
                }
            }
        }
    } else {
        summary = truncate_chars(&result.to_string(), MAX_SUMMARY);
    }
    truncate_chars(&summary, MAX_SUMMARY)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    if max <= 3 {
        return text.chars().take(max).collect();
    }
    let mut out: String = text.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

fn render_browser_output(action: &str, title: String, result: Value) -> ToolOutput {
    let body = match action {
        "list_tabs" => format_tab_list(&result),
        "snapshot" => result
            .get("content")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| serde_json::to_string(&result).unwrap_or_default()),
        "get_content" => format_content_result(&result),
        "interactables" => format_interactables_result(&result),
        // Only `eval` returns `{result, type}`. `press` returns the
        // extension's `{pressed, keys, results, element}`, which the default
        // JSON arm renders faithfully.
        "eval" => format_eval_result(&result),
        "open" | "new_tab" | "reload" | "go_back" | "go_forward" => format_navigate_result(&result),
        "list_cookies" => format_cookie_string_result(&result),
        "get_cookies" => {
            // Extract domain filter from result metadata if provided
            let domain_filter = result.get("domain").and_then(|v| v.as_str());
            format_cookies_result(&result, domain_filter)
        }
        "set_cookies" => format_set_cookies_result(&result),
        "network_log" => format_network_log_result(&result),
        _ => serde_json::to_string(&result).unwrap_or_else(|_| result.to_string()),
    };

    let metadata = bounded_browser_metadata(result);
    ToolOutput::new(truncate_chars(&body, MAX_BROWSER_CONTENT_CHARS))
        .with_title(title)
        .with_metadata(metadata)
}

/// Keep forwarded browser metadata bounded as well as the displayed body.
/// Bridge responses can contain full DOMs, cookie jars, or script results;
/// retaining those raw values in metadata bypasses the output cap and bloats
/// server events and GUI history. Preserve the JSON shape and compact fields,
/// while spending one shared character budget across the value.
fn bounded_browser_metadata(mut value: Value) -> Value {
    let mut remaining = MAX_BROWSER_CONTENT_CHARS;
    bound_browser_value(&mut value, &mut remaining);
    value
}

fn bound_browser_value(value: &mut Value, remaining: &mut usize) {
    match value {
        Value::String(text) => {
            let bounded = if *remaining <= 3 {
                text.chars().take(*remaining).collect()
            } else {
                truncate_chars(text, *remaining)
            };
            let used = bounded.chars().count();
            *text = bounded;
            *remaining = (*remaining).saturating_sub(used);
        }
        Value::Array(items) => {
            let mut kept = 0;
            for item in items.iter_mut() {
                if *remaining == 0 {
                    break;
                }
                bound_browser_value(item, remaining);
                kept += 1;
            }
            if *remaining == 0 {
                items.truncate(kept);
            }
        }
        Value::Object(fields) => {
            // Keep control fields ahead of large content fields. serde_json's
            // map order is key-sorted, which otherwise lets `content` consume
            // the budget before `tabId` or `url` is reached.
            let mut keys: Vec<String> = fields.keys().cloned().collect();
            keys.sort_by_key(|key| {
                !matches!(
                    key.as_str(),
                    "tabId"
                        | "id"
                        | "windowId"
                        | "active"
                        | "title"
                        | "url"
                        | "status"
                        | "method"
                        | "type"
                        | "success"
                )
            });
            let mut keep = std::collections::HashSet::new();
            for key in keys {
                if *remaining == 0 {
                    break;
                }
                *remaining = (*remaining).saturating_sub(key.chars().count());
                if let Some(item) = fields.get_mut(&key) {
                    bound_browser_value(item, remaining);
                }
                keep.insert(key);
            }
            fields.retain(|key, _| keep.contains(key));
        }
        _ => *remaining = (*remaining).saturating_sub(value.to_string().chars().count()),
    }
}

/// Keep the inventory small in model context while retaining the original bridge metadata.
fn format_tab_list(result: &Value) -> String {
    const MAX_RENDERED_TABS: usize = 200;
    let Some(tabs) = result.get("tabs").and_then(Value::as_array) else {
        return result.to_string();
    };
    let mut lines = vec![format!("{} Firefox tabs", tabs.len())];
    for tab in tabs.iter().take(MAX_RENDERED_TABS) {
        let mut summary = Map::new();
        for key in [
            "tabId",
            "id",
            "windowId",
            "active",
            "title",
            "url",
            "cookieStoreId",
            "status",
            "loadState",
        ] {
            if let Some(value) = tab.get(key) {
                summary.insert(key.to_string(), value.clone());
            }
        }
        lines.push(Value::Object(summary).to_string());
    }
    if tabs.len() > MAX_RENDERED_TABS {
        lines.push(format!(
            "... {} more tab(s) omitted; filter or close tabs to narrow the inventory.",
            tabs.len() - MAX_RENDERED_TABS
        ));
    }
    truncate_chars(&lines.join("\n"), MAX_BROWSER_CONTENT_CHARS)
}

fn content_limit(input: &BrowserInput) -> usize {
    input
        .max_length
        .unwrap_or(MAX_BROWSER_CONTENT_CHARS)
        .min(MAX_BROWSER_CONTENT_CHARS)
}

fn retain_content_titles(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object
                .retain(|key, _| matches!(key.as_str(), "title" | "url" | "frameId" | "frameUrl"));
            object.insert("format".into(), json!("title"));
        }
        Value::Array(frames) => frames.iter_mut().for_each(retain_content_titles),
        _ => {}
    }
}

/// Cap page-body fields locally as a fallback for bridge versions that do not
/// honor `maxChars`. This keeps the rendered text and the attached metadata
/// bounded by the same limit.
/// Which content shape the caller asked `get_content` for.
fn requested_content_format(input: &BrowserInput) -> &str {
    input.format.as_deref().unwrap_or_else(|| {
        if input.action.trim() == "html" {
            "html"
        } else {
            "text"
        }
    })
}

/// Turn a raw HTML document from `get_content` into readable text.
///
/// `text` and `markdown` both request the raw document from the bridge and are
/// extracted here, because the content script's own `text` still carries
/// stylesheet and markup noise on script-heavy pages. `html` is the escape
/// hatch and is returned untouched, and `annotated` keeps its element
/// references, so neither is rewritten.
///
/// Returns whether usable text remains. `false` means extraction produced
/// nothing — the caller then falls back to the innerText dump. The raw
/// document is never substituted back in for text/markdown: a caller who
/// asked for readable text must not receive script/style markup, which is
/// what the old empty-extraction path returned.
fn extract_readable_content(result: &mut Value, input: &BrowserInput) -> bool {
    let markdown = match requested_content_format(input) {
        "markdown" | "md" => true,
        "text" | "textFast" => false,
        // html/annotated/title/text_dump are not locally extracted; their
        // emptiness is judged on the payload itself by the caller.
        _ => return true,
    };
    if let Value::Array(frames) = result {
        // Frame-array shape: extract every frame; usable when any frame is.
        let mut usable = false;
        for frame in frames.iter_mut() {
            usable |= extract_readable_content(frame, input);
        }
        return usable;
    }
    let Some(object) = result.as_object_mut() else {
        return false;
    };
    let Some(html) = object
        .get("content")
        .or_else(|| object.get("html"))
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return !content_is_empty(result);
    };
    if !readable::looks_like_html(&html) {
        return !html.trim().is_empty();
    }

    let mut note = String::new();
    let selector = input
        .selector
        .as_deref()
        .map(str::trim)
        .filter(|selector| !selector.is_empty());
    let source = match selector {
        Some(selector) => match readable::select_fragment(&html, selector) {
            Some(fragment) => fragment,
            None => {
                // `select_fragment` returns None for two different
                // failures; naming the wrong one sends the caller
                // debugging a selector that was fine but absent.
                if selector
                    .chars()
                    .any(|c| matches!(c, ' ' | '>' | '+' | '~' | '[' | ']' | ':' | ',' | '*'))
                {
                    note.push_str(&format!(
                        "\n\n[selector '{selector}' is not supported for local extraction; showing the whole page]"
                    ));
                } else {
                    note.push_str(&format!(
                        "\n\n[selector '{selector}' matched no element; showing the whole page]"
                    ));
                }
                html.as_str()
            }
        },
        None => html.as_str(),
    };

    let text = if markdown {
        readable::html_to_markdown(source)
    } else {
        readable::html_to_text(source)
    };
    if text.trim().is_empty() {
        // Empty extraction: the page is either a client-rendered shell or
        // markup this parser does not understand. Keep only the note —
        // never the raw document, whose script/style blocks are noise the
        // caller explicitly did not ask for — and report unusable so the
        // innerText dump fallback runs.
        note.push_str(
            "\n\n[no readable text extracted from the document; the page may render client-side — use action='snapshot']",
        );
        for key in ["content", "html", "text", "body"] {
            object.remove(key);
        }
        object.insert(
            "content".into(),
            Value::String(note.trim_start().to_string()),
        );
        return false;
    }
    if readable::is_spa_shell(&html, &text) {
        note.push_str(&format!(
            "\n\n[client-rendered page: {} script tags and little static text; action='snapshot' shows the rendered DOM]",
            readable::script_count(&html)
        ));
    }

    for key in ["content", "html", "text", "body"] {
        object.remove(key);
    }
    object.insert("content".into(), Value::String(format!("{text}{note}")));
    true
}

fn cap_browser_page_content(value: &mut Value, limit: usize) {
    const CONTENT_KEYS: &[&str] = &["content", "text", "html", "body"];
    match value {
        Value::Object(object) => {
            for (key, nested) in object.iter_mut() {
                if CONTENT_KEYS.contains(&key.as_str()) {
                    if let Value::String(text) = nested {
                        *text = truncate_browser_text(text, limit);
                    }
                } else {
                    cap_browser_page_content(nested, limit);
                }
            }
        }
        Value::Array(values) => {
            for nested in values {
                cap_browser_page_content(nested, limit);
            }
        }
        _ => {}
    }
}

fn truncate_browser_text(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    if limit == 0 {
        return String::new();
    }
    let notice = format!(
        "\n...[truncated at {limit} characters; request a smaller page section for more]..."
    );
    if notice.chars().count() >= limit {
        return notice.chars().take(limit).collect();
    }
    let kept = limit - notice.chars().count();
    let mut result: String = text.chars().take(kept).collect();
    result.push_str(&notice);
    result
}

/// Render a navigation result compactly.
///
/// `navigate` returns `{tab: {...}}`; a pretty-printed copy of that (plus the
/// content dump it used to include) buried the useful bits — url, title,
/// status — under a page of JSON.
fn format_navigate_result(result: &Value) -> String {
    let tab = result.get("tab").unwrap_or(result);
    let mut lines = Vec::new();
    if let Some(tab_id) = tab_id_from_value(tab) {
        lines.push(format!("tab_id: {tab_id}"));
    }
    if let Some(url) = tab.get("url").and_then(Value::as_str) {
        lines.push(format!("url: {url}"));
    }
    if let Some(page_title) = tab.get("title").and_then(Value::as_str)
        && !page_title.is_empty()
    {
        lines.push(format!("title: {page_title}"));
    }
    if tab["loadState"] == "possible_error" {
        lines.push("Firefox reports a possible load failure. Inspect the tab or retry the address if appropriate.".into());
        return lines.join("\n");
    }
    if let Some(status) = tab.get("status").and_then(Value::as_str) {
        lines.push(format!("status: {status}"));
    }
    if result["readinessTimedOut"] == true {
        lines.push("Readiness timed out. Inspect this tab before continuing.".into());
    }
    if lines.is_empty() {
        return serde_json::to_string(result).unwrap_or_default();
    }
    lines.push(String::new());
    lines.push(
        "Note: a tab ID identifies a tab, and its URL can change on navigation. Verify the current URL with action='list_tabs' before reusing an ID. Use action='snapshot' or 'get_content' to read the page."
            .to_string(),
    );
    lines.join("\n")
}

fn format_content_result(result: &Value) -> String {
    if let Some(html) = result
        .get("html")
        .or_else(|| result.get("content"))
        .and_then(Value::as_str)
    {
        let trimmed = html.trim();
        if (trimmed.starts_with("<html>") || trimmed.starts_with("<html "))
            && trimmed
                .split_once('>')
                .and_then(|(_, inner)| inner.strip_suffix("</html>"))
                .is_some_and(|inner| inner.trim().is_empty())
        {
            return format!(
                "{html}\n\nHint: Firefox returned an empty HTML shell. Use action='snapshot' to inspect the rendered DOM, or wait briefly for the application to render."
            );
        }
    }
    if let Some(content) = result.get("content").and_then(|v| v.as_str()) {
        // The fallback annotation otherwise lives only in metadata,
        // which the model may never see: a raw innerText dump (or a
        // post-reload retry) must not read as the structured
        // extraction that was asked for.
        if let Some(reason) = result
            .get("extractionFallbackReason")
            .and_then(|v| v.as_str())
        {
            return format!("{content}\n\n[extraction fallback: {reason}]");
        }
        return content.to_string();
    }
    if let Some(text) = result.get("text").and_then(|v| v.as_str()) {
        return text.to_string();
    }
    if let Some(html) = result.get("html").and_then(|v| v.as_str()) {
        return html.to_string();
    }
    if let Some(title) = result.get("title").and_then(|v| v.as_str()) {
        if let Some(url) = result.get("url").and_then(|v| v.as_str()) {
            return format!("{}\n{}", title, url);
        }
        return title.to_string();
    }
    serde_json::to_string(result).unwrap_or_default()
}

fn format_eval_result(result: &Value) -> String {
    let value = result.get("result").cloned().unwrap_or(Value::Null);
    let rendered = if let Some(s) = value.as_str() {
        s.to_string()
    } else {
        serde_json::to_string(&value).unwrap_or_else(|_| value.to_string())
    };

    let type_note = match result.get("type").and_then(|v| v.as_str()) {
        Some(kind) => format!("\n\n(type: {})", kind),
        None => String::new(),
    };

    // Warn loudly on undefined so the agent knows to `return` a value or
    // wrap the expression instead of mistaking null for a real result.
    if result.get("type").and_then(|v| v.as_str()) == Some("undefined") {
        return format!(
            "{}{}\n\nNote: script evaluated to undefined. If you expected a value, end the script with `return <expr>` (statements) or pass a bare expression, which is auto-returned.",
            rendered, type_note
        );
    }

    format!("{}{}", rendered, type_note)
}

/// Renders the legacy `list_cookies` (eval of document.cookie) result,
/// which comes back through the same shape as `eval`.
/// Renders the legacy `list_cookies` result. The eval script now returns a
/// structured `{result: {cookies: [...], raw}}` shape (parsed name/value
/// pairs) rather than the bare `document.cookie` string, so this can share
/// rendering with the real `get_cookies` path instead of dumping raw JSON.
fn format_cookie_string_result(result: &Value) -> String {
    let Some(inner) = result.get("result") else {
        return "No cookies visible to document.cookie (note: HttpOnly cookies are never visible this way — use action='get_cookies' instead).".to_string();
    };
    let Some(cookies) = inner.get("cookies").and_then(|v| v.as_array()) else {
        if let Some(raw) = inner.as_str() {
            return truncate_chars(raw, MAX_BROWSER_CONTENT_CHARS);
        }
        return "No cookies visible to document.cookie (note: HttpOnly cookies are never visible this way — use action='get_cookies' instead).".to_string();
    };
    if cookies.is_empty() {
        return "No cookies visible to document.cookie (note: HttpOnly cookies are never visible this way — use action='get_cookies' instead).".to_string();
    }
    let mut lines = Vec::new();
    for cookie in cookies.iter().take(MAX_RENDERED_BROWSER_ENTRIES) {
        let name = cookie.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let value = cookie.get("value").and_then(|v| v.as_str()).unwrap_or("");
        lines.push(format!("{}={}", name, value));
    }
    if cookies.len() > MAX_RENDERED_BROWSER_ENTRIES {
        lines.push(format!(
            "... {} more cookie(s) omitted.",
            cookies.len() - MAX_RENDERED_BROWSER_ENTRIES
        ));
    }
    lines.push(String::new());
    lines.push(
        "(via document.cookie — HttpOnly cookies are not visible this way; use action='get_cookies' to see all cookies)"
            .to_string(),
    );
    truncate_chars(&lines.join("\n"), MAX_BROWSER_CONTENT_CHARS)
}

/// Renders a real `get_cookies` bridge result (array of cookie objects).
///
/// When `domain_filter` is provided, only cookies whose domain matches the
/// filter or is its subdomain are shown. This prevents the 60k+ token dump that happens
/// when `get_cookies` returns every cookie from every domain.
fn format_cookies_result(result: &Value, domain_filter: Option<&str>) -> String {
    let Some(cookies) = result.get("cookies").and_then(|v| v.as_array()) else {
        return serde_json::to_string(result).unwrap_or_default();
    };
    if cookies.is_empty() {
        return "No cookies found.".to_string();
    }

    let matches_filter = |cookie: &&Value| {
        domain_filter.is_none_or(|filter| {
            cookie
                .get("domain")
                .and_then(|v| v.as_str())
                .is_some_and(|domain| cookie_domain_matches(domain, filter))
        })
    };
    let filtered_count = cookies.iter().filter(&matches_filter).count();

    if filtered_count == 0 {
        return format!(
            "No cookies found for domain filter '{}'.",
            domain_filter.unwrap_or("")
        );
    }

    let mut lines = Vec::new();
    if let Some(filter) = domain_filter {
        lines.push(format!(
            "Cookies for domain '{}' ({} of {} total):",
            filter,
            filtered_count,
            cookies.len()
        ));
    } else {
        lines.push(format!("Cookies ({} total):", filtered_count));
    }
    for cookie in cookies
        .iter()
        .filter(&matches_filter)
        .take(MAX_RENDERED_BROWSER_ENTRIES)
    {
        let name = cookie.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let value = cookie.get("value").and_then(|v| v.as_str()).unwrap_or("");
        let domain = cookie.get("domain").and_then(|v| v.as_str()).unwrap_or("-");
        let http_only = cookie
            .get("httpOnly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let secure = cookie
            .get("secure")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        lines.push(format!(
            "{}={} | domain: {} | httpOnly: {} | secure: {}",
            name, value, domain, http_only, secure
        ));
    }
    if filtered_count > MAX_RENDERED_BROWSER_ENTRIES {
        lines.push(format!(
            "... {} more cookie(s) omitted.",
            filtered_count - MAX_RENDERED_BROWSER_ENTRIES
        ));
    }
    truncate_chars(&lines.join("\n"), MAX_BROWSER_CONTENT_CHARS)
}

fn cookie_domain_matches(cookie_domain: &str, filter: &str) -> bool {
    let domain = cookie_domain.trim().trim_start_matches('.');
    let filter = filter.trim().trim_start_matches('.');
    if domain.is_empty() || filter.is_empty() {
        return false;
    }
    domain.eq_ignore_ascii_case(filter)
        || domain
            .get(domain.len().saturating_sub(filter.len() + 1)..)
            .is_some_and(|suffix| {
                suffix.starts_with('.') && suffix[1..].eq_ignore_ascii_case(filter)
            })
}

/// Renders the fanned-out `set_cookies` result (`{set: [{name, result}]}`).
fn format_set_cookies_result(result: &Value) -> String {
    let Some(applied) = result.get("set").and_then(|v| v.as_array()) else {
        return serde_json::to_string(result).unwrap_or_default();
    };
    if applied.is_empty() {
        return "No cookies were set.".to_string();
    }
    let mut lines = Vec::with_capacity(applied.len().min(MAX_RENDERED_BROWSER_ENTRIES) + 2);
    lines.push(format!("Set {} cookie(s):", applied.len()));
    for entry in applied.iter().take(MAX_RENDERED_BROWSER_ENTRIES) {
        let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let name = truncate_chars(name, 200);
        lines.push(format!("- {}", name));
    }
    if applied.len() > MAX_RENDERED_BROWSER_ENTRIES {
        lines.push(format!(
            "... {} more cookie result(s) omitted.",
            applied.len() - MAX_RENDERED_BROWSER_ENTRIES
        ));
    }
    lines.join("\n")
}

fn format_interactables_result(result: &Value) -> String {
    let Some(elements) = result.get("elements").and_then(|v| v.as_array()) else {
        return serde_json::to_string(result).unwrap_or_default();
    };

    if elements.is_empty() {
        return "No interactable elements found.".to_string();
    }

    let mut lines = Vec::new();
    for element in elements.iter().take(MAX_RENDERED_BROWSER_ENTRIES) {
        let kind = element
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("element");
        let tag = element["tag"]
            .as_str()
            .or_else(|| element["element"]["tag"].as_str());
        let text = ["name", "text", "label"]
            .iter()
            .filter_map(|key| element[*key].as_str())
            .find(|text| !text.is_empty())
            .unwrap_or("");
        let selector = element
            .get("selector")
            .and_then(|v| v.as_str())
            .unwrap_or("-");
        let tag = tag
            .map(|tag| format!(" <{}>", truncate_chars(&tag.to_lowercase(), 64)))
            .unwrap_or_default();
        lines.push(format!(
            "[{}]{} {} | selector: {}",
            truncate_chars(kind, 64),
            tag,
            truncate_chars(text, 240),
            truncate_chars(selector, 512)
        ));
    }
    if elements.len() > MAX_RENDERED_BROWSER_ENTRIES {
        lines.push(format!(
            "... {} more interactable element(s) omitted.",
            elements.len() - MAX_RENDERED_BROWSER_ENTRIES
        ));
    }

    lines.join("\n")
}

#[cfg(test)]
#[path = "browser/tests.rs"]
mod tests;
