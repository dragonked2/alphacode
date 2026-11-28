---
name: hunt-mobile-api
description: Mobile API hunting — the API behind the app as the real attack surface, certificate-pinning theater, deep-link and WebView bridge abuse, token storage and refresh flaws, mobile-only endpoints and version-skew authorization gaps. Pairs with hunt-api, hunt-idor, hunt-oauth.
---

# MOBILE API — Advanced Guide

**Core:** The mobile app is a client the attacker fully controls. Everything the app "hides" — endpoints, keys, checks done on-device — is public, and the API behind it usually trusts signals (app version, device id, attestation verdicts) that a proxy user can forge. Hunt the API as a web API first (`hunt-api`), then hunt the mobile-specific trust seams below.

## 0. GET THE TRAFFIC

- Proxy the app (Burp/mitmproxy) on a device/emulator you control. Pinning: try the standard bypasses in order — user CA on Android ≤6/network-security-config debug overrides, objection/frida scripts, repackaging. If pinning + attestation genuinely hold, the *finding* is usually still available from the app's own WebViews, deep links, or the web API the app shares.
- Extract the endpoint map without running the app: APK/IPA strings, Retrofit/OkHttp route tables, GraphQL documents in assets, React Native bundles, Flutter snapshots. The bundle is the API documentation the server team didn't mean to publish.
- Diff mobile API vs web API: mobile v1 endpoints frequently survive for years after the web frontend moved to v2 with fixed authorization. Version skew is a top source of paid BOLA.

## 1. ON-DEVICE CHECKS THAT AREN'T SERVER CHECKS

- Price/feature/role gates computed in the app (premium flag in local storage, paywall in the UI) while the API serves the premium data to any authenticated request.
- Client-side input validation only (length, format, amount ranges) — replay through the proxy with values the UI forbids.
- "Root/jailbreak required" actions the API performs without any device signal.
- Biometric unlock that releases a token the API accepts without freshness — a token captured once works until expiry regardless of biometrics.

## 2. TOKEN & SESSION SEAMS

- Token storage: tokens in SharedPreferences/UserDefaults plaintext, world-readable files, or backups (Android `allowBackup` with session data = token extraction from a backup without root).
- Refresh-token lifetime and rotation: mobile refresh tokens often live months and don't rotate; a leaked one is permanent access. Test reuse of an old refresh token after rotation (must be rejected + family revoked).
- Device binding theater: API accepts the access token from any IP/device despite the app claiming device binding; `device_id` is a client-supplied header the server trusts for risk decisions.
- Logout that clears local storage but doesn't revoke server-side tokens.
- Push-notification tokens and deep-link tokens (password-reset/magic-link opened in the app) leaking via intent extras, logs, or referrer headers in WebViews.

## 3. DEEP LINKS & INTER-APP SURFACE

- Exported activities / universal links: parameters from a deep link flowing into authenticated API calls or WebView loads (`app://webview?url=attacker`) — an attacker *website or app* can then drive the victim's authenticated app.
- Custom schemes without verification: any app can register the same scheme and intercept OAuth/magic-link callbacks (account takeover via intercepted auth code — pair with `hunt-oauth`).
- App Links / Universal Links domain verification gaps (assetlinks.json / AASA served loosely, wildcard hosts) letting a lookalike domain claim the link.
- Intent redirection: an exported component that forwards an embedded intent/URL to a privileged internal component.

## 4. WEBVIEW BRIDGES

- `addJavascriptInterface` / message handlers exposing native actions (token read, file access, payments) to *any* page loaded in the WebView — navigate the WebView to an attacker page (via deep link, QR, or an in-app link) and call the bridge.
- WebViews loading remote content with file access enabled (`setAllowFileAccessFromFileURLs` legacy), universal access flags, or mixed content.
- In-app browsers for OAuth that share the app's cookie jar / bridge with arbitrary sites.

## 5. ATTESTATION & API KEYS — MEASURE, DON'T ASSUME

- Play Integrity / App Attest verdicts checked server-side? Replay API calls from a plain HTTP client: if they succeed, attestation is theater (report the API findings; attestation absence alone is usually informational).
- Embedded API keys: identify what the key actually unlocks (third-party quota theft, Firebase with open rules, maps/analytics keys are noise; a key that reads other users' data is the finding). Firebase/Realtime DB and storage rules reachable with the app's config are tested as their own surface (`hunt-storage`).
- Feature flags / remote config (LaunchDarkly, Firebase Remote Config) that gate security features client-side.

## REPORTING CHECKLIST
- Every claim demonstrated from a plain proxy/HTTP client where possible — "the API accepts it without the app" is the strongest framing.
- Separate "app stores X insecurely" (needs a device-compromise story) from "server trusts Y" ( remotely exploitable) — triage pays very differently.
- State app version, API version, and whether the current web API shares the flaw (version skew is part of the report).
- Never test deep-link/WebView chains against other users' devices; your own two devices/accounts prove the chain.
