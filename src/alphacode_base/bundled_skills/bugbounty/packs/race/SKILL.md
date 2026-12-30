---
name: pack-race
description: Decision layer for race conditions — invariant selection, controlled concurrency experiments, overrun quantification, proof and severity calibration.
---

# PACK: RACE CONDITIONS (DECISION LAYER)

This pack decides *whether* a concurrency result is a finding, how strong the
evidence is, and what it is worth. `hunt-race` holds the harness mechanics and
class catalogue; do not re-derive them here. Load this pack when a scarce
resource, a single-use token, or a check-then-act sequence is in scope, and
use it to choose the experiment before firing any parallel traffic.

A race claim is a statistical claim about persisted state. Status codes are
weather; the ledger is climate. Every decision below serves one question:
did concurrency, and concurrency alone, break a rule that sequential
requests obey?

## 1. Scope & safety gate

- Confirm the program permits concurrency testing and at what burst size.
  Some programs ban race testing outright or cap parallel requests; that
  cap is part of the experiment design, not an obstacle to route around.
- Race only objects you own: your coupon, your balance, your inventory
  reservation, your vote, your OTP attempt budget on your account.
- Never race a shared pool down to zero (last ticket, last seat, limited
  drop) if winning extra units denies real users. Use a self-created
  scarce fixture or stop at the smallest overrun that proves the point.
- Bound the burst before sending: fixed N, fixed target object, fixed
  stop condition. Open-ended hammering is load testing, not research.
- Prefer endpoints where the effect is reversible (cancel the extra
  orders, release reservations, let the test coupon expire) and record
  how you will unwind before you create the state.
- If the only available fixture involves real money movement, use the
  minimum denomination and a single burst; repeated profitable bursts
  convert research into extraction.
- Check for idempotency keys, request signing nonces, or anti-replay
  tokens first. If the client must supply a unique key per attempt,
  decide whether reusing one key is the test or whether each parallel
  request legitimately carries its own — that choice changes the claim.
- Note rate limits and WAF behaviour in the gate record. A burst that
  trips a limiter mid-flight produces partial data; plan N below the
  limiter where possible so the result is interpretable.
- Record the gate decision in the ledger: permitted / capped / banned,
  fixture owner, unwind plan, maximum N.

## 2. Threat model & invariant

Name the invariant before touching timing. A race without a stated rule
is just "the server was busy". Choose exactly one primary invariant:

| Invariant | Statement | Typical surface |
|---|---|---|
| Single-winner | Exactly one of N concurrent claims succeeds | Coupon, invite, claim code |
| Conservation | Sum of debits never exceeds starting balance | Wallet, credits, gift card |
| Cap | Count of created objects never exceeds the limit | API keys, seats, uploads |
| Monotonicity | A counter/state only moves one direction, once | OTP attempts, vote, like |
| Atomic transition | State moves A→B once; no double B side effects | Refund, payout, fulfilment |
| Freshness | A revoked/rotated value stops working immediately | Session, token, password |

Then locate the seam: where does the application *read* the guarding
value, and where does it *write* the consequence? The window between
read and write is the attack surface. If read and write are one atomic
statement (conditional update, unique constraint, compare-and-swap),
there is no race to find — record that and move on.

Classify the seam, because it predicts the experiment:

- **Check-then-act across queries** — SELECT balance, then UPDATE.
  Window is wide; modest parallelism wins.
- **Check-then-act across services** — auth service validates, billing
  service charges. Window includes network latency; also check for
  retry duplication, which mimics a race.
- **Cache-then-store** — guard read from cache, write to database.
  Window lasts until cache invalidation; sequential requests may also
  break it, which reclassifies the bug (see §7).
- **Last-write-wins** — concurrent edits overwrite; invariant is about
  lost updates, not overrun. Proof is a missing change, not an extra one.
- **TOCTOU on identity** — permission checked for object X, action lands
  on object Y after a swap (rename, reassign, transfer in parallel).

Threat model in one line: an authenticated low-privilege user who can
issue parallel requests against their own fixture and convert a timing
window into extra value, extra attempts, or a skipped guard.

## 3. Surface inventory (where it hides, signals)

Inventory by invariant, not by endpoint list. For each candidate record:
guard value, consequence, fixture cost, reversibility.

High-yield surfaces:

- Redemption: coupons, promo codes, gift cards, referral bonuses,
  loyalty points, free-trial activation, one-time download links.
- Money movement: transfer, withdraw, refund, chargeback reversal,
  balance top-up confirmation, payout request.
- Quotas: seats, projects, API keys, webhooks, storage, invites,
  rate-limit counters that gate a paid tier.
- Attempt budgets: OTP verification, password reset code, PIN entry,
  recovery answers — parallel guesses multiplying the allowed tries.
- Inventory: reserve/checkout of limited stock, booking slots,
  appointment times, username/handle registration.
- State transitions: approve, publish, ship, close account, delete,
  transfer ownership — double execution of side effects (two emails is
  noise; two payouts is a finding).
- Session lifecycle: login vs password change, token refresh rotation,
  logout vs in-flight request, MFA enrolment vs login completion.

Signals worth prioritising:

- Sequential second attempt returns a *specific* guard error
  ("already redeemed", "insufficient balance") — a guard exists to race.
- Response latency is high or variable: slow downstream calls widen
  the read→write window.
- The same action is reachable via two paths (web + API, v1 + v2,
  GraphQL + REST). Cross-path races bypass per-path locking.
- Webhook/callback confirmation plus a manual "confirm" button:
  two triggers for one transition.
- Client supplies an idempotency key that the server ignores on
  replay — test that sequentially first; it may not need concurrency.

Deprioritise: read-only endpoints, actions with no scarce resource,
guards enforced by a database unique constraint you can already see
firing sequentially with a constraint-violation error shape.

## 4. Detection workflow (ordered experiments, controls)

Run in order; each step is a gate for the next.

1. **Sequential baseline.** Issue the guarded action repeatedly, one at
   a time, against a fresh fixture. Expected: exactly the allowed
   number succeed (usually one), the rest fail with the guard error.
   If sequential requests already overrun, stop — that is a logic bug,
   not a race; hand it to `pack-business-logic` and say so.
2. **State snapshot.** Record pre-state from an independent read path
   (balance endpoint, order list, admin view of your own account),
   not from the action's response body.
3. **Small burst.** N=5–10 parallel, synchronised release. Measure
   successes and post-state. A hit here is strong; a miss is weak
   evidence (window may need tighter synchronisation).
4. **Synchronisation upgrade before volume upgrade.** If the small
   burst fails, improve release timing (single connection pipelining,
   last-byte synchronisation, HTTP/2 stream parallelism) before
   raising N. Bigger N against a narrow window mostly buys rate-limit
   noise and load.
5. **Cross-path burst.** If two paths reach the same transition, split
   the burst across paths. Per-path locks are a common partial fix.
6. **Control burst.** Repeat the identical burst against a fixture
   where the guard should hold trivially (already-redeemed coupon,
   zero balance). Successes here mean your harness or fixture is
   lying, not that the race is bigger.
7. **Replication.** A confirmed overrun must reproduce on a fresh
   fixture at least twice, or once with an overrun so large (e.g.
   8 of 10) that chance is not a serious explanation. Record attempts
   and hits honestly: "3 of 5 bursts overran" is data; cherry-picking
   the one hit is not.
8. **Post-state snapshot and unwind.** Read final state independently,
   compute overrun, then reverse the extra effects where the product
   allows and note what could not be reversed.

Decision points during the workflow:

- Guard error shape changes under load (500s, timeouts): the window
  may be error handling, not locking. Check whether failed requests
  still applied side effects before claiming anything.
- Successes exceed N or state moves without successes: suspect retry
  duplication in a queue/webhook path; that is a different invariant
  (exactly-once delivery) with a different fix.
- Only the first burst ever works: suspect fixture contamination
  (coupon already partially consumed). Rebuild the fixture, rerun.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes here are *shapes of concurrency*, not payloads. All use your own
fixture and the minimum value that makes overrun countable.

- **Identical-request burst** — same request, same token, N parallel.
  Tests single-winner and conservation directly.
- **Distinct-object burst** — N parallel requests each naming a
  different target that draws on one shared guard (ten carts, one
  coupon). Defeats per-object locking; tests whether the guard is
  keyed on the scarce resource or on the container.
- **Cross-path burst** — half via API, half via web/GraphQL/mobile
  endpoint. Tests lock scope.
- **Cross-session burst** — same account, two sessions/tokens in
  parallel. Tests whether locking is per-session (a common miss).
- **Swap race (TOCTOU)** — request A validates object state while
  request B changes ownership/price/status of the same object.
  Canary: your own two accounts, value moving between them.
- **Attempt-budget burst** — N parallel guesses at your own OTP/reset
  code with *wrong* values. Overrun = more guesses evaluated than the
  budget allows, measurable from lockout timing/counter, without ever
  needing the correct code.
- **Refresh-rotation burst** — parallel use of one refresh token.
  Canary outcome: more than one valid successor token for your session.

Canary discipline: unique fixture per burst (fresh coupon code, fresh
reservation), unique marker in any free-text field so resulting objects
are attributable, and denominations small enough that total overrun
value stays trivial.

## 6. Proof packet (exact artifacts required to claim)

A race claim ships only with all of the following:

- The invariant statement (§2) and the sequential baseline transcript
  showing the guard holding one-at-a-time.
- Fixture description: what was created, its starting value/count,
  proof it belonged to the test account.
- Burst parameters: N, synchronisation method, paths/sessions used,
  timestamp window.
- Per-request outcomes: status and guard-error presence for each of
  the N, not just a success count.
- Independent pre/post state reads with the arithmetic shown:
  starting value, allowed consumption, actual consumption, overrun.
- Replication record: bursts attempted, bursts that overran, fresh
  fixture each time.
- Control result: identical burst against an exhausted fixture
  produced zero successes.
- Unwind record: extra objects cancelled/released, or explicit note
  of what remains and its value.
- Raw request/response captures for at least one overrunning burst,
  with secrets redacted but timing and ordering preserved.

Missing baseline or missing post-state = signal, not finding. Downgrade
the ledger state accordingly (§11) instead of inflating the claim.

## 7. False-positive guards

- **Sequential overrun.** If one-at-a-time requests break the rule,
  concurrency is irrelevant; report as logic, not race. Triagers
  downgrade mislabelled races and it costs credibility.
- **Eventual consistency theatre.** Balance reads lagging writes can
  *display* an overrun that settles correctly. Wait, re-read, and
  check the authoritative ledger view before claiming.
- **Idempotent success responses.** Some APIs return 200 for replays
  while applying the effect once. Count side effects in state, never
  status codes.
- **Client-side retry duplication.** Your own harness, proxy, or HTTP
  library retrying can manufacture "parallel" successes. Disable
  retries; log connections actually opened.
- **Queue redelivery.** Webhook/consumer retries double-apply without
  any attacker concurrency. Distinguish by checking whether a single
  sequential trigger also occasionally doubles.
- **Fixture reuse.** A coupon with quantity 5 looks exactly like a
  5× race overrun. Verify fixture limits from product UI/docs first.
- **Cache-read guards that fail sequentially.** If the guard reads a
  stale cache, spaced requests may overrun too. That is still a bug,
  but the fix and severity story differ; label it accurately.
- **Partial-failure side effects.** 500 responses that still debited
  or credited are error-handling bugs; do not fold them into the race
  count without separating the mechanisms.

## 8. Severity & impact calibration

Severity = overrun value × repeatability × blast radius, discounted by
prerequisites. Calibrate explicitly:

- **Value per burst:** monetary overrun, extra attempts, or extra
  objects. State it in currency/units, not adjectives.
- **Repeatability:** hits per burst and bursts per hour under program
  rate limits. A 1-in-20 burst yielding one extra $5 coupon is not
  the same finding as 9-of-10 yielding 9× balance.
- **Self-limiting vs compounding:** coupon overrun is bounded by
  coupon supply; balance conservation breaks can compound (overrun
  funds the next overrun). Compounding moves severity up a band.
- **Victim:** own-account-only overrun of a promotional resource is
  lower than draining a shared pool or another user's reservation.
  Cross-user impact must be demonstrated with your second account,
  never asserted.
- **Attempt-budget races** scale with code space: parallel OTP guesses
  matter in proportion to budget multiplier achieved (allowed 5,
  evaluated 50 = 10×) and code entropy.
- **Prerequisites:** paid account, existing balance, scarce fixture
  availability, tight timing needing many attempts — each discounts.

Bands, as a starting calibration to argue from, not a tariff:
informational (overrun of a valueless counter), low (small bounded
promo value, flaky), medium (repeatable monetary overrun or quota
bypass with real cost), high (conservation break on stored value,
compounding, or auth attempt-budget multiplier ≥10×), critical only
with demonstrated cross-user or platform-wide value creation.

## 9. Chaining

- Race + coupon/credit logic: overrun converts to stored balance,
  then refund path cashes it out — chain to `pack-business-logic`
  for the refund invariant; report as one finding with two links.
- Race + attempt budget + weak code space: quantify combined guess
  rate against code entropy before claiming account-takeover impact.
- Race + inventory: reservation overrun held indefinitely becomes
  denial of stock for others; demonstrate hold duration, not just
  acquisition.
- Race + ownership swap: TOCTOU transfer can land an action on a
  victim-owned object; prove with your two accounts and stop there.
- Race as amplifier: a low-value logic flaw (stackable coupon) raced
  becomes high-value. Severity belongs to the chain; name both links
  so the fix addresses the root guard, not only the timing.
- Do not chain speculatively. Each link needs its own proof packet;
  an unproven link caps the chain's severity at the proven part.

## 10. Remediation & retest verification

Fixes that actually close races, in preference order:

1. Atomic conditional update (`UPDATE ... WHERE balance >= ?` and
   check rows affected) — guard and act in one statement.
2. Unique constraint on the single-winner key (redemption row per
   coupon+account) with constraint-violation mapped to guard error.
3. Serializable transaction or explicit row lock around read→write,
   scoped to the scarce resource, not the container object.
4. Idempotency keys stored server-side with the result, replay
   returning the original outcome without re-applying effects.
5. Queue serialisation per resource key for transition side effects.
6. Attempt counters incremented atomically *before* evaluating the
   guess, so parallel guesses consume budget first.

Non-fixes to call out politely: adding a client-side disable, sleep/
jitter, rate limiting alone, checking twice in application code
without atomicity, locking per session or per path.

Retest protocol: rerun the *identical* burst (same N, synchronisation,
paths) against a fresh fixture, plus the sequential baseline, plus one
cross-path burst if the original used one path. Pass = allowed count
succeeds, guard errors for the rest, post-state arithmetic exact,
across at least three bursts. Also verify legitimate single use still
works — a fix that breaks the feature is a regression to report back.

## 11. Coverage ledger states

Track every inventoried surface in exactly one state:

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Guard + consequence named | Baseline run |
| `baseline-clean` | Sequential guard holds | Burst attempted |
| `baseline-broken` | Sequential overrun found | Handed to logic pack |
| `burst-negative` | ≥2 synchronised bursts, no overrun | Cross-path tried or closed |
| `signal` | Overrun seen once, unreplicated | Replication succeeds/fails |
| `confirmed` | Full proof packet (§6) complete | Report filed |
| `blocked-scope` | Program bans/caps concurrency | Scope changes |
| `blocked-fixture` | No ownable scarce fixture available | Fixture obtained |
| `not-applicable` | Atomic guard evidenced | — |

Rules: `burst-negative` requires synchronisation quality to be noted
(a sloppy burst is not coverage); `signal` older than the engagement
without replication is reported as unconfirmed or dropped, never
quietly upgraded; every `confirmed` entry links its proof packet.
