---
name: pack-auth
description: Decision pack for authentication and session lifecycle — login, MFA, recovery, remember-me and invalidation gates, proof and ledger states above hunt-auth-bypass.
---

# Pack: Authentication & Session Lifecycle

This pack is the decision layer for proving who you are and how long
that proof lasts. `hunt-auth-bypass`, `hunt-session`, `hunt-mfa`,
`hunt-otp`, and `hunt-account-recovery` own technique; this file owns
claim thresholds across the lifecycle. Object authorization belongs to
`pack-idor`, federated flows to `pack-oauth`, token format attacks to
`pack-jwt`. Load the relevant hunt skills with this pack.

Decision summary:

| Question | Answer rule |
|---|---|
| Login error differs by user existence? | Enumeration lead; severity needs a chain. |
| MFA can be skipped by direct URL? | Finding only if session gains full privilege. |
| Session survives password change? | Finding scaled by which sessions survive. |
| Reset token predictable? | Prove against your fixture's tokens only. |
| Rate limit absent on login? | Policy-dependent; never brute-force to prove it. |

## 1. Scope & safety gate

- All credential, MFA, and recovery experiments run against accounts
  you created for this engagement. No credential stuffing, no password
  spraying, no trying leaked or default credentials against real
  accounts; seeded/default account checks only where program scope
  explicitly invites them and the account is clearly a test fixture.
- Brute-force proof is bounded: a small, named number of attempts
  against your own fixture to characterize throttling, stopping well
  before lockout harm to shared infrastructure. Absence of lockout is
  argued from response behaviour, not demonstrated by volume.
- Recovery flows: reset links/codes only for your mailboxes/numbers.
  Never trigger resets, OTPs, or MFA prompts for identifiers you do
  not own — that is harassment-shaped traffic, not testing.
- Session experiments use your own sessions; do not fixate, hijack, or
  replay any session you did not establish.
- Timing/enumeration probes: low volume, your identifiers plus clearly
  nonexistent ones; do not enumerate real user bases.
- If a bypass lands you in an account that is not your fixture, stop
  immediately, do not explore, record minimal facts, report.
- Respect program rules on auth testing windows, test-account
  provisioning, and excluded surfaces (SSO-only tenants, admin portals).

Gate output: fixture accounts and roles, permitted attempt budget,
recovery channels you control, excluded auth surfaces.

## 2. Threat model & invariant

Invariant: every transition to an authenticated or more-privileged
state requires fresh proof bound to that account and that transition;
sessions are unguessable, scoped, revocable, and die when the
credentials or risk posture that created them change.

Lifecycle stages, each with its own invariant:

- Registration: identity claims (email/phone) verified before they
  become recovery or login identifiers; no pre-hijacking of accounts
  registered by someone else first.
- Login: credential check is constant-shape (no enumeration oracle),
  throttled, and MFA is a gate on privilege, not a UI step.
- MFA enrollment/challenge: enrollment requires authenticated proof;
  challenge cannot be skipped, replayed, or downgraded to a weaker
  factor silently; recovery codes are single-use and hashed.
- Session issuance: token entropy, cookie flags, binding expectations,
  fixation resistance (new token after login and privilege change).
- Session lifetime: idle/absolute expiry, remember-me scope and
  rotation, concurrent-session policy.
- Step-up: sensitive actions (email/password/MFA change, payout,
  API-key creation) require recent re-authentication.
- Recovery: reset tokens single-use, expiring, bound to account,
  invalidated on use and on password change; recovery does not bypass
  MFA policy silently.
- Invalidation: logout, password change, MFA reset, admin disable, and
  "sign out everywhere" actually kill server-side sessions/tokens.
- Account linking/merging: proving control of both identities before
  merge; no merge by email-match alone (federated detail in
  `pack-oauth`).

Attacker model: unauthenticated internet user, or low-privilege user
attacking their own session boundaries, seeking another account or
persistence beyond credential changes. Insider/admin abuse is out of
model unless the program says otherwise.

## 3. Surface inventory (where it hides, signals)

Inventory transitions, not pages. For each: proof required, token
issued, lifetime, invalidation triggers.

Surfaces:

- Registration, email/phone verification, invite acceptance.
- Login (web, mobile, API, legacy), magic-link login, QR login.
- MFA: TOTP, SMS/voice, email codes, push, WebAuthn/passkeys,
  recovery codes, trusted-device cookies.
- Password reset, account recovery, support-assisted recovery flows.
- Session management: device list, sign-out-everywhere, API tokens,
  personal access tokens, app passwords.
- Remember-me, persistent cookies, refresh-token rotation (format
  attacks in `pack-jwt`, lifecycle here).
- Step-up prompts on sensitive settings; sudo-mode windows.
- Account deletion, deactivation, reactivation; email change with
  re-verification; username change and old-identifier reuse.
- SSO enforcement: password login still enabled for SSO tenants,
  break-glass accounts, domain-claim flows.
- Legacy/basic-auth endpoints, service accounts, webhook secrets used
  as bearer credentials.

Signals: auth state carried in client-writable storage; MFA enforced
by frontend routing; reset tokens in URLs without expiry evidence;
sessions that survive in a second browser after password change;
enumeration-shaped errors; OTP length/attempt policy visible in UI;
"trusted device" cookies with long lifetimes and no rotation.

Prioritize: recovery > MFA gate > session invalidation > step-up >
enumeration. Enumeration alone rarely pays; it multiplies other bugs.

## 4. Detection workflow (ordered experiments, controls)

Fixtures: account A with MFA enrolled, account B without, both yours;
two browser profiles per account to hold parallel sessions; mailbox
and, where relevant, phone number you control.

Ordered experiments:

1. Baseline lifecycle: register, verify, login, MFA, logout; record
   tokens issued at each step (names, flags, lifetimes, rotation).
2. Enumeration shape: existent vs nonexistent identifier on login,
   reset, registration; compare message, status, timing, and
   downstream effects (email sent only to your fixture).
3. Throttling characterization: small bounded failed-attempt series on
   fixture A; record delays, CAPTCHA, lockout, alerting. Stop at the
   budget from the gate.
4. MFA gate: password-only session attempts direct access to
   authenticated API/UI routes; token from pre-MFA stage replayed
   against full-privilege endpoints; MFA code replay, expired code,
   code from account B used on A, attempt budget on codes.
5. Session fixation/rotation: token before login vs after; after MFA;
   after password change; after role change. Fixation test uses your
   own pre-set value in your own browser.
6. Invalidation matrix: establish sessions S1/S2; then logout S1,
   change password, reset via recovery, disable MFA, sign-out-
   everywhere; after each, test surviving sessions and API tokens.
7. Remember-me: scope (what it can do without password), lifetime,
   rotation on use, invalidation on password change, binding to
   device signals if claimed.
8. Recovery: token entropy/length, expiry, single-use, reuse after
   password change, binding to account, MFA requirement after reset,
   session invalidation on reset, host-header influence on reset link
   (your mailbox only).
9. Step-up: sensitive action with old session, after step-up window
   expiry, via API without UI prompt, via remember-me session.
10. Registration/pre-hijack: register with unverified email, then
    simulate owner arriving via verification/SSO with your second
    fixture identity; check who controls the merged account.

Controls: each "bypass" retested from clean profile; privilege proven
by an authenticated action, not by page rendering; clock/expiry claims
measured, not assumed from cookie attributes alone.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by invariant tested; concrete technique in the hunt skills.

- Enumeration differentials: identifier existence across login/reset/
  register, message/status/timing, with nonexistent controls.
- Throttle probes: bounded failure series, distributed-source
  behaviour only if program allows and only against fixtures.
- MFA skip probes: direct-route access with pre-MFA token, API calls
  omitting the MFA step, state parameter tampering in your own flow,
  downgrade to weaker factor, recovery-code reuse.
- OTP probes: replay, expiry window, attempt budget, code binding to
  account/session, leading-zero/type handling — all on your codes.
- Session probes: fixation with self-set value, token entropy sampling
  from your own sessions, cookie flag audit, concurrent-session and
  lifetime measurement.
- Invalidation probes: the matrix in workflow step 6, including API
  tokens, refresh tokens, remember-me, trusted-device cookies.
- Recovery probes: token reuse/expiry/binding, reset-link host
  influence to your mailbox, MFA-after-reset policy, enumeration via
  reset responses.
- Step-up probes: sensitive actions from aged/remember-me/API sessions.
- Linking probes: email-change to address you control, merge/link
  attempts between your two fixtures without dual proof.

Forbidden in this pack: credential stuffing/spraying, OTP bombing,
reset triggering for others, session hijacking of real users, MFA
fatigue/push spam, social engineering of support. If proof would need
any of these, the cell parks with the reason named.

## 6. Proof packet (exact artifacts required to claim)

- Fixture statement: accounts used, MFA state, roles, that every
  identity involved is yours.
- Transition map: the exact stage where proof was skipped, weakened,
  or not invalidated, with request/response transcripts (tokens
  redacted, but token identity across steps shown by hash/label).
- Privilege evidence: authenticated action performed with the
  bypassed/ surviving session (read own profile, change own setting),
  not merely a page loading.
- Baseline contrast: correct behaviour where it exists (e.g. logout
  kills S1 but password change leaves S2 alive).
- Measurements: attempt counts for throttling claims, token length/
  entropy observations for predictability, expiry windows measured.
- Victim model: what an attacker needs (password only, old session,
  reset link, nothing) and what they gain.
- Cleanup: fixtures' passwords/MFA restored, sessions revoked, test
  accounts noted for triage.

Claims phrased as lifecycle failures ("password change does not
invalidate other sessions") with the matrix attached outperform
generic "auth bypass" labels and survive triage scrutiny.

## 7. False-positive guards (look-alikes and how to kill them)

- MFA "skip" that lands in a restricted session able to do nothing
  sensitive. Kill: privilege evidence step; restricted-by-design is
  correct behaviour.
- Session survives password change by documented design with user
  notification and device list control. Kill: check product policy;
  may still be low if sensitive actions step up.
- Enumeration via registration ("email already taken") that the
  product accepts as UX trade-off. Kill: severity honesty; chain or
  informative unless program lists it.
- Long session lifetime with rotation and revocation working. Kill:
  lifetime alone is policy, not vulnerability, absent fixation or
  invalidation failure.
- OTP attempt budget enforced per code but new codes issuable freely.
  That is a real composition flaw; prove issuance+attempt math on
  fixture, do not just assert.
- Reset token in URL flagged automatically. Kill: expiry, single-use,
  and binding decide; URL carriage alone is common and often accepted.
- Timing differences from caching or mail-queue variance. Kill:
  repeated interleaved measurements before claiming an oracle.
- "Remember me" doing exactly what its label promises. Kill: scope
  test — full privilege including step-up actions is the flaw, not
  persistence itself.
- Support recovery requiring identity proof you cannot simulate.
  Parked, not negative and not a finding.

## 8. Severity & impact calibration

- Critical: unauthenticated full account takeover (recovery token
  forgery/predictability, MFA gate absent for password-only attacker
  with phished password is high; without password is critical),
  pre-hijack yielding victim account control.
- High: MFA bypass with valid password, recovery bypassing MFA,
  session fixation exploitable via link, reset-token reuse/host
  poisoning to attacker mailbox (proven to your mailbox).
- Medium: invalidation failures (password change/reset leaves sessions
  or API tokens alive), step-up missing on sensitive actions,
  remember-me full-privilege scope, OTP budget composition flaw.
- Low: enumeration with credible chain, throttling weakness with
  strong passwords/MFA assumed, long lifetimes, missing cookie flags
  with limited exposure, logout not invalidating server-side where
  token expiry is short.
- Informative/none: policy-accepted enumeration, documented session
  persistence with controls, restricted pre-MFA sessions.

Modifiers: attacker prerequisites (nothing > identifier > password >
old session), MFA presence in the victim population, admin account
applicability (argued, not tested on real admins), notification to
victim (reduces stealth, not impact). Rate the transition gained, not
the cleverness of the skip.

## 9. Chaining (what it combines with)

- Enumeration + throttling weakness + password policy weakness:
  composition argued with fixture measurements, never demonstrated by
  volume against real accounts.
- Session invalidation failure + XSS/session theft lead: persistence
  after victim rotates credentials (XSS proof via `pack-xss`).
- Recovery flaw + MFA-after-reset absence → full takeover chain.
- Email-change without re-verification + recovery → takeover; prove
  between fixtures.
- Pre-hijack registration + SSO linking (`pack-oauth`) → victim
  lands in attacker-prepared account.
- JWT lifecycle flaws (refresh reuse, no revocation) → session
  persistence; format proof in `pack-jwt`, lifecycle claim here.
- IDOR on session/device management → revoke or inspect others'
  sessions; authorization root cause in `pack-idor`.
- Step-up absence + CSRF on sensitive action: session age is the
  multiplier; each bug proven separately.

Chain discipline: prerequisites stated per link; no chain may require
attacking a real user's credentials or inbox to demonstrate.

## 10. Remediation & retest verification

Expected fix shapes:

- Server-side MFA gate: pre-MFA token scoped to the challenge only,
  full session issued after factor verification.
- Session rotation on login, MFA, password/role change; server-side
  revocation lists or short-lived tokens with revocable refresh.
- Invalidation on password change/reset, MFA reset, sign-out-
  everywhere, covering API tokens and remember-me/trusted-device.
- Recovery tokens: high entropy, hashed at rest, single-use, short
  expiry, account-bound, MFA policy preserved after reset.
- Uniform auth responses and throttling with alerting; OTP attempt
  and issuance budgets composed, codes bound to session/account.
- Step-up for sensitive actions with a bounded sudo window.
- Verified-identifier requirement before recovery/login use; safe
  account-linking with dual proof.

Retest: rerun the invalidation matrix and MFA-gate probes on fresh
fixtures; confirm legitimate login/MFA/recovery still work, including
recovery-code and trusted-device paths; check notifications fire.
Partial fixes are common — password change fixed, reset path not —
so every transition in the original packet is retested individually
and ledgered separately.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: lifecycle transition × surface (web/mobile/API/legacy) ×
account state (MFA on/off, SSO/password). Invalidation gets one row
per trigger × token type.

States:

- `confirmed`: proof packet complete for that transition.
- `negative`: workflow run with fixtures and controls; gate held,
  invalidation verified by attempted reuse.
- `lead-oracle`: enumeration/timing differential without chain.
- `policy-accepted`: behaviour confirmed but product/program treats
  it as intended; recorded so it is not re-hunted.
- `parked-fixture`: needs SSO tenant, phone factor, admin account, or
  support-flow access you cannot provision; name the blocker.
- `parked-policy`: attempt budget or program rules prevent the probe
  volume needed; cite rule.
- `untested`: transition inventoried, not exercised.
- `out-of-scope`: excluded surface; cite rule.

Coverage summary: counts per state plus the invalidation matrix with
untested cells visible. "Auth covered" requires recovery, MFA gate,
and invalidation rows resolved for the primary surface, with parked
blockers named — a login-page check is not auth coverage.
