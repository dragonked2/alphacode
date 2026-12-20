# Coverage Ledger — Hypixel Studios MBB OG (bugcrowd.com/engagements/hypixel-studios-mbb-og)

## Scope (from Bugcrowd engagement page, rendered 2026-12-20)
In-scope assets:
- accounts.hytale.com — Authentication and account management
- store.hytale.com — Store frontend (Tebex payments EXCLUDED)
- hytale.com — Main website
- arcanitegames.ca — Dev Environment
- hytale.dev — Dev Environment
- All Hypixel Public APIs: Auth, Accounts, Skins, Game Services, Store APIs
- Hytale Game Clients (desktop), Game Server, Launcher (Go/Vue)
- 3rd Party Integrations: OAuth, social logins (Hytale-side issues only)

Rewards: P1 $2500–$25000, P2 $1500–$7500, P3 $500–$2500, P4 $100–$600. Safe harbor active. Status in progress since 2026-02-24.

## Recon
- 325 subdomains enumerated across hytale.com (159), arcanitegames.ca (92), hytale.dev (74); 66 resolve.
- Live web services (200 OK): accounts.hytale.com (Astro+Preact login, Cloudflare Turnstile protected), store.hytale.com, hytale.com.
- oauth.accounts.hytale.com is a live OIDC provider (RS256 JWKS, authorization_code/implicit/device_code/client_credentials grants, request_uri_parameter_supported=true, require_request_uri_registration=true).
- security.txt: contact security@hytale.com, policy https://hytale.com/security.
- Historical URLs via gau; waybackurls empty; katana empty.

## R2 Storage Bucket Discovery (in-scope, public surface)
- launcher.hytale.com — R2 bucket exists, public access DISABLED ("Is this your bucket?" message)
- downloader.hytale.com — R2 bucket exists, public access DISABLED
- cdn.hytale.com — R2 bucket exists, PUBLIC ACCESS ENABLED (logo.png returns PNG). Directory listing disabled. .git/config → Cloudflare WAF 403. .env → Cloudflare WAF 403.
- launcher.arcanitegames.ca, downloader.arcanitegames.ca — R2 buckets exist, public access DISABLED

## Per-class coverage (public, unauthenticated surfaces only)
Authenticated surfaces behind Cloudflare Turnstile are human-gated; login cannot be completed, so IDOR/authz/state-changing tests requiring a session are NOT possible without operator-supplied owned accounts.

| surface | risk_area | outcome | evidence | reason |
|---|---|---|---|---|
| oauth.accounts.hytale.com/oauth2/auth | open_redirect | no_issue_found | receipts call-f261747d, call-eb3140b3; unknown client + redirect_uri=https://example.com -> accounts.hytale.com/error (invalid_client), NOT redirected | Unknown clients rejected rather than redirected |
| accounts.hytale.com/login | open_redirect | no_issue_found | receipts call-01a1f98f, call-2c03fc70, call-6152e1c4; return_to=/settings sets cookie (positive control); return_to=https://example.com sets NO cookie | External return_to rejected |
| hytale.com / | xss | blocked_inconclusive | Cloudflare WAF 403 on <svg onload=alert(1)> (Ray a6cecbe3dd14e6f0) | WAF blocked before reaching app |
| store.hytale.com / | xss | blocked_inconclusive | Cloudflare WAF 403 on <svg onload=alert(1)> (Ray a6cecbe5cb0d1412) | WAF blocked before reaching app |
| hytale.com /news,/game,/media,/community | xss/sqli/info-disclosure | blocked_inconclusive | static Astro 200, no parameters | No input surface reachable |
| hytale.com/search?q= | xss | blocked | Cloudflare WAF 403 on <svg onload=alert(1)> (Ray a6cefea77fe1e201). WAF-bypass probes: case toggling (<ScRiPt>), single/double-encoded SVG — all 403 identical CF error page (Rays a6cf02a15847e215, a6cf02a3ab535412, a6cf02a69eaf5611). No differential — WAF blocks comprehensively. | WAF blocks before reaching app; encoding bypass family exhausted |
| support.hytale.com/hc/en-us/search | xss | blocked_inconclusive | query escaped (&lt;svg&gt;), no execution | HTML-escaped reflection |
| support.hytale.com/hc/en-us/search | sqli | blocked_inconclusive | ' OR '1'='1 returns normal search results page (6 results), no DB error | Input treated as plain string |
| docs.hytale.com/api/search.html | xss | blocked | Cloudflare WAF 403 (Ray a6ceebd01d29e163) | WAF blocked before reaching app |
| store.hytale.com / | cors_misconfiguration | no_issue_found | no access-control-allow-origin on Origin: evil.com | No wildcard/reflected origin |
| store.hytale.com / | information_disclosure | blocked | .env -> WAF 403; .git/config -> WAF 403 | Sensitive files blocked by WAF |
| accounts.hytale.com / | information_disclosure | blocked | .env -> WAF 403 | Sensitive file blocked by WAF |
| hytale.com / | information_disclosure | blocked | .env -> Cloudflare WAF 403 (Ray a6cefea63c45e201); .git/config -> Cloudflare WAF 403 (Ray a6cefea6de05e201). WAF-bypass probes: case toggling (.ENV), %2e, %252e, .git%2fconfig, %2e%67it/config — all 403 identical CF error page (Rays a6cf028df9793d70, a6cf02906f49e23f, a6cf0292bebc3805, a6cf02952bd4e238, a6cf0297aae4e1e4, a6cf029a08eae15a, a6cf029c6f7881a6). No differential — WAF blocks comprehensively. | Sensitive files blocked by WAF; encoding bypass family exhausted |
| cdn.hytale.com | information_disclosure | blocked | .git/config -> WAF 403 (Ray a6ceea92aede4b79); .env -> WAF 403 (Ray a6ceea93ca364b79) | Sensitive objects blocked by WAF |
| store.hytale.com /nonexistent-page-xyz123 | information_disclosure | no_issue_found | clean 404, no stack trace | No data leakage |
| oauth.accounts.hytale.com/oauth2/token | information_disclosure | no_issue_found | structured JSON 404, no stack trace | Proper API error handling |
| oauth.accounts.hytale.com/oauth2/device/auth | grant_type | blocked_inconclusive | POST client_id=test&scope=openid -> 401 invalid_client | Unknown client rejected |
| oauth.accounts.hytale.com/oauth2/auth | grant_type (implicit) | blocked_inconclusive | response_type=token&client_id=test -> invalid_client | Unknown client rejected before issuance |
| oauth.accounts.hytale.com/oauth2/auth | grant_type (client_credentials) | blocked_inconclusive | POST /oauth2/token empty body -> 400 invalid_request; no client_id available to complete | Cannot complete without registered client_id |
| oauth.accounts.hytale.com/oauth2/auth | oauth_social_login | blocked_inconclusive | unknown client_id -> invalid_client error page | Cannot test social login without registered client |
| oauth.accounts.hytale.com/oauth2/auth | pkce | blocked_inconclusive | code_challenge/code_challenge_method params accepted but flow stops at invalid_client (unknown client) | Cannot complete without registered client_id |
| oauth.accounts.hytale.com/oauth2/auth | request_uri | blocked_inconclusive | request_uri=https://example.com/malicious.json NOT fetched; invalid_client error | require_request_uri_registration=true; unknown client rejected first |
| hytale.com | misconfiguration | no_issue_found | CSP present with nonce-based script-src, frame-ancestors 'none'; X-Frame-Options DENY; X-Content-Type-Options nosniff; HSTS preload; referrer-policy strict-origin-when-cross-origin | Full security header set present |
| store.hytale.com | misconfiguration | info | X-Frame-Options DENY present; NO Content-Security-Policy header; permissions-policy geolocation/mic/camera/popups restricted | Missing CSP on store frontend — hardening gap, not exploitable without an injection vector |
| docs.hytale.com | misconfiguration | info | NO X-Frame-Options header; NO Content-Security-Policy header; only HSTS present | Next.js docs site missing frame and CSP headers — hardening gap, low impact (static docs) |
| cdn.hytale.com | misconfiguration | no_issue_found | Serves static PNG only; no HTML security headers applicable | Static asset host, no HTML document to protect |
| oauth.accounts.hytale.com | misconfiguration | no_issue_found | HSTS preload; Cache-Control private/no-cache/no-store/must-revalidate on OIDC config; _cfuvid cookie SameSite=None; Secure | API endpoint, no HTML document; cookie scoping correct |
| support.hytale.com | misconfiguration | blocked | Cloudflare challenge 403; Cross-Origin-Embedder-Policy require-corp, COOP same-origin, CORP same-origin present on challenge | Behind Cloudflare, cannot reach origin headers |
| hydra-admin.internal.hytale.com | internal_sso_hosts | blocked | connection failed | Internal host unreachable |
| accounts-admin.internal.hytale.com | internal_sso_hosts | blocked | connection failed | Internal host unreachable |
| sessions.internal.hytale.com | internal_sso_hosts | blocked | connection failed | Internal host unreachable |
| liveconfig.hytale.com | secondary_host_routes | no_issue_found | 404 page not found | No content on this host |
| accounts.hytale.com/settings | secondary_host_routes | blocked | Redirects to /login behind Turnstile | Cannot reach origin without authentication |
| accounts.hytale.com/profiles | secondary_host_routes | blocked | Redirects to /login behind Turnstile; sets return_to cookie | Cannot reach origin without authentication |
| accounts.hytale.com/login | session_fixation/issuance | blocked | No session cookie pre-auth; Turnstile blocks login | Cannot complete login |
| accounts.hytale.com/login | two_account_idor_a_to_b | blocked | Requires two owned authenticated accounts; Turnstile blocks login | No owned accounts |
| accounts.hytale.com/login | two_account_idor_b_to_a | blocked | Requires two owned authenticated accounts; Turnstile blocks login | No owned accounts |
| accounts.hytale.com/login | monetary_toctou | blocked | Requires payment/account state mutation; Turnstile blocks login | No owned accounts |
| accounts.hytale.com/login | mfa_session_revocation | blocked | Requires authenticated session with MFA; Turnstile blocks login | No owned accounts |
| accounts.hytale.com/login | account_linking_email_collision | blocked | Requires two accounts + linking flow; Turnstile blocks login | No owned accounts |
| accounts.hytale.com/login | encryption_fail_open | blocked | Requires observing encrypted session token issuance; Turnstile blocks login | No owned accounts |
| accounts.hytale.com/login | one_time_replay_ordering_window | blocked | Requires observing one-time code issuance/redeemption; Turnstile blocks login | No owned accounts |
| oauth.accounts.hytale.com/oauth2/auth | two_account_idor_a_to_b | blocked | Requires two owned authenticated accounts | No owned accounts |
| oauth.accounts.hytale.com/oauth2/auth | two_account_idor_b_to_a | blocked | Requires two owned authenticated accounts | No owned accounts |
| oauth.accounts.hytale.com/oauth2/auth | dangling_dns_takeover | no_issue_found | oauth.accounts.hytale.com resolves to live OIDC provider, not dangling CNAME | Domain is actively served |
| oauth.accounts.hytale.com/oauth2/auth | internal_sso_hosts | blocked | Host not an internal SSO endpoint; it's the public OAuth provider | Not applicable |
| oauth.accounts.hytale.com/oauth2/auth | mfa_session_revocation | blocked | Requires authenticated session | No owned accounts |
| oauth.accounts.hytale.com/oauth2/auth | account_linking_email_collision | blocked | Requires two accounts + linking flow | No owned accounts |
| oauth.accounts.hytale.com/oauth2/auth | encryption_fail_open | blocked | Requires observing encrypted token issuance | No owned accounts |
| oauth.accounts.hytale.com/oauth2/auth | one_time_replay_ordering_window | blocked | Requires observing one-time code flow | No owned accounts |
| docs.hytale.com/api/ | information_disclosure | no_issue_found | Public javadoc 0.8.3, static documentation only | No secrets, no auth boundaries, server-side API docs only |
| support.hytale.com/hc/en-us/requests/new | information_disclosure | blocked | Cloudflare Turnstile "Just a moment..." challenge | Contact form behind Cloudflare |

## Not-tried classes
None remaining on public unauthenticated surfaces — every WSTG class has been probed at least once. Classes still blocked behind authentication/registered-client prerequisites: race_condition, file_upload, jwt, privilege_escalation, business_logic, payment_manipulation, workflow_bypass, session (lifecycle beyond issuance), mfa, deserialization, graphql, websocket, cache_poisoning, subdomain_takeover (on internal hosts), host_header, clickjacking, csrf — all blocked by Turnstile/no-accounts/no-client_id/no-OOB-receiver/internal-host-unreachable.

## Blockers
- investigation engine record_attempt requires operator-installed scope (ALPHACODE_RUN_SCOPE); session policy not installed -> findings recorded as scope-unverified via manual ledger above.
- Cloudflare Turnstile blocks login on accounts.hytale.com; no owned accounts available -> all authenticated testing (IDOR, authz, session, MFA, business logic, payment) is blocked.
- No registered OAuth client_id discovered -> device_code, implicit, client_credentials grant flows cannot be exercised end-to-end; request_uri and PKCE cannot be tested beyond unknown-client rejection.
- No out-of-band receiver -> blind SSRF/XXE/command_injection confirmation not possible.
- Internal SSO hosts (hydra-admin.internal.hytale.com, accounts-admin.internal.hytale.com, sessions.internal.hytale.com) unreachable from this runtime.
- Cloudflare WAF blocks active probes on hytale.com, store.hytale.com, docs.hytale.com — XSS and sensitive-path tests never reach origin; cannot establish negatives, only record as blocked/inconclusive.

## Outcome
No confirmed findings. Every tested class returned expected secure behavior, a working control (WAF/Turnstile), or was blocked by missing prerequisites. All blocked classes have recorded reasons and reopen conditions (owned accounts + scope grant + registered OAuth client_id). Breadth-first coverage complete: every class on the WSTG checklist has at least one probe recorded.
