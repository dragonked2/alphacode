---
name: business-logic-workflows
description: Business logic workflow mapping — intended-behavior model, abuse cases per workflow, step-skip repeat reorder matrix, use-limit dimensions (sequential cross-session cross-account concurrent), race end-state proof, value tampering axes. Front-end procedure for hunt-business-logic and hunt-race; scanners cannot find these because requests are well-formed and the outcome is the bug.
---

# BUSINESS-LOGIC WORKFLOWS — MAP THE INTENT, THEN VIOLATE IT

hunt-business-logic holds the invariants and worked examples
(price, coupon, state machine). This skill is the front end: how to
extract the workflow map and abuse cases from an unfamiliar target
so the invariant tests have somewhere to land. The violated rule is
business intent, not a pattern — understanding is the exploit.

## 1. WORKFLOW MAP — BEFORE ANY TAMPERING

For each money/data/privilege workflow (signup, checkout, refund,
invite, trial, payout, approval, download, KYC/verify), record:

```
steps        ordered list, with the request that performs each
actors       which role may perform each step; who approves whom
state        object states and legal transitions (cart→paid→shipped)
values       where money/credit/quota is computed, and by whom
             (client-supplied totals are a finding waiting for proof)
limits       caps, quotas, one-time rules, expiry — and where enforced
trust        hidden/read-only/disabled fields, client-held state,
             enum values, flags only other roles see
```

Walk it as each role through the UI once, capturing traffic; then
never use the UI again — forge requests directly, submit disabled
and hidden fields, call steps out of order. The UI is a suggestion
about the workflow; the server's step tracking is the workflow.

## 2. ABUSE CASES — ONE SENTENCE EACH, BEFORE TESTING

Per workflow, write the outcomes that must never happen:
"goods delivered without payment", "coupon redeemed twice",
"refund exceeding amount paid", "trial renewed indefinitely",
"own refund approved by self", "balance negative after withdrawal",
"download before purchase", "verified status without verification".
Each abuse case becomes a test with an end-state oracle: the state
read back afterwards that proves the impossible happened. If you
cannot state the oracle, you do not yet understand the workflow —
map more, tamper less.

Also the design assumptions: one identity can make and approve;
approval is a client-side state; limits are checked in the UI;
immutable records (approved order, submitted grade) are actually
immutable. Each assumption is a row.

## 3. STEP MATRIX — SKIP, REPEAT, REORDER, REPLAY

For a workflow of steps S1..Sn, execute the matrix, not a sample:

```
skip      jump S1→S3, S1→Sn (confirm without payment/validation)
repeat    S2 twice (double-apply coupon, double-submit payout)
reorder   Sn before S2 (download before purchase, approve before submit)
replay    resend a completed step's request verbatim (token reuse)
parallel  same step concurrently (→ §5 races)
cross     step performed on another user's object / another session /
          another account mid-workflow (state bound to whom?)
stale     step performed after expiry/cancellation/refund
```

Server must track step completion per user/session/object; proof is
the end-state reached with a required step never performed — show
the step log you did and didn't send. Multi-step flows also hide
authorization gaps: check object ownership at *every* step, not
just the first (step 1 checks, step 3 trusts the id).

## 4. VALUE & LIMIT AXES

Values: negative/zero/huge/fractional quantities, amounts, prices;
currency switching mid-flow; rounding edges; discount stacking
against stated rules; over-balance transfers; impossible dates;
type confusion (string where number expected); enum escalation
(standard→premium, type 2→1); hidden debug/test/preview flags.
Proof is invalid state *persisted* — credit issued, balance changed,
entitlement granted — read back after the request, not the 200.

Limits (BUSL-05): exceed every cap four ways — sequentially,
across sessions, across accounts, concurrently. Free-trial, vote,
coupon, withdrawal, invite, OTP-send limits enforced anywhere but
the data layer are enforced nowhere. Note which dimension held and
which didn't; the report names the dimension.

Round-trips: order→refund→coupon reusable? refund leaves credit
twice? cancel→rebook at old price? delete→recreate resets quota?
Self-referral loops (A refers B, B refers A). Partial operations
leaving both sides credited.

## 5. RACE END-STATE PROOF

Races live where check-then-act is not atomic: single-use tokens,
coupon/gift-card redemption, withdrawal, vote, trial activation,
rate limits, OTP attempts. hunt-race holds the harness; the proof
standard here:

- Baseline first: the same request N times *sequentially* succeeds
  exactly the allowed number of times. Without this, parallel
  success proves nothing.
- Fire truly parallel copies (synchronized release beats jitter);
  vary count; repeat — races are probabilistic, one run is a sample.
- **Proof is end state, not status codes**: redeemed N times,
  negative balance, limit exceeded, successes > allowed — with final
  state read back and accounted (before / attempts / after).
- Distinguish idempotency: same key replayed (must dedupe) vs fresh
  keys (must still respect the limit). A limit that only holds for
  identical keys is a finding.
- Own accounts and funds only; clean up; small counts that prove
  the point. Fixes to name: locking, atomic updates, idempotency
  keys, data-layer constraints.

## 6. MISUSE DEFENCES & SEVERITY

Record whether the hunt itself — enumeration, tampering, forced
browsing, limit probing — triggered alerts, step-up auth, or
throttling. Silence across a whole hunt is its own finding
(BUSL-07); log what you did and the non-response.

Severity scales with monetary/privilege consequence and breadth:
free goods or data access, credit creation, admin-function-as-user,
self-approved money movement. Report the impossible state and its
accounting, not the cleverness of the request. Coverage rows:
BUSL-01..09 in wstg-coverage; every abuse case from §2 ends Passed
(control held), Failed (impossible state reached), or Blocked.
