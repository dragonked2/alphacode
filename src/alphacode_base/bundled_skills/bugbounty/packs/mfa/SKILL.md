---
name: pack-mfa
description: MFA decision pack — prove second-factor enforcement, binding, and recovery gaps on your own accounts, or close them with step-up controls.
---

# Pack: MFA (decision layer)

Companion to `hunt-mfa` (and `hunt-otp`, `hunt-passkeys` for factor
specifics). This pack decides whether the second factor is actually
bound to the account, the session, and the sensitive action — the
three bindings whose absence turns MFA into decoration. All
experiments run on accounts you own, with factors you enrolled.

## 1. Scope & safety gate

- Your own accounts only, factors you enrolled, recovery paths you
  trigger for yourself. Never attempt codes against another user's
  account, and never trigger MFA prompts/SMS/calls to anyone else.
- Rate-limit experiments are bounded and pre-planned: a small fixed
  number of wrong-code attempts on your own account to observe
  throttling/lockout behavior. No brute-force runs, no distributed
  guessing, no lockout denial against shared infrastructure.
- Do not weaken your only access path: keep backup codes/session for
  test accounts so a lockout experiment cannot strand the rig.
- Enrollment/removal experiments use throwaway test accounts; a
  successful "remove MFA without step-up" proof is immediately
  re-enrolled and the window noted.
- Stop conditions: prompts arriving for accounts you do not own,
  lockout affecting shared/tenant-wide policy, or any path that
  would require intercepting another person's factor.

## 2. Threat model & invariant

Attacker has the password (phished, reused, reset) but not the
second factor. MFA must ensure password knowledge alone yields no
session and no sensitive action.

Invariants to test:

> (a) No authenticated session or API token is issued before the
> second factor verifies, on any client or endpoint.
> (b) The factor verification is bound to the account and the
> pending-login session it was issued for — codes cannot be replayed,
> swapped between accounts, or reused across logins.
> (c) Sensitive actions (MFA removal, email/password change, payout,
> API keys) require fresh factor verification, not merely an old
> session.
> (d) Recovery and fallback paths are at least as strong as the
> factor they replace.

Failure shapes:

| Shape | Meaning |
|---|---|
| Pre-MFA session usable | Token issued after password works on APIs before factor check |
| Factor not bound | Code from account A accepted for account B, or across sessions |
| Replay | Same code accepted twice within/beyond its window |
| Rate-limit absence | Unlimited guesses against a short code (bounded observation only) |
| Step-up missing | Sensitive action allowed on stale session without fresh factor |
| Weak fallback | Email/SMS fallback, backup-code, or support flow weaker than primary factor |
| Enrollment gap | Attacker with session can enroll own factor without step-up |
| Remember-device abuse | Trusted-device token over-broad, unbound, or never expiring |

## 3. Surface inventory

Inventory every path that creates or elevates a session:

- Login flows per client: web, mobile API, legacy/API-token login,
  SSO-federated login (does the IdP or the SP enforce MFA?).
- Factor types offered: TOTP, SMS/voice, email code, push approval,
  WebAuthn/passkey, backup codes — and which is weakest per account.
- Pending-login state: what cookie/token exists between password and
  factor, and what it can access.
- Sensitive-action list and their step-up behavior; session age
  limits.
- Recovery: backup codes (count, entropy, single-use), account
  recovery flow interaction (see `pack-account-recovery`), support
  reset policy as documented.
- Remember/trust-device mechanics: token lifetime, binding to
  device/IP, revocation on password change.
- Enrollment/change/removal flows and their step-up requirements.

Rig: two accounts you own with MFA enrolled (different factor types
if offered), one without, backup codes recorded, and a password-only
session state captured for API probing.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline (control).** Full login with factor; capture session
   artifacts at each stage: post-password state, post-factor state.
2. **Pre-MFA token usability.** Take the post-password cookie/token
   and call representative APIs (profile read, settings, sensitive
   action). Any success beyond "complete MFA" endpoints breaks
   invariant (a). Test web and API clients separately.
3. **Direct-navigation skip.** After password step, navigate directly
   to post-login URLs / call the session-establishment endpoint
   without the factor step. Server must refuse.
4. **Code binding — cross-account.** Start login for A and B; present
   A's valid code to B's pending session. Acceptance breaks (b).
   Both accounts yours; codes current.
5. **Code binding — cross-session/replay.** Reuse a just-consumed
   code in a fresh login for the same account, inside and after its
   validity window. Single-use must hold even inside the window.
6. **Wrong-code throttling observation.** Pre-planned small number
   of wrong codes on your account; record lockout/backoff/captcha
   behavior and whether the pending session survives. Observation,
   not exhaustion.
7. **Step-up checks.** On an aged session (or fresh session without
   recent factor), attempt MFA removal, email change, API key
   creation on your throwaway account. Fresh factor must be demanded;
   note which actions demand it and which do not.
8. **Enrollment without step-up.** With only a password-authenticated
   (or pre-MFA) state, attempt to enroll a new factor. Success means
   a password-only attacker can cement access.
9. **Fallback strength.** Use the weakest fallback (email code,
   backup code) on your account: check code entropy/length, expiry,
   single-use, rate limiting, and whether fallback use notifies and
   revokes other sessions.
10. **Remember-device scope.** Trust a device, then test the token's
    lifetime, portability to another browser/IP you control, and
    revocation on password/MFA change.
11. **Client divergence.** Repeat steps 2–3 against mobile/legacy API
    login; MFA enforced on web but not API is a common complete bypass.

Decision rule: each invariant gets its own verdict with effect
evidence (API response, session issued, action completed on your
account), not UI appearance.

### Edge cases that change the verdict

- **MFA on password reset completion:** a reset that lands in a
  fully authenticated session without factor check collapses
  recovery and login into one factor; test on your enrolled account.
- **API key creation as MFA bypass:** keys minted in pre-MFA or
  stale sessions often outlive factor changes; check key survival
  after MFA reset on your account.
- **Push approval context:** approval prompts lacking login context
  (location, client) enable blind approval; assess prompt content
  on your own device, never fatigue a real user.
- **Factor removal by support flow:** documented support reset
  policy is reviewed as policy; it is never tested against staff.
- **Time-window codes for sensitive actions:** step-up accepting a
  code from an earlier login window is replay across contexts;
  reuse your consumed code at step-up to test binding.
- **Enrollment grace for new accounts:** indefinite grace that an
  attacker can extend by re-triggering is enforcement failure, not
  onboarding policy.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are session-state manipulations on your accounts; "payload"
here means which artifact is presented where.

- **Pre-MFA artifact replay:** post-password token against post-login
  APIs.
- **Skipped-step navigation:** direct post-login endpoint access from
  pending state.
- **Cross-account code presentation:** A's code in B's pending login.
- **Replayed code:** consumed code in a fresh pending login.
- **Bounded wrong-code series:** fixed small count, throttling
  observation.
- **Stale-session sensitive action:** removal/email/key actions
  without fresh factor.
- **Pre-MFA enrollment attempt:** new factor from pending state.
- **Fallback code lifecycle:** expiry, reuse, and notification
  checks on your backup/email codes.
- **Trusted-device token portability:** token reused from a second
  browser profile you control.

Out of bounds: guessing attacks beyond the bounded observation,
SIM/SS7 anything, push-fatigue against real users, phishing kits or
real-time relay tooling. Relay resistance (WebAuthn origin binding)
is assessed from factor type and configuration, not demonstrated
against people.

## 6. Proof packet

- Rig: accounts, factor types, clients tested.
- Stage artifacts: post-password vs post-factor tokens (redacted),
  with API responses each could obtain.
- Per-invariant verdicts with request/response evidence.
- Throttling observation: attempts made, responses, lockout behavior
  — stated as observation bounds, not "unlimited" claims beyond what
  was tried.
- Step-up matrix: sensitive action × fresh-factor demanded or not.
- Cleanup: factors re-enrolled, trusted devices revoked, backup
  codes regenerated if consumed.

## 7. False-positive guards

- **Pending-state APIs that only complete MFA** are correct design;
  the finding is access beyond completion endpoints.
- **Remember-device skipping MFA on the same device** is the feature;
  portability, lifetime, and revocation failures are the findings.
- **SSO-enforced MFA:** if the IdP enforces the factor and the SP
  correctly requires IdP assertion, absence of SP-side MFA is not a
  gap — verify which side enforces before claiming.
- **Grace periods** (new-device, enrollment deadlines) documented by
  the product are policy; report enforcement failures, not policy
  you dislike, unless the grace is indefinite or attacker-triggerable.
- **Code window tolerance:** TOTP acceptance ±1 step is standard;
  replay inside the window after consumption is the failure.
- **Backup codes working** is intended; reuse, low entropy, or
  unthrottled guessing surface is the failure.

## 8. Severity & impact calibration

- **Critical:** pre-MFA token usable for full session/API access,
  MFA absent on an API client, cross-account code acceptance —
  password alone suffices.
- **High:** step-up missing on MFA removal/email change, enrollment
  from pre-MFA state, replay accepted, fallback materially weaker
  with no throttling observed.
- **Medium:** trusted-device token portable/long-lived, throttling
  weak but present, sensitive actions inconsistently stepped up.
- **Low:** notification gaps on fallback use, metadata leaks about
  factor enrollment, grace-period policy notes.
- Calibrate against the stated threat model: every severity claim
  assumes attacker has the password. If a gap additionally requires
  session theft, say so and discount accordingly.

## 9. Chaining

- **Password reset → MFA gap:** reset flow that also resets or skips
  MFA collapses both factors; coordinate with
  `pack-account-recovery` and report the joint failure once.
- **Pre-MFA session + CSRF:** pending-state actions forgeable
  cross-site; cross-reference `pack-csrf`.
- **Session fixation → MFA:** pending-login state fixable by an
  attacker then completed by victim; hand session specifics to
  `pack-session`.
- **Weak fallback → full bypass:** email-code fallback where email
  change needs no step-up is a loop; document the cycle on your
  account.
- **Enrollment gap → persistence:** attacker-enrolled factor survives
  password change; revocation behavior is part of the proof.

## 10. Remediation & retest verification

Expected fixes: no usable session before factor verification on any
client; codes bound to account + pending session, single-use,
throttled with lockout/backoff; step-up for sensitive actions and
factor management; fallback parity; trusted-device tokens bound,
expiring, revoked on credential change.

Retest protocol:

1. Baseline full login works on each client/factor.
2. Pre-MFA artifacts rejected by post-login APIs.
3. Cross-account and replayed codes rejected.
4. Step-up matrix re-run; previously unguarded actions now demand
   fresh factor.
5. Throttling observation repeated within the same bounds.
6. Fallback lifecycle (expiry/single-use/notification) re-checked.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-pre-mfa-session` | Post-password artifact usable beyond completion | API evidence |
| `confirmed-binding-failure` | Cross-account/replay code accepted | Two-account or replay proof |
| `confirmed-stepup-missing` | Sensitive action without fresh factor | Action matrix |
| `confirmed-weak-fallback` | Fallback below factor strength | Lifecycle evidence |
| `throttling-observed` | Bounded wrong-code behavior recorded | Attempt/response log |
| `enforcement-holds` | All invariants verified per client | Per-invariant negatives |
| `idp-enforced` | MFA at IdP, SP requires assertion | Config + flow evidence |
| `untested` | Flow/client inventoried, no experiments | — |

Close the class when every login client and sensitive action has a
state; web-only testing does not close API clients.
