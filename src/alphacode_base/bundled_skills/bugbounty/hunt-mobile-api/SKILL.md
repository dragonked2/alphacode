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

---

## FIXTURES AND THE VERSION MATRIX

Mobile findings need a matrix, not anecdotes. Set up:

- **Two controlled accounts** (A actor, B control) usable on both the
  mobile API and the web API, with B owning a private object carrying
  a synthetic canary value.
- **Two client identities:** the current app version and the oldest
  version the server still accepts (old APKs are downloadable from
  mirrors; the server rarely enforces upgrades). Record for every test
  which (account × app version × API version) produced the result.

| Surface | Current app | Old app version | Web |
| --- | --- | --- | --- |
| `GET /v2/objects/{B's id}` (canary) | deny | — | deny |
| `GET /v1/objects/{B's id}` (canary) | n/a (app moved on) | **canary returned** | endpoint retired |
| `POST /v1/objects/{id}/export` | n/a | untested → test | deny |

The filled cell is the finding pattern: the v1 endpoint kept the old
middleware after the web and current app moved to v2. Version skew is
a *matrix* claim — one cell alone is an anecdote.

## DIFFERENTIAL METHOD — THE API WITHOUT THE APP

For every mobile-specific claim, re-run the request from a plain HTTP
client with only the bearer token:

1. If it works without the app, the control was client-side — the
   strongest possible framing ("no app, no attestation, no device
   signal required").
2. If it fails without the app, identify the exact signal that gates
   it (header, signature, attestation token) and test that signal's
   forgeability separately: is `X-App-Version: 1.0` believed? Is the
   request signature computed with a key shipped in the binary (then
   it is a speed bump, extractable by anyone with the APK)?
3. Replay B's canary request with A's token at each step. Never let a
   "the app wouldn't let me" stand in for a server answer.

## WORKED EXAMPLE — VERSION-SKEW BOLA

```http
GET /api/v1/users/4471/profile HTTP/1.1
Host: api.target.com
Authorization: Bearer <ACCOUNT-A>
X-App-Version: 2.3.1
```
```http
HTTP/1.1 200 OK
{"id":4471,"email":"b@example.com","phone":"+1…","note":"canary-B-41"}
```
Controls that make it a report: the same request against `/api/v2/`
returns 403; A's own profile via v1 returns A's data (endpoint is
live, not an error page); B's canary is B's fixture, created by B.
Root cause: v1 authorization middleware not backported. One finding,
both versions cited, fix = enforce the v2 check on v1 or retire v1.

## HEADER AND SIGNAL TRUST — THE MOBILE-SPECIFIC SEAM

Servers routinely trust signals that only exist because the app sends
them. Test each as a hypothesis:

| Signal | Abuse if trusted |
| --- | --- |
| `X-App-Version` / version in UA | Claim an old version to reach deprecated endpoints, or a *future* version to unlock staged features |
| `X-Device-Id` | Present another device's ID to inherit its risk trust, push routing, or "remembered device" status |
| App-supplied geo / locale / timezone | Price, content, and KYC-region decisions taken from headers |
| Request signing with in-binary key | Extract key from APK, sign arbitrary requests — signing is then obfuscation, say so precisely |
| `X-Platform: ios` feature gates | Flip platform to reach the other platform's beta/internal endpoints |

## SYNC, OFFLINE, AND BACKGROUND SURFACES

- **Bulk sync endpoints** (`/sync`, `/changes`, delta uploads) accept
  batches and are the mobile twin of the batch-IDOR problem: include
  B's object ID in A's sync *download* filter and in a sync *upload*
  (modify B's object by syncing a "local edit" of it).
- **Client timestamps trusted:** last-write-wins conflict resolution
  keyed on a client-supplied `updated_at` lets a stale (or forged)
  client overwrite newer server state — including, in shared objects,
  another user's edits.
- **Offline queue replay:** actions queued offline (payments, posts,
  deletions) replay on reconnect — test whether entitlement is
  re-checked at replay time or only when the action was queued
  (queue as Pro, downgrade, reconnect: does the Pro action execute?).
- **Push-driven deep actions:** notification payloads carrying object
  IDs or action URLs that the app executes with the session attached;
  a notification *you* can trigger to another user (via a mention,
  share, or message) is a delivery vehicle — test the action's own
  authorization, on your two accounts.

## LOCAL DATA — KEEP THE SEVERITY HONEST

Unencrypted SQLite/Realm stores, tokens in logs, credentials in the
iOS backgrounding snapshot or Android recents thumbnail, sensitive
text in keyboard autocomplete caches: all real, all requiring device
access to exploit. Report them as local-exposure findings with the
precondition stated plainly ("attacker needs the unlocked device or a
backup"), and hunt the *server-side* consequence instead where one
exists — a backup-extractable refresh token that never rotates (§2)
is remotely exploitable once obtained and ranks accordingly; a
plaintext cached profile photo does not.

Third-party SDKs are part of this surface: analytics and crash
reporters receiving full request URLs (with tokens as query params),
session-replay tools capturing credential fields, and ad SDKs
receiving object IDs all move target data to processors the program
may not have assessed. Capture the outbound call from your own
device, name the data and the destination, and stop there.

## FALSE-POSITIVE TRAPS

- Pinning "bypassed" with a Frida script on your own rooted device is
  not a finding — pinning is a speed bump by design; the finding is
  always what the API then allows.
- Attestation absent on a *public, unauthenticated* endpoint — nothing
  was being gated.
- The old-version endpoint returns the canary because B's object is
  shared/public in that product's model — re-check the fixture policy
  (same trap as REST IDOR).
- A "device binding bypass" where the token also worked because the
  program's sessions are simply long-lived web sessions — name the
  actual property (no rotation, no revocation) instead.

## REPORTING CHECKLIST — ADDITIONS

- [ ] Version matrix attached (account × app version × API version per result)
- [ ] Every claim re-run from a plain HTTP client, or the gating signal named and tested
- [ ] Trusted-signal claims state the signal and the decision it drove
- [ ] Sync/batch endpoints tested with the second account's object ID
- [ ] Local-exposure findings carry their device-access precondition, unexaggerated
- [ ] SDK data flows evidenced from own-device captures only
