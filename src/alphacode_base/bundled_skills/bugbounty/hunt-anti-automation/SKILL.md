---
name: hunt-anti-automation
description: Broken anti-automation — captcha and one-shot-token reuse inside the validity window, throughput-gated actions (bulk feedback, rate-limited forms), session-bound proof tokens. The gate exists; the question is what one pass through it buys.
---

# ANTI-AUTOMATION — SOLVE ONCE, MEASURE WHAT ONE SOLVE BUYS

**Core:** Anti-automation controls (CAPTCHA, one-shot tokens, velocity
limits) are priced per *challenge*, but enforced — or not — per
*action*. The finding is almost never "there is no captcha". It is
"one solved captcha authorises N actions", "the proof token is not
bound to the session or the payload", or "the limit counts something
the attacker controls". Measure what one pass through the gate buys.

## 1. MAP THE GATE BEFORE TESTING IT

For each gated action (feedback/review submission, signup, password
reset, contact form, coupon claim, vote/like), record:

- **What the proof is:** captcha response token, one-shot nonce,
  signed timestamp, proof-of-work, or nothing but a rate limit.
- **Where it is checked:** on the page load, on the submit endpoint,
  or both — replay the submit *without* loading the page first; a
  check that lives only in the page flow is client-side decoration.
- **What it is bound to:** the session, the account, the payload
  (which form, which values), the IP, or nothing observable.
- **Its validity window:** solve once, wait, submit at increasing
  ages (immediate, +30s, +2min, +10min) and find where it dies.

Use the browser tool for the one legitimate solve (a human-gate the
program expects a person to pass is passed by the person driving the
session — never by a solver service, which is both a policy problem
and a different finding), and httpflow for the replay measurements
below, where the count is the evidence.

## 2. THE REUSE LADDER

Run in order; each rung is one variable changed from the rung before.

1. **Baseline:** one solve → one submission → accepted. Record the
   proof token, the session, and the server-side effect (the record
   exists on re-read, not just a 200).
2. **Same token, second submission:** resubmit the identical request
   with the identical proof. Accepted = the proof is not one-shot.
   This is the headline test; most broken implementations die here.
3. **Same token, N submissions inside the window:** repeat until
   rejected or until the challenge's own threshold is passed (the
   count the product is trying to prevent — e.g. the "10 submissions
   in 20 seconds" shape). The deliverable is the *number accepted*,
   with timestamps. Stop at the threshold + 1; you are measuring the
   gate, not flooding the target.
4. **Token across sessions:** solve in session A, submit from session
   B (and anonymously). Accepted = the proof is bound to nothing.
5. **Token across payloads:** solve for form X, submit to form Y, or
   change the payload fields after solving. Accepted = the proof is
   not bound to what it authorised.
6. **Expired-window replay:** resubmit the rung-2 request after the
   window found in §1. Accepted = there is no window.

## 3. THROUGHPUT DISCIPLINE (HOW THE REPLAYS RUN)

- **One session, sequential first.** Run the ladder sequentially on a
  single httpflow session — connection reuse and a stable cookie jar
  are what make the timing honest. Parallel bursts are a separate
  test (pair with `hunt-race`) and answer a different question.
- **Timing is part of the evidence.** Log submit timestamps to the
  second. "10 accepted in 20s" is a finding; "many, quickly" is not.
- **Vary nothing else.** Same payload shape, same account, same
  session across a rung — if two things changed, the count proves
  neither.
- **Control run:** a second account (or the same flow with a *fresh*
  solve per submission) shows the intended behaviour in the same
  window, so "the gate was just down" is ruled out.
- **Know the ceiling before you start:** the program's DoS policy
  bounds this class. In a lab/CTF the threshold *is* the challenge;
  on a production program, demonstrate with the smallest count that
  exceeds the stated limit and stop.

## 4. ADJACENT SHAPES

- **Velocity limits keyed to attacker-controlled values:** limit per
  IP (rotate via the app's own proxy headers — `X-Forwarded-For`
  honoured by the limiter is the bug), per session (new session =
  new budget), per account (free accounts = free budget), per
  user-agent or device fingerprint (a header you set is not a
  fingerprint).
- **Counter resets:** the window resets on login, on session
  rotation, on password change, or at a boundary the client chooses
  (timezone parameter, locale). Each reset seam doubles the budget;
  test the ones the app exposes.
- **The gate guards the wrong leg:** captcha on the form page, none
  on the API endpoint the form posts to (test the endpoint directly);
  gate on create, none on the bulk/import variant of the same action.
- **Proof in the response:** the submit response itself returns the
  next valid token/nonce — a self-serve chain that makes the gate a
  formality after the first solve.

## FALSE-POSITIVE TRAPS

- The duplicates were accepted but *deduplicated server-side* — the
  re-read shows one record. Count persisted effects, not 200s.
- The "reuse" worked because the window is genuinely per-solve and
  your second submit fell inside a *fresh* challenge the page had
  silently re-issued — diff the proof tokens before claiming reuse.
- Rate limiting exists at the edge (CDN) but not the origin, or the
  reverse; name which layer answered before assigning the flaw.
- A lab target's gate is intentionally weak *as the exercise* — on
  production programs the same observation needs the product's own
  stated limit as the yardstick.

## REPORTING CHECKLIST

- [ ] Gate mapped: proof type, check location, binding, validity window (measured)
- [ ] Ladder results rung by rung, with the accepted count and timestamps
- [ ] Persisted effects counted on re-read, control run beside them
- [ ] The product's own limit stated as the yardstick the count exceeded
- [ ] Smallest sufficient count used; no flooding beyond threshold + 1
