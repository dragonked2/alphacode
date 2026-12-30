---
name: pack-session
description: Session decision pack — prove fixation, lifecycle, cookie-scope, and revocation failures with your own sessions, or close them with rotation controls.
---

# Pack: Session (decision layer)

Companion to `hunt-session`, which catalogs session attacks. This
pack decides whether session identifiers are issued, rotated, scoped,
expired, and revoked correctly across the full lifecycle — because
most session findings are lifecycle gaps (no rotation at login, no
revocation at logout/password change) rather than guessable tokens.
Every experiment uses sessions you created for accounts you own.

## 1. Scope & safety gate

- Your own accounts and sessions only. Fixation experiments fixate a
  session you then log into yourself; never plant a session id on
  another user.
- Token entropy is assessed from tokens issued to you (length,
  structure, encoding); no guessing attempts against live sessions.
- Concurrent-session and device-list experiments use your accounts
  and browsers.
- Revocation tests (logout, password change, "sign out everywhere")
  run on throwaway accounts where possible; keep a recovery path so
  the rig survives its own experiments.
- Stop conditions: a session artifact belonging to another user
  appears (do not use it; record metadata, disclose), or experiments
  begin invalidating sessions beyond your accounts.

## 2. Threat model & invariant

The session identifier is a bearer credential: whoever presents it
is the account, within its scope and lifetime. Security is lifecycle
discipline.

Invariants to test:

> (a) Identifiers are unguessable and issued only by the server.
> (b) The identifier rotates at every privilege transition: login,
> MFA completion, role elevation, password change.
> (c) Logout, password change, and explicit revocation invalidate
> sessions server-side, promptly, everywhere (web, API, sockets).
> (d) Cookie scope is minimal: host-only or narrow domain, Secure,
> HttpOnly where script access is unneeded, SameSite matched to flow.
> (e) Idle and absolute lifetimes bound exposure; sensitive actions
> may require fresher authentication than the session age.
> (f) Concurrent-session policy matches product claims (device list,
> sign-out-everywhere actually works).

Failure shapes: fixation (attacker-chosen id survives login), no
rotation, logout that only clears the cookie, password change that
leaves other sessions alive, over-broad cookie domain enabling
subdomain session theft/fixation, tokens in URLs, JWT sessions that
cannot be revoked before expiry (coordinate with `hunt-jwt`).

## 3. Surface inventory

Inventory session mechanics per client:

- Identifier format and where it travels: cookie name/attributes,
  bearer token, URL parameter (flag immediately), local storage.
- Issuance points: anonymous session, post-password/pre-MFA,
  post-login, post-elevation — and whether the value changes at each.
- Lifetime: idle timeout, absolute timeout, remember-me extension,
  refresh-token rotation for API/mobile clients.
- Revocation surfaces: logout, sign-out-everywhere, password change,
  email change, MFA change, admin revoke, account deletion.
- Cookie scope: domain attribute, path, SameSite, Secure, HttpOnly,
  prefixes (`__Host-`/`__Secure-`).
- Subdomain landscape: which subdomains can set cookies for the
  parent domain (fixation/theft position), user-content subdomains.
- Session inventory UI: device list accuracy, per-session revoke.

Rig: two accounts, multiple browser profiles, captured identifiers
at each lifecycle stage (values redacted in notes to prefixes), and
a representative authenticated API call as the session-validity oracle.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline lifecycle (control).** Record identifier at anonymous,
   post-password, post-MFA, post-login stages; confirm validity
   oracle works at each stage only as intended.
2. **Rotation at login.** Pre-login identifier must differ from
   post-login and the old value must be invalid. Repeat at MFA
   completion and role elevation if applicable.
3. **Fixation.** Obtain a fresh anonymous identifier, set it in a
   second browser profile, log in as your account there. If the
   fixated value becomes the authenticated session (unchanged), and
   the first profile can then use it, fixation is proven — entirely
   within your accounts.
4. **Server-issued only.** Present an invented identifier value at
   login; server must replace it, not adopt it. Adoption is fixation
   without needing an anonymous session.
5. **Logout invalidation.** Capture identifier, log out, replay the
   identifier against the oracle. Cookie clearing without server
   invalidation fails invariant (c).
6. **Password-change revocation.** Two live sessions for your
   account; change password in one; test the other. Also test the
   changing session's own rotation. Repeat logic for email/MFA change
   and sign-out-everywhere.
7. **Idle/absolute lifetime.** Observe expiry behavior within
   practical windows; where lifetimes are long, record configured/
   cookie expiry evidence rather than waiting. Do not claim timeout
   absence beyond what was observed.
8. **Cookie scope audit.** Attributes per cookie; domain scope vs
   subdomain landscape; whether a sibling subdomain you control (if
   in scope) can set a parent-domain cookie that the app accepts.
9. **Token placement.** Identifiers in URLs, referrer leakage to
   external links from authenticated pages, tokens in local storage
   vs HttpOnly cookies (XSS exposure argument, coordinated with the
   XSS surface).
10. **Concurrent-session policy.** Exceed stated device/session
    limits with your profiles; check device list accuracy and
    per-session revoke effect via oracle.
11. **API/socket consistency.** Revocation and rotation checked on
    API tokens and live WebSocket connections, not only web cookies
    (coordinate with `pack-websocket`).

Decision rule: each invariant gets a verdict from oracle evidence —
identifier accepted or rejected after the transition — never from
cookie presence alone.

### Edge cases that change the verdict

- **Session upgrade via remember-me:** remember-me token silently
  minting full sessions without step-up for sensitive actions is a
  lifetime finding; test action matrix from a remembered session.
- **Cross-subdomain session acceptance:** identifier issued by one
  subdomain accepted by another with different sensitivity (admin
  vs app) is scope failure; your accounts on both sides decide.
- **WebSocket session pinning:** socket authenticated once and never
  re-checked after password change; coordinate revocation timing
  with `pack-websocket`.
- **API token vs session confusion:** session cookie accepted as API
  bearer (or reverse) widens CSRF and theft impact; test each
  artifact against the other's surface with your account.
- **Anonymous-to-authenticated data merge:** cart/preferences merged
  at login can carry attacker-planted state into the account;
  fixation-adjacent, judged by what state survives.
- **Session id in error/analytics paths:** identifiers logged or sent
  to analytics from your session are exposure notes; do not hunt
  logs you cannot legitimately access.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are your own identifiers presented at lifecycle boundaries.

- **Fixated identifier:** anonymous id planted in your second
  profile before your login.
- **Invented identifier:** attacker-chosen value presented at login.
- **Pre-transition replay:** post-password/pre-MFA id replayed after
  full login.
- **Post-logout replay:** captured id after logout.
- **Sibling-session replay:** other session's id after password
  change / sign-out-everywhere.
- **Parent-domain cookie plant:** from a subdomain you control, where
  scope permits.
- **URL-carried identifier:** session in query string, referrer
  behavior to your canary page.
- **Stale-session sensitive action:** aged session attempting
  step-up-class actions (coordinate with `pack-mfa`).

Out of bounds: guessing/brute-forcing identifiers, using any
identifier not issued to you, and session planting on real users.

## 6. Proof packet

- Rig: accounts, profiles, clients; identifier stage table (prefixes
  only, lengths, attribute sets).
- Per-invariant verdicts with oracle request/response evidence and
  timestamps for revocation windows.
- Fixation sequence step-by-step within your accounts, if claimed.
- Cookie attribute table and subdomain-scope reasoning.
- Lifetime evidence: observed expiries or cookie/config values,
  with observation bounds stated.
- Cleanup: sessions revoked, passwords restored, devices signed out.

## 7. False-positive guards

- **Cookie cleared ≠ session invalidated**, and vice versa: judge by
  oracle replay, not browser state.
- **Remember-me longevity** is a feature; the findings are
  non-revocation, non-rotation, and scope failures around it.
- **JWT statelessness:** short-lived access tokens with rotating
  refresh may be acceptable; claim revocation failure proportional
  to actual token lifetime evidenced.
- **SameSite=Lax session cookies** are standard; severity needs a
  concrete cross-site or subdomain position, not attribute dislike.
- **Device list cosmetics:** inaccurate labels are low; revoke that
  does not invalidate is the finding.
- **Anonymous session continuity** across login for cart/preferences
  is fine if the authenticated identifier rotates and the old value
  loses privilege.

## 8. Severity & impact calibration

- **Critical:** fixation with a realistic planting vector (subdomain
  cookie setting, URL session ids), revocation failure leaving full
  sessions alive after password change at scale.
- **High:** no rotation at login/MFA, logout without invalidation,
  sign-out-everywhere ineffective, over-broad cookie domain with
  user-content subdomains.
- **Medium:** long absolute lifetimes without step-up for sensitive
  actions, tokens in URLs on low-sensitivity flows, concurrent-
  session policy unenforced.
- **Low:** attribute hardening (missing prefixes, SameSite choices
  without a position), device-list inaccuracies.
- Calibrate on attacker prerequisites: fixation needs a planting
  vector; revocation failure needs prior session theft. State the
  prerequisite chain honestly — these are force multipliers, and
  reports that hide the prerequisite get downgraded.

## 9. Chaining

- **Fixation + login CSRF:** victim logs into fixated session;
  cross-reference `pack-csrf`.
- **Subdomain XSS/cookie plant → session fixation/theft:** cookie
  domain scope is this pack's link; the subdomain bug is reported
  with it.
- **Revocation failure + credential compromise:** password change
  that does not evict attacker sessions defeats incident response;
  the joint story is the severity.
- **Session in URL + open redirect/referrer:** identifier leakage to
  external destinations; coordinate with `pack-open-redirect`.
- **Pre-MFA session + session lifecycle:** pending-state identifiers
  surviving into full sessions; coordinate with `pack-mfa`.

## 10. Remediation & retest verification

Expected fixes: server-issued unguessable ids; rotation at every
privilege transition with old-value invalidation; server-side
revocation on logout/credential change/sign-out-everywhere,
propagated to API and sockets; minimal cookie scope with Secure/
HttpOnly/SameSite and host prefixes; bounded idle/absolute lifetimes;
refresh-token rotation with reuse detection.

Retest protocol:

1. Baseline login/logout flows work per client.
2. Fixation and invented-id probes now yield rotated, server-issued
   ids; planted values invalid.
3. Post-logout and sibling-session replays rejected.
4. Cookie attributes re-audited.
5. API/socket revocation spot-checked.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-fixation` | Planted/invented id became authenticated session | Two-profile sequence |
| `confirmed-no-rotation` | Id unchanged across privilege transition | Stage table + oracle |
| `confirmed-revocation-failure` | Id valid after logout/credential change | Replay evidence, timestamps |
| `confirmed-scope-overbreadth` | Cookie domain enables subdomain position | Attribute table + landscape |
| `lifecycle-holds` | Rotation/revocation verified per client | Per-invariant negatives |
| `policy-note` | Lifetime/attribute hardening only | Config evidence |
| `untested` | Client/flow inventoried, no experiments | — |

Close the class when every client (web, API, mobile, socket) has
lifecycle states; web-cookie testing alone does not close sessions.
