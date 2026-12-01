//! Muse.ai session authentication (native, no `muse-cli` dependency).
//!
//! Muse.ai has no OAuth: the web app authenticates with a cookie (`hatch_sess`)
//! and the API mints short-lived tokens from it. Alphacode therefore imports the
//! account session from a user-selected export and talks to `muse.ai` over
//! HTTPS.
//!
//! The cookie jar is stored in Alphacode's own protected config directory
//! (owner-only permissions, same store as every other provider secret). It is
//! never logged, never sent anywhere except `muse.ai`, and never placed in model
//! context.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// Public muse.ai origin used for all HTTPS auth calls.
pub const MUSE_API_BASE: &str = "https://muse.ai";
/// Shared gateway host the WebSocket connects to (not the per-VM hostname).
pub const GATEWAY_HOST: &str = "hatch.metaaivm.com";
/// The one cookie that actually identifies the session.
pub const SESSION_COOKIE: &str = "hatch_sess";

const HTTP_TIMEOUT_SECS: u64 = 20;
/// Cookie value used by the ultraminimal browser-flow probe.
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/153.0.0.0 Safari/537.36";

/// Stored cookie jar (one `k=v; k2=v2` line, like the reference tool).
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredSession {
    /// Cookie header string sent to muse.ai.
    pub cookie: String,
    /// Unix millis when the session was captured (diagnostics only).
    #[serde(default)]
    pub captured_at_ms: i64,
    /// VM id discovered at capture time, if any (best-effort cache).
    #[serde(default)]
    pub vm_id: Option<String>,
}

impl StoredSession {
    /// Redacted name of the cookies present, safe for logs/UI.
    pub fn cookie_names(&self) -> Vec<String> {
        self.cookie
            .split(';')
            .filter_map(|pair| {
                pair.split_once('=')
                    .map(|(name, _)| name.trim().to_string())
            })
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// Whether the jar contains the session cookie at all.
    pub fn has_session_cookie(&self) -> bool {
        contains_session_cookie(&self.cookie)
    }
}

/// Whether a cookie header carries a non-empty Muse session cookie.
///
/// Public so login surfaces can answer "is this browser signed in?" before
/// spending a network round-trip on validation.
pub fn contains_session_cookie(cookie: &str) -> bool {
    cookie.split(';').any(|pair| {
        pair.trim()
            .split_once('=')
            .is_some_and(|(name, value)| name == SESSION_COOKIE && !value.is_empty())
    })
}

/// Path to Alphacode's Muse session file.
pub fn session_path() -> Result<PathBuf> {
    Ok(crate::storage::alphacode_dir()?.join("muse_session.json"))
}

/// Load the stored session, if any.
pub fn load() -> Option<StoredSession> {
    let path = session_path().ok()?;
    let session: StoredSession = crate::storage::read_json(&path).ok()?;
    session.has_session_cookie().then_some(session)
}

/// Persist a cookie jar to Alphacode's protected store.
pub fn save(cookie: &str, vm_id: Option<String>) -> Result<StoredSession> {
    let cookie = normalize_cookie_header(cookie);
    if !contains_session_cookie(&cookie) {
        anyhow::bail!("Refusing to save an empty Muse session.");
    }
    let session = StoredSession {
        cookie,
        captured_at_ms: chrono::Utc::now().timestamp_millis(),
        vm_id,
    };
    let path = session_path()?;
    crate::storage::write_json_secret(&path, &session)
        .context("Failed to save the Muse session")?;
    Ok(session)
}

/// Remove the stored session.
pub fn clear() -> Result<()> {
    let path = session_path()?;
    if path.exists() {
        std::fs::remove_file(&path).context("Failed to remove the Muse session")?;
    }
    Ok(())
}

/// Turn any accepted cookie form into a single `k=v; k2=v2` header value.
///
/// Accepts a raw header line, a JSON object (`{"hatch_sess": "..."}` or
/// `{"cookies": {...}}`) and a Netscape cookie jar. Non-`muse.ai` jar rows are
/// skipped so unrelated cookies are never imported.
pub fn normalize_cookie_header(input: &str) -> String {
    sanitize_cookie_pairs(&normalize_cookie_header_raw(input))
}

/// Whether `name` is a valid cookie name (the RFC 6265 `token` charset).
/// Anything else — whitespace, separators, control characters — can never
/// be a real cookie name, so a pair carrying one came from a malformed or
/// hostile import rather than a browser.
fn is_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            matches!(b,
                b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                    | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z')
        })
}

/// Drop the pairs of a normalized cookie header that can never form a
/// valid `Cookie` header: a name outside the token charset, or a value
/// carrying control characters. CR/LF in a value would be header injection
/// if a downstream client accepted the string — and reqwest instead
/// rejects the *whole* header, which used to surface as a baffling
/// "session rejected" auth failure with the cookie silently missing.
fn sanitize_cookie_pairs(header: &str) -> String {
    header
        .split(';')
        .map(str::trim)
        .filter(|pair| {
            let Some((name, value)) = pair.split_once('=') else {
                return false;
            };
            is_cookie_name(name.trim()) && !value.chars().any(|c| c.is_control())
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn normalize_cookie_header_raw(input: &str) -> String {
    let raw = input.trim();
    if raw.is_empty() {
        return String::new();
    }

    if raw.starts_with('{')
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(raw)
    {
        let map = value
            .get("cookies")
            .and_then(|c| c.as_object())
            .or_else(|| value.as_object());
        if let Some(map) = map {
            let pairs: Vec<String> = map
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|v| format!("{k}={v}")))
                .collect();
            if !pairs.is_empty() {
                return pairs.join("; ");
            }
        }
    }

    // Netscape cookie jar: tab-separated rows, only muse.ai hosts.
    let mut jar_pairs = Vec::new();
    let mut saw_jar_row = false;
    for line in raw.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 7 {
            saw_jar_row = true;
            let host = cols[0].to_ascii_lowercase();
            if host == "muse.ai" || host == ".muse.ai" {
                jar_pairs.push(format!("{}={}", cols[5], cols[6]));
            }
        }
    }
    if !jar_pairs.is_empty() {
        return jar_pairs.join("; ");
    }
    if saw_jar_row {
        // A jar with no muse.ai rows is not a usable Muse login.
        return String::new();
    }

    // Raw header line (semicolon-separated) — take it as-is if it looks like one.
    if raw.contains('=') && raw.contains(';') {
        return raw.lines().next().unwrap_or(raw).trim().to_string();
    }
    if raw.contains('=') {
        return raw.replace('\n', "; ").trim().to_string();
    }
    String::new()
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("Failed to build the Muse HTTP client")
}

fn hatch_headers(cookie: &str, access_token: Option<&str>) -> Result<reqwest::header::HeaderMap> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    let mut headers = HeaderMap::new();
    // The static headers are compile-time constants and always valid; the
    // lenient setter is fine for them.
    let mut set = |name: &'static str, value: &str| {
        if let Ok(v) = HeaderValue::from_str(value) {
            headers.insert(HeaderName::from_static(name), v);
        }
    };
    set("user-agent", UA);
    set("referer", "https://muse.ai/");
    set("origin", "https://muse.ai");
    set("sec-fetch-site", "same-origin");
    set("sec-fetch-mode", "cors");
    set("sec-fetch-dest", "empty");
    set("accept", "application/json");
    set("content-type", "application/json");
    // The credential headers must NOT go through the lenient setter: a
    // cookie that fails HeaderValue parsing was silently dropped, and the
    // request went out unauthenticated, surfacing as a misleading
    // "session rejected" error. Fail here, where the cause is known.
    let cookie_value = HeaderValue::from_str(cookie).context(
        "The stored Muse session cookie is not a valid HTTP header value. \
         Log in again at https://muse.ai/ and reconnect.",
    )?;
    headers.insert(HeaderName::from_static("cookie"), cookie_value);
    if let Some(token) = access_token {
        let auth_value = HeaderValue::from_str(&format!("Bearer {token}"))
            .context("The Muse access token is not a valid HTTP header value")?;
        headers.insert(HeaderName::from_static("authorization"), auth_value);
    }
    Ok(headers)
}

/// Exchange the cookie jar for a short-lived access token.
pub async fn fetch_access_token(cookie: &str) -> Result<String> {
    let client = http_client()?;
    let response = client
        .post(format!("{MUSE_API_BASE}/api/auth/check"))
        .headers(hatch_headers(cookie, None)?)
        .body("")
        .send()
        .await
        .context("Failed to reach muse.ai/auth/check")?;
    if response.status() != reqwest::StatusCode::OK {
        anyhow::bail!(
            "Muse session was rejected (HTTP {}). Log in again at https://muse.ai/ and reconnect.",
            response.status().as_u16()
        );
    }
    let body: serde_json::Value = response
        .json()
        .await
        .context("muse.ai/auth/check returned unexpected JSON")?;
    body.get("access_token")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|token| !token.is_empty())
        .context("muse.ai/auth/check did not return an access token")
}

/// Discover the user's assigned personal VM id.
pub async fn fetch_vm_id(cookie: &str) -> Result<String> {
    let client = http_client()?;
    let response = client
        .get(format!("{MUSE_API_BASE}/api/session"))
        .headers(hatch_headers(cookie, None)?)
        .send()
        .await
        .context("Failed to reach muse.ai/api/session")?;
    if response.status() != reqwest::StatusCode::OK {
        anyhow::bail!(
            "Muse session was rejected (HTTP {}). Log in again at https://muse.ai/.",
            response.status().as_u16()
        );
    }
    let info: serde_json::Value = response
        .json()
        .await
        .context("muse.ai/api/session returned unexpected JSON")?;
    if let Some(vm_id) = info.get("vm_id").and_then(|v| v.as_str()) {
        return Ok(vm_id.to_string());
    }
    // The VM is down/restarting; that is not an auth failure.
    anyhow::bail!(
        "Muse gateway is temporarily unavailable (your VM is restarting). Try again shortly."
    )
}

/// Exchange an access token for a gateway (hatch) token bound to a VM.
pub async fn fetch_hatch_token(cookie: &str, access_token: &str, vm_id: &str) -> Result<String> {
    let client = http_client()?;
    let response = client
        .post(format!("{MUSE_API_BASE}/api/hatch/token"))
        .headers(hatch_headers(cookie, Some(access_token))?)
        .json(&serde_json::json!({
            "vmAddress": format!("wss://{vm_id}.metaaivm.com/"),
            "vmName": vm_id,
        }))
        .send()
        .await
        .context("Failed to reach muse.ai/api/hatch/token")?;
    if response.status() != reqwest::StatusCode::OK {
        anyhow::bail!(
            "Muse gateway token request failed (HTTP {}).",
            response.status().as_u16()
        );
    }
    let body: serde_json::Value = response
        .json()
        .await
        .context("muse.ai/api/hatch/token returned unexpected JSON")?;
    body.get("token")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|token| !token.is_empty())
        .context("muse.ai/api/hatch/token did not return a token")
}

/// Result of validating a stored/candidate session.
#[derive(Debug, Clone)]
pub struct ValidatedSession {
    pub vm_id: String,
    pub cookie_names: Vec<String>,
}

/// Validate a cookie jar end-to-end: token mint + VM discovery.
///
/// Used both by the login flow (to confirm a freshly captured session works
/// before persisting it) and by the auth probe (to report an honest state).
pub async fn validate(cookie: &str) -> Result<ValidatedSession> {
    let access_token = fetch_access_token(cookie).await?;
    let vm_id = fetch_vm_id(cookie).await?;
    // A hatch token proves the VM addresses the account; failures here are
    // reported as-is so the user sees "VM restarting" vs "not authorized".
    let _ = fetch_hatch_token(cookie, &access_token, &vm_id).await?;
    Ok(ValidatedSession {
        vm_id,
        cookie_names: cookie
            .split(';')
            .filter_map(|p| p.split_once('=').map(|(n, _)| n.trim().to_string()))
            .filter(|n| !n.is_empty())
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_raw_header() {
        let out = normalize_cookie_header("hatch_sess=abc; datr=xyz");
        assert_eq!(out, "hatch_sess=abc; datr=xyz");
    }

    #[test]
    fn normalize_accepts_json_object_and_cookies_key() {
        assert_eq!(
            normalize_cookie_header(r#"{"hatch_sess":"abc"}"#),
            "hatch_sess=abc"
        );
        let cookie = normalize_cookie_header(r#"{"cookies":{"hatch_sess":"abc","datr":"d"}}"#);
        let mut values: Vec<_> = cookie.split("; ").collect();
        values.sort_unstable();
        assert_eq!(values, ["datr=d", "hatch_sess=abc"]);
    }

    #[test]
    fn normalize_reads_netscape_jar_and_ignores_other_hosts() {
        let jar = "# Netscape HTTP Cookie File\n\
                   #HttpOnly_.muse.ai\tTRUE\t/\tTRUE\t0\thatch_sess\tabc\n\
                   .example.com\tTRUE\t/\tFALSE\t0\tdatr\tzzz\n";
        assert_eq!(normalize_cookie_header(jar), "hatch_sess=abc");
    }

    #[test]
    fn normalize_rejects_jar_without_muse_rows() {
        let jar = ".example.com\tTRUE\t/\tFALSE\t0\tdatr\tzzz\n";
        assert_eq!(normalize_cookie_header(jar), "");
    }

    #[test]
    fn stored_session_reports_session_cookie_without_exposing_value() {
        let session = StoredSession {
            cookie: "hatch_sess=supersecret; datr=public".to_string(),
            captured_at_ms: 0,
            vm_id: None,
        };
        assert!(session.has_session_cookie());
        assert_eq!(session.cookie_names(), vec!["hatch_sess", "datr"]);
        // The names listing must never carry the secret value.
        assert!(
            !session
                .cookie_names()
                .iter()
                .any(|n| n.contains("supersecret"))
        );
    }

    #[test]
    fn save_refuses_empty() {
        assert!(normalize_cookie_header("   ").is_empty());
    }

    #[test]
    fn normalize_drops_pairs_with_control_characters_or_bad_names() {
        // A JSON import carrying a CR/LF-bearing value (header injection if
        // it ever reached a client verbatim) loses that pair; the clean
        // pair survives.
        let json = "{\"cookies\":{\"good\":\"abc\",\"evil\":\"a\\r\\nInjected: 1\"}}";
        assert_eq!(normalize_cookie_header(json), "good=abc");
        // A raw header with a control character in one value.
        assert_eq!(
            normalize_cookie_header("good=abc; evil=a\u{7}b"),
            "good=abc"
        );
        // A name outside the cookie token charset is not a cookie name.
        assert_eq!(
            normalize_cookie_header("good=abc; not a name=xyz"),
            "good=abc"
        );
        // Ordinary values — including '=' padding — are untouched.
        assert_eq!(
            normalize_cookie_header("hatch_sess=abc==; datr=xyz"),
            "hatch_sess=abc==; datr=xyz"
        );
    }

    #[test]
    fn hatch_headers_fail_loudly_on_an_unusable_cookie() {
        // A cookie with CR/LF can never be a header value. This used to be
        // dropped silently, sending the request out unauthenticated and
        // surfacing as a misleading "session rejected" error.
        let err = hatch_headers("a=1\r\nInjected: 2", None)
            .err()
            .expect("an unusable cookie must be an error, not a silent drop");
        assert!(
            format!("{err:#}").contains("not a valid HTTP header value"),
            "unexpected error: {err:#}"
        );
        let headers = hatch_headers("hatch_sess=abc", Some("token-123"))
            .expect("a clean cookie builds headers");
        assert_eq!(
            headers.get("cookie").map(|v| v.to_str().unwrap_or("")),
            Some("hatch_sess=abc")
        );
        assert!(headers.contains_key("authorization"));
    }
}
