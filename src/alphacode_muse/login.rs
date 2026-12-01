//! Muse.ai login: capture the account session from the user's browser.
//!
//! Muse has no OAuth. The web app authenticates with a cookie (`hatch_sess`),
//! and the API mints short-lived tokens from it. So the login experience is:
//! open <https://muse.ai/> in the browser Alphacode already drives, let the user
//! sign in (an existing session needs no typing at all), then read the cookie
//! back through the browser bridge and validate it against the live API before
//! storing it. A logged-out browser can never overwrite a working session.
//!
//! A session export file remains supported for machines without the bridge.

use std::path::Path;

use anyhow::{Context, Result};

use super::auth;

/// Read the muse.ai cookies from the browser bridge, validate, and store them.
///
/// Returns `Ok(false)` when the browser has no muse.ai session, which is a
/// normal "not signed in yet" answer rather than an error.
pub async fn capture_from_browser(session_id: &str) -> Result<bool> {
    let payload =
        crate::alphacode_app_core::tool::read_browser_cookies("https://muse.ai", session_id)
            .await
            .context(
                "Could not read cookies from the browser. Make sure the Alphacode browser \
         bridge is installed (`alphacode browser setup`) and Firefox is running.",
            )?;

    let cookie = cookie_header_from_bridge_payload(&payload);
    if !auth::contains_session_cookie(&cookie) {
        return Ok(false);
    }
    store_validated(&cookie).await?;
    Ok(true)
}

/// Build a cookie header from a browser-bridge `listCookies` payload.
///
/// The bridge returns `{"cookies": [{name, value, domain, ...}]}`; only
/// `muse.ai` / `.muse.ai` entries are kept so unrelated cookies are never
/// imported. HttpOnly cookies are included, which is essential: `hatch_sess`
/// is HttpOnly and invisible to `document.cookie`.
///
/// A cookie with a *missing* `domain` is treated as unknown and skipped:
/// defaulting it to `muse.ai` would import cookies the bridge never
/// attributed to muse.ai. Normalisation happens here, in
/// `capture_from_browser`'s path, before validation/storage; `auth::save`'s
/// `sanitize_cookie_pairs` still drops any pair carrying CR/LF or other
/// control characters, so no injection can reach the wire.
pub fn cookie_header_from_bridge_payload(payload: &serde_json::Value) -> String {
    let array = payload
        .get("cookies")
        .and_then(|cookies| cookies.as_array())
        .or_else(|| payload.as_array());
    let Some(array) = array else {
        return String::new();
    };
    array
        .iter()
        .filter_map(|cookie| {
            let name = cookie.get("name").and_then(|name| name.as_str())?;
            let value = cookie.get("value").and_then(|value| value.as_str())?;
            let domain = cookie.get("domain").and_then(|domain| domain.as_str())?;
            let domain = domain.trim_start_matches('.').to_ascii_lowercase();
            (domain == "muse.ai").then(|| format!("{name}={value}"))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Import a session export from a file the user selected.
pub async fn import_session(path: &Path) -> Result<()> {
    let export = tokio::fs::read_to_string(path)
        .await
        .context("Could not read the Muse session export")?;
    let cookie = auth::normalize_cookie_header(&export);
    if !auth::contains_session_cookie(&cookie) {
        anyhow::bail!("The export does not contain a Muse.ai session.");
    }
    store_validated(&cookie).await
}

/// Validate a cookie header against the live API, then persist it.
///
/// Validation happens *before* the write, so an expired or partial session can
/// never replace a working stored one.
async fn store_validated(cookie: &str) -> Result<()> {
    let validated = auth::validate(cookie)
        .await
        .context("Muse session validation failed")?;
    let stored = auth::save(cookie, Some(validated.vm_id))?;
    crate::alphacode_logging::info(&format!(
        "Muse.ai session connected ({} cookies: {})",
        stored.cookie_names().len(),
        stored.cookie_names().join(", ")
    ));
    crate::alphacode_base::auth::AuthStatus::invalidate_cached_status();
    Ok(())
}

pub fn has_stored_session() -> bool {
    auth::load().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bridge_payload_keeps_only_muse_cookies() {
        let payload = json!({
            "cookies": [
                { "name": "hatch_sess", "value": "abc", "domain": ".muse.ai" },
                { "name": "datr", "value": "xyz", "domain": "muse.ai" },
                { "name": "other", "value": "nope", "domain": "example.com" }
            ]
        });
        assert_eq!(
            cookie_header_from_bridge_payload(&payload),
            "hatch_sess=abc; datr=xyz"
        );
    }

    #[test]
    fn bridge_payload_accepts_a_bare_array() {
        let payload = json!([
            { "name": "hatch_sess", "value": "abc", "domain": "muse.ai" }
        ]);
        assert_eq!(
            cookie_header_from_bridge_payload(&payload),
            "hatch_sess=abc"
        );
    }

    #[test]
    fn bridge_payload_skips_cookies_with_missing_domain() {
        // Missing domain is unknown, not muse.ai: it must not be imported.
        let payload = json!({
            "cookies": [{ "name": "hatch_sess", "value": "abc" }]
        });
        assert!(cookie_header_from_bridge_payload(&payload).is_empty());
    }

    #[test]
    fn bridge_payload_without_muse_cookies_is_empty() {
        let payload = json!({
            "cookies": [{ "name": "x", "value": "1", "domain": "example.com" }]
        });
        assert!(cookie_header_from_bridge_payload(&payload).is_empty());
        assert!(cookie_header_from_bridge_payload(&json!({})).is_empty());
    }
}
