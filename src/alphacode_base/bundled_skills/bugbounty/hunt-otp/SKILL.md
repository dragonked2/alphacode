---
name: hunt-otp
description: OTP / MFA bypass — response tampering, code brute force, race conditions, null/123456 codes, weak entropy, response leakage, account linking, OTT flows. Pairs with hunt-auth-bypass, hunt-race, credential-attack.
---

# OTP & MFA BYPASS — Advanced Guide

**Core:** OTP/MFA is only as strong as the *verification decision*. Every bypass in the wild reduces to four attack surfaces: (1) the code value, (2) the comparison, (3) the delivery/flow state, (4) the rate limit. Test all four before concluding MFA is solid.

## 1. CODE VALUE ATTACKS

### Null / Predictable / Default Values
```http
POST /api/verify-otp HTTP/1.1
{"otp":""}            ← empty string
{"otp":null}          ← JSON null (deserializes to Option::None treated as "no OTP"?)
{"otp":"000000"}
{"otp":"123456"}
{"otp":"00000"} ... "111111"
```
- Some backends initialize the pending-OTP field as empty/`0000`. If verification is implemented as "input matches stored", an unset field matches empty input.
- Sequential generation: request several OTPs to yourself with different accounts; check for incrementing or timestamp-derived codes (e.g. TOTP-style 30s windows, or `hash(user+minute)`).

### Weak Entropy
```bash
# Request 20 codes for your own account and analyze
for i in $(seq 1 20); do
  curl -sn "https://target/api/resend-otp" | grep -oE "[0-9]{4,8}" 
done
# Look for: PHP rand() (linear), 3-digit space (1000 tries), codes reused across sessions
```

## 2. COMPARISON / RESPONSE ATTACKS

### Response Manipulation (client-side gate)
```javascript
// The API returns {success:false}; the FLOW is gated in JS:
Intercept → change {"success":false} → {"success":true,"user_id":"victim_id"}
```
- Works when the next page is rendered client-side from the response. Confirm server-side: replay the authenticated request directly — if you keep the session and can call `/api/profile`, only the UI was enforcing MFA.

### Code Leakage in Response
```http
POST /api/resend HTTP/1.1 200
{"otp":"847193" ...}   ← code echoed to client (also: verify response to another user's resend with their number)
```
- Also check: password-reset endpoint with `?debug=1`, response to *your own* flow after changing `X-Forwarded-For`, `User-Agent`, or the request body's user id — some templates leak the OTP when the "session" doesn't match a strict server-side check.

### Brute Force (when they removed the limit)
```javascript
// Turbo Intruder: 6-digit space = 1M; 4-digit = 10k is instant
def attempt():
  for code in "0123456789":
    engine.queue(target.req, code, gate=1)
open_gates() → checks 10 codes per TCP burst
```
- Watch for `X-Rate-Limit` headers only counting *windows*, not attempts, and rate limits keyed on IP (rotate via `X-Forwarded-For` when the backend trusts it).

## 3. FLOW / STATE ATTACKS

### Skipping the Second Step
```
1. POST /login {user, pass}  → response: "otp step required", session J S TID
2. WITHOUT verifying OTP, call:  GET /api/user/me   (or any post-auth endpoint)
3. If data returns → the login response already set a *fully privileged* cookie and the OTP step is UI-only.
```
- Variants: response of step 1 contains the *final* token; login sets `authenticated=1`; OTP verify only *renders* a second screen.

### OTP Caching Across Accounts / Flows
```
1. Trigger OTP for EMAIL to own account A
2. Attack flow: request reset for VICTIM, but the OTP for the *victim* is sent to your email because of an account-link bug (email parameter injection: `email=victim%00a@attacker.com`, `email[]`, unicode, plus-addressing, uppercase normalization)
```

### Reset vs Login Flow Confusion
```
Password-reset OTP verified → server rotates session AND clears "must-verify-MFA" flag
→ verify reset OTP (which you can receive), land post-auth, MFA state was satisfied by the WRONG flow's code
```

## 4. RATE-LIMIT & VERIFICATION-BYPASS HEADERS
```http
X-Forwarded-For: 127.0.0.1
X-Originating-IP: 127.0.0.1
X-Remote-Addr: 127.0.0.1
X-Client-IP: 127.0.0.1
X-Host: target.com
CF-Connecting-IP: <another-real-user>  ← only stunning if trusted; do not report as a bug without proof
```
- When a per-account limit exists but per-IP limits are keyed on these headers, rotate them.
- Also try verify endpoint method change (GET/POST/PATCH), content-type flip (json→xml→form), or duplicate body params (`{"otp":"111111","otp":"159753"}`) — some stacks parse the last/first only, while the *limiter* saw the first.

## 5. RACE CONDITION (single-attempt OTP)
```javascript
session.addEventListener('progress', async () => {
  ff.reset(); // punch out the OTP chip once with N parallel verifies
})
```
- Single-use OTPs defeated by sending 5-10 verify requests simultaneously (race window on "mark as used"). Use Turbo Intruder gate mode; pair with `hunt-race`.

## REPORTING CHECKLIST
- Reproduce with curl (no client manipulation required for server-side bugs; client-side gates also count but must show server impact).
- Reset ALL artifacts between tests (new email address, fresh session) so the fix can be differentiated from caching.
- State precisely which layer was bypassed: code generation, code validation, flow control, or rate limiting.
- Show evidence notes: exact code/response pairs — **these must be reproduced in report writing**; no inferred "should work".

## 6. RATE-LIMIT DIMENSIONS (test each key separately)

A limit is only real if it is keyed on the right thing. Enumerate the keys and defeat one at a time:

- **Per-account:** limit counts attempts against the *target account's* pending code. This is the only key that stops brute force of a victim's code. If it is missing, everything else is decoration.
- **Per-IP:** limit counts attempts from one source IP. Defeated by rotation, and by `X-Forwarded-For` spoofing where the app trusts proxy headers (see §4). An IP-only limit is a speed bump, not a control — say so in the report, do not oversell it as a full bypass if per-account also exists.
- **Per-code (per-issuance):** limit resets when a *new* code is requested. Fatal pattern: resend is unlimited → request fresh code → attempt counter resets → unlimited guesses across issuances. Test: burn N attempts, hit resend, burn N more. If the counter restarted, the limit is per-code and the effective limit is zero.
- **Per-session / per-device:** cookie- or fingerprint-keyed. New session = new budget. Test from a clean profile before claiming the account-level limit is absent.
- **Global velocity only:** "1000 verifies/minute across the platform" stops nothing against one account.

DETECTION SIGNALS
- Limit headers/behavior differ between the request-code and verify endpoints (verify is the one that matters; a locked resend with an open verify is the classic miss).
- Lockout message appears but verify still accepts the correct code → the "lockout" is UI copy.
- Counter increments on *failed* attempts only, or on *successful* request-code calls — map exactly what increments it before automating.

## 7. ENTROPY, LIFETIME, AND CROSS-FLOW REUSE

### Entropy and lifetime
- Length is not entropy: a 6-digit code from a seeded PRNG, a timestamp, or a counter is searchable. Collect codes on your own accounts over time; look for monotonic drift, repeated codes, codes valid in overlapping windows.
- Lifetime: codes that never expire until used, or stay valid 24h+, multiply the brute-force window. Test an old code after requesting a newer one — **both valid simultaneously** means every resend widens the valid set instead of rotating it.
- Attempt budget math for the report: `space × (attempts allowed per code) × (codes issuable)` vs code lifetime. A 4-digit code with a 30-minute life and a per-code reset is a practical break, not a theoretical one — show the arithmetic.

### Code reuse across flows
Codes are often minted by one shared service and verified by another that never checks *which flow* asked:
```
1. Request a code in the LOW-assurance flow (email-change, newsletter confirm, "verify your phone to continue")
2. Present that same code to the HIGH-assurance flow (login MFA, password reset, payout confirmation)
3. Accepted → flow binding is missing; the weak flow's issuance rules (weaker rate limit, attacker-chosen destination) now govern the strong flow
```
- Also test the reverse direction and sibling flows: verify-email code at reset, reset code at login, MFA code at step-up auth for sensitive actions.
- Destination binding: code sent to email A presented in a session for account B (see §3 caching) — same root cause, missing binding of code → (account, flow, destination).

### Response differentials leaking validity
- Verify endpoint answers differently for *wrong code* vs *expired code* vs *no pending code* vs *correct-format-but-wrong*: each distinct response (status, body, timing, error string) is an oracle that tells an attacker a code is live for that account before any guess succeeds.
- Request-code endpoints that confirm "code sent" only for real accounts = account enumeration chained into the OTP attack; report the chain, not just the leak.
- Timing: constant-time compare failures are rare in frameworks, common in hand-rolled `==` on strings — only claim with measured, repeatable deltas over many samples, never a single slow response.

## 8. RACES, LEAKAGE CHANNELS, AND BACKUP CODES

### Race conditions on verify
Beyond the single-use race in §5, test the *counter* race: if the attempt counter is read-check-increment in application code, parallel bursts can each pass the "attempts remaining" check before any of them increments — N parallel requests behave like 1 attempt. Signal: send a burst of 20 wrong codes in one gate; if the account reports only 1–2 attempts consumed, the limiter itself is racy and the nominal limit is meaningless. Pair with `hunt-race`.

### OTP outside the intended channel
- **In the response body:** resend/verify/status endpoints echoing the code (see §2), "pending verification" API objects that include the code field, GraphQL nodes exposing `otp`/`verificationCode` to the session owner — or to any authenticated user who swaps the object id.
- **In logs and URLs:** code in a GET parameter lands in server logs, analytics, and Referer headers; debug/delivery-status webhooks (SMS provider callbacks the app exposes) that return message bodies; support/admin tooling that shows "last code sent" to roles that should never see it.
- **In push previews / email subjects:** code in the email *subject line* or push title is visible on lock screens and in mailbox search indexes — low severity alone, chain it or note it, don't inflate it.

### Backup / recovery code hygiene
- Backup codes are OTPs with a year-long lifetime: test them for the same four surfaces (value, comparison, flow, limit). Recurring failures: 8-digit codes with a *separate, weaker* verify path and no attempt limit; codes not single-use (replay the same backup code twice); new code generation not invalidating the old set; backup codes accepted at flows they were never meant for (same cross-flow bug as §7).
- "Remember this device" cookies: lifetime, binding to IP/UA, revocation on password change — a 10-year unbound trust cookie is an MFA bypass with extra steps.

## 9. PROOF DISCIPLINE (non-negotiable)

- **Own accounts only.** Every brute-force, race, and reuse proof runs against accounts you control. Never run an attempt loop against a real user's account — not "just a few tries", not to "confirm it's not just my test account". If the limit is missing on your account, that IS the proof.
- **Bounded and counted:** run a fixed, stated number of attempts (e.g. 50–200 wrong codes, far past any sane limit) and report the exact count, the absence of lockout/captcha/throttle at attempt N, and that the correct code was still accepted afterwards. "No rate limit" without a count and a still-working code is an opinion.
- **Respect program automation rules:** many programs cap automated attempt rates or forbid brute force outright even on own accounts. Read the policy first; if automation is restricted, prove with the maximum manual/bounded demonstration the policy allows and state the restriction in the report.
- **Stop at proof:** once the missing limit is demonstrated, stop. Do not complete a full code-space sweep, do not actually take over anything, and never trigger lockouts or SMS floods against shared infrastructure — resend-bombing a victim's phone is harm, not evidence.

## FALSE-POSITIVE TRAPS
- Limit enforced server-side but silent (no error change) — always finish by submitting the *correct* code; if it's rejected, a limit existed.
- WAF/CDN throttling mistaken for app limiting (or app limiting credited when only the CDN slowed you) — test from a second network and name the layer.
- Test/SMS-provider sandbox numbers and staging backdoors (`123456` accepted only for the provider's test range) — confirm on a real number/account you own.
- Client-side attempt counters that reset on reload but mirror a real server limit — reload and continue before concluding.

## REPORTING CHECKLIST — ADDITIONS
- Name the exact limit key that is missing (per-account / per-IP / per-code) and the reset behavior you observed.
- Include the attempt-budget arithmetic: code space, attempts per code, codes issuable, lifetime → realistic time-to-break.
- For cross-flow reuse, name both flows and which issuance rules (destination control, rate limit) the weak flow lends the strong one.
- Attach the bounded-proof log: attempt count, timestamps, final correct-code acceptance.

## ATTEMPT GUARANTEE — THE NULL / REPEAT PROBE SET

Rate-limit arithmetic is the deep test, but two cheap probes are the
ones real hunts skip. An OTP verification endpoint is recordable as
tested only after each of these has actually been sent and its
result recorded:

```
[ ] EMPTY:   {"otp": ""} and the field omitted entirely
[ ] NULL:    {"otp": null} (JSON) — the Option::None-as-no-OTP bug
[ ] ZERO:    "000000" (and the code length's all-zero form)
[ ] REPEAT:  the SAME valid code submitted a second time after a
             successful verification — single-use must be enforced
             server-side, not assumed
[ ] CROSS:   a code issued in one session/flow presented in another
             (also §7; the guarantee is that it was attempted, once,
             and the outcome recorded)
```
Each is one request. "Not attempted" is recorded as UNTESTED for
that probe, never folded into a general "OTP looks solid".

## CONVERGENCE — WHEN TO STOP SUBMITTING

A verification endpoint teaches through *changed* responses: a
counter moving, a lockout engaging, a different error for a
different shape. When consecutive submits return the same
rejection, varying the code is not new evidence — it is the same
observation repeated, and each repeat costs time, attempt budget,
and sometimes the account's lockout state.

- Run the bounded probe set above, plus the specific variants a
  stated hypothesis predicts. If the response has not changed
  across roughly eight consecutive submits, the surface has
  converged: stop submitting to it.
- Record what was learned as an observation (attempts made, the
  unchanged response, what it does and does not prove), mark the
  lead **blocked/parked**, and write the reopen condition in the
  same record.
- The usual blocker is a missing fixture, not a missing idea:
  a test account whose code you can actually receive, a TOTP
  seed fixture, or a second owned account. Name that exact
  prerequisite, request it from the operator, and move to
  independent work. Looping submits while waiting for a fixture
  is never the substitute for asking.
- Reopen only on new evidence: the fixture arriving, a changed
  response, or a changed surface. "Try a few more codes" is not
  a reopen condition.
- The runtime enforces this shape: repeated credential submits
  with unchanged evidence converge the surface, park matching
  leads as blocked with the prerequisite named, and refuse
  further submits until a blocked lead is reopened on fresh
  evidence. Treat that refusal as the record working, not as an
  obstacle to route around with a different tool.
