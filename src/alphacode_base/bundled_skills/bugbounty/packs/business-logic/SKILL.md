---
name: pack-business-logic
description: Decision layer for business-logic flaws — rule elicitation, invariant tables, ambiguity classification, persisted-state proof and abuse-economics severity.
---

# PACK: BUSINESS LOGIC (DECISION LAYER)

This pack decides *which rule* is allegedly broken, whether the product
actually promised that rule, and whether the consequence persisted.
`hunt-business-logic` and `business-logic-workflows` hold the surface
catalogue and worked examples; this pack is the adjudication layer that
keeps a clever request sequence from becoming an unpayable report.

Core discipline: a logic finding is a violated invariant with a named
source of truth and a persisted consequence. "The API accepted a weird
value" is the start of an experiment, never the finding.

## 1. Scope & safety gate

- Confirm the program's stance on commerce abuse testing: some programs
  exclude coupon/credit abuse, require test payment methods, or require
  refunding test purchases. Record the stance before creating orders.
- Use your own accounts (two minimum: actor and counterparty/victim
  stand-in), your own payment instruments or program-supplied test
  cards, and minimum denominations.
- Never complete a real purchase of goods you keep, drain a shared
  promotion pool, or leave unpaid orders that reserve real inventory.
  Cancel/refund test orders and record the unwind.
- Referral/reward testing uses only accounts you control; creating
  sockpuppets beyond the two-account fixture, or recruiting real
  users, crosses from testing into fraud-shaped behaviour.
- Set a value ceiling for the whole engagement slice (e.g. total
  credit created across experiments) and stop at proof, not profit.
- If the flow touches regulated money (stored value, payouts, lending),
  prefer sandbox/test mode and say so in the report; production proof
  at minimum denomination only when the program explicitly allows it.
- Gate record: accounts, payment fixture, value ceiling, unwind plan,
  program exclusions checked.

## 2. Threat model & invariant

Elicit the rule before breaking it. Sources of truth, strongest first:

1. Explicit product statements: pricing page, plan limits, coupon
   terms ("one per customer", "cannot combine"), checkout copy.
2. API documentation and error messages that encode the rule.
3. UI behaviour: disabled buttons, clamped inputs, hidden options —
   weak evidence alone, useful corroboration.
4. Industry-universal invariants: money is conserved, you cannot be
   paid to buy, a refund cannot exceed the charge, an unpaid order
   grants no entitlement. These need no product statement.
5. Your assumption about how it "should" work — not a source. If the
   rule lives only here, classify as ambiguity (§7), not a finding.

Write the invariant as a checkable statement with variables:

| Family | Invariant shape | Oracle |
|---|---|---|
| Price authority | Charged = server catalogue price × qty − valid discounts | Order total + payment record |
| Money conservation | Σ credits created ≤ Σ value paid in | Balance before/after, ledger |
| Single-use | Coupon/credit redeemed at most once per scope | Second redemption must fail |
| Lifecycle order | States follow the allowed transition graph | Order/subscription status |
| Entitlement gating | Feature access ⇒ paid/active plan state | Feature works or 402/403 |
| Quota | Objects/usage ≤ plan limit at all times | Count after creation attempts |
| Refund bound | Σ refunds ≤ Σ charges for the order | Refund records, balance |
| Referral acyclicity | Reward graph has no self/cycle profit | Reward balances both accounts |
| Rounding integrity | Split/converted amounts sum to original ±1 minor unit | Line items vs total |

Threat model: a legitimate low-privilege customer using valid requests
in an order, combination, or quantity the designers did not model —
no injection, no auth bypass required. If your exploit needs another
class to work, that class is a chain link (§9), and this pack judges
only the logic link.

Ambiguity decision: if two sources of truth conflict (marketing says
"unlimited", API enforces 100), the enforced behaviour is the product;
test whether the *enforcement* can be bypassed, not whether marketing
was generous. Conversely, if enforcement is absent and only copy
states the limit, bypassing copy is still a finding when the limit
protects money or entitlement — copy is the stated rule.

## 3. Surface inventory (where it hides, signals)

Inventory flows, not endpoints. For each flow record: actors, money/
entitlement movement, state machine, client-supplied values.

- **Checkout:** price, quantity, discount, tax, shipping, currency,
  and total fields that originate client-side; split payments;
  partial captures; buy-now vs cart paths reaching the same order.
- **Coupons/credits:** apply/remove/reapply, stacking rules, scope
  (per user vs per order vs global), expiry, minimum-spend checks,
  refund restoring coupon or credit.
- **Subscriptions:** trial eligibility, plan upgrade/downgrade
  proration, cancel-and-retain-benefits, pause/resume, seat count
  vs billed seats, grace periods.
- **Refunds/returns:** partial refunds, refund-to-credit vs original
  payment, return without shipment, refund after chargeback,
  double-refund via two channels (support + self-serve).
- **Referrals/rewards:** self-referral, cycle A→B→A, reward on
  signup vs first payment, reward clawback on refund, disposable
  identity signals the product claims to check.
- **Inventory/booking:** quantity limits, per-user caps, hold expiry,
  negative or fractional quantities, oversell of limited stock.
- **Entitlement:** feature flags checked in UI only, API endpoints
  behind a plan wall, export/report limits, API rate tiers.
- **Currency/rounding:** multi-currency checkout, conversion at
  refund time, micro-transaction splitting, tax rounding per line
  vs per order.
- **Workflow order:** pay→ship→deliver, verify→withdraw,
  approve→publish; any step callable out of order or repeatable.

Signals to prioritise: totals computed in the browser and echoed to
the API; multi-step wizards where step N trusts step N−1's client
state; "apply" endpoints separate from "commit" endpoints (state
can drift between them); two channels (web/mobile/API/partner) with
visibly different validation; generous error messages naming the
exact rule that fired.

## 4. Detection workflow (ordered experiments, controls)

1. **Happy-path baseline.** Complete the flow legitimately with
   fixture accounts. Capture every request, the persisted order/
   balance/entitlement state, and the exact totals. No baseline,
   no finding — you cannot show deviation without the norm.
2. **Invariant table.** For the chosen flow, write the §2 statement
   plus the expected value of every oracle field after a legitimate
   run. This table is the experiment's prediction.
3. **Single-variable deviation.** Change exactly one thing: one
   field, one ordering, one repetition. Multi-change exploits that
   work cannot be attributed, and unattributed findings get fixed
   wrong or disputed.
4. **Persisted-state check.** Read the consequence from an
   independent surface (order history, balance ledger, entitlement
   probe, second account's view). Response-body success without
   persisted effect is a dead end to record, not a finding.
5. **Negative control.** Run the same deviation where it must fail:
   expired coupon, other account's credit, already-refunded order.
   If the control also "works", your oracle is broken.
6. **Boundary sweep.** Around any numeric rule test: 0, −1, fractional,
   just-above-limit, just-below-minimum, maximum integer shapes the
   API accepts, and currency minor-unit edges. Record which the
   server clamps, rejects, or honours — clamping is a control working.
7. **Order/replay variants.** Repeat steps, skip steps, reverse
   steps, replay a commit request, interleave two carts/orders.
   Each variant is its own row in the invariant table.
8. **Cross-account check.** Where the rule is per-user, repeat with
   account B to establish scope: is the limit per account, per
   payment instrument, per device, or absent? Scope determines
   severity and the fix.
9. **Unwind and re-verify.** Cancel/refund/release; confirm balances
   return to baseline. State that cannot be unwound is reported
   with its value in the proof packet.

Stop conditions: value ceiling reached, real-user impact possible,
or the deviation requires a second vulnerability class — then
record the dependency and switch packs for that link.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Probes are value/order manipulations against your own fixture; the
canary is a uniquely identifiable order, coupon, or amount.

- **Client-authority probes:** alter price/total/discount fields to
  a distinctive canary amount (e.g. total 0.01 on a known-price item)
  and see what the server charges and persists.
- **Quantity probes:** negative, zero, fractional, and over-limit
  quantities on your own cart; watch totals and inventory counts.
- **Stacking probes:** two coupons, coupon + credit, coupon +
  referral reward, in both orders; compare against stated stacking
  rules.
- **Replay probes:** resubmit apply/commit/refund requests verbatim;
  resubmit with fresh idempotency keys; resubmit across channels.
- **Sequence probes:** call commit before apply, refund before
  capture settles, activate entitlement before payment confirmation,
  cancel then use retained benefit.
- **Scope probes:** redeem account A's single-use value from account
  B; reuse after refund; reuse after expiry boundary.
- **Rounding probes:** split a canary amount into many micro line
  items; convert currency forth and back; refund in a different
  currency than charged.
- **Graph probes:** self-referral and two-account referral cycle,
  measuring net reward created from zero net spend.
- **Entitlement probes:** call the paid feature's API directly on a
  free fixture account; downgrade then call; cancel then call
  during and after grace.

Canary discipline: unique amounts, coupon codes, and order notes so
every created artifact is attributable; minimum denominations; one
deviation per experiment until attribution is established.

## 6. Proof packet (exact artifacts required to claim)

- The invariant statement and its source of truth (quoted product
  copy, terms, docs, or the universal-invariant justification).
- Baseline transcript: legitimate flow requests and persisted state.
- Deviation transcript: the single changed variable highlighted,
  with full request/response for the committing step.
- Persisted consequence from an independent read: order record,
  ledger entries, balance before/after, entitlement probe result —
  with arithmetic shown (expected vs actual, delta = impact).
- Negative control result proving the oracle distinguishes.
- Scope determination: per-account / per-instrument / global, with
  the second-account evidence.
- Repeatability: second run on a fresh fixture, or explicit note
  why the fixture is single-shot (and what that does to confidence).
- Unwind record: orders cancelled, refunds issued, credit remaining
  and its value, anything left for the program to clean up.
- Abuse-economics line: value created per iteration, iterations
  feasible per account/day, prerequisites (paid account, payment
  instrument, aged account).

A packet missing the source of truth or the persisted consequence
is a hypothesis. Ledger it as `signal`, not `confirmed`.

## 7. False-positive guards

- **Intended generosity.** Stacking allowed, trials repeatable by
  design, "unlimited" that really is unlimited. Check terms and
  help centre before claiming; if the product says it is allowed,
  it is a feature request, not a finding.
- **Display vs ledger.** UI showing a wrong total while the charge
  and order record are correct is a cosmetic bug; severity follows
  the ledger, not the screenshot.
- **Pending-state illusions.** Authorisation holds, pending refunds,
  and trial grace periods look like free value until settlement.
  Wait for final state or read the ledger status field.
- **Test-mode artefacts.** Sandbox payment flows skip checks that
  production enforces. State the environment; do not extrapolate.
- **Support-channel equivalence.** If support would grant the same
  credit on request, the self-serve path may be intended policy.
  Still reportable when it scales silently, but calibrate down.
- **Own-account-only, no value.** Bypassing a cosmetic limit on your
  own account with no monetary, entitlement, or other-user effect
  does not meet the bar. Name the concrete loss or drop it.
- **Rounding within tolerance.** ±1 minor unit on split/conversion
  is normal accounting; a finding needs systematic, extractable
  drift, demonstrated over iterations.
- **Race mislabel.** If the deviation needs concurrency, it belongs
  to `pack-race`; if it works sequentially, do not dress it as a
  race. Mechanism accuracy drives the fix.

## 8. Severity & impact calibration

Severity is abuse economics, not cleverness:

- **Value per iteration** in currency or entitlement-months.
- **Iterations feasible:** per account, per payment instrument, per
  day, under stated limits — and whether new accounts reset the
  budget (then the cap is account-creation cost).
- **Cash-out path:** credit that can only buy the product is worth
  less than refundable balance; stored value withdrawable to a bank
  is worth face value. Discount by convertibility.
- **Detection/reversal:** ledger-visible abuse that finance can
  claw back is lower than silent entitlement or shipped goods.
- **Victim:** platform margin, other customers (inventory, shared
  pool), or merchants on a marketplace — marketplace seller loss
  usually outranks platform promo loss.
- **Prerequisites:** paid plan, real payment instrument, identity
  verification, aged account, geographic constraint.

Bands to argue from: informational (cosmetic total, no ledger
effect), low (small bounded promo value, manual, clawback-able),
medium (repeatable discount/credit creation or paid entitlement
without payment), high (money conservation break with cash-out, or
marketplace seller loss at scale), critical only with demonstrated
unbounded value creation or platform-wide entitlement collapse.
Never annualise a per-iteration value without the iteration cap
arithmetic beside it.

## 9. Chaining

- Logic + race: single-use rule holds sequentially but not in
  parallel — one finding, two links, `pack-race` judges timing.
- Logic + IDOR: applying another account's credit/coupon needs the
  authorisation link proven separately; do not assume it.
- Logic + refund/chargeback: value created as credit, extracted via
  refund-to-original-payment — the cash-out link sets severity.
- Logic + referral graph: cycle profit needs the reward-on-refund
  clawback absence to be net-positive; model the full loop.
- Logic + entitlement + data access: free tier reaching paid export
  becomes other-tenant data only with a separate authorisation
  failure; keep claims separated.
- Chain rule: every link gets its own invariant, control, and
  persisted proof. The chain's severity is capped by its weakest
  proven link, and the report names the root rule to fix first.

## 10. Remediation & retest verification

Fixes that close logic flaws:

1. Server-side price/total computation from catalogue and rule
   engine; client totals treated as display hints, mismatch rejected.
2. Atomic state transitions with an explicit allowed-transition
   table enforced server-side; commit steps idempotent.
3. Single-use enforced by unique constraint at redemption scope;
   refund restoring value only when the original redemption is
   reversed in the same transaction.
4. Ledger-based balances: every credit/debit an append-only entry,
   balance derived, refunds bounded by prior charges in the ledger.
5. Entitlement checks at the API layer per request, not UI hiding;
   downgrade/cancel effective timestamps enforced on read.
6. Referral rewards vested after payment settlement, clawed back
   on refund, self/cycle detection on the reward graph.
7. Rounding policy defined once (per-order, banker or half-up),
   splits reconciled to the original amount.

Retest: rerun baseline, the exact deviation, the negative control,
and the nearest boundary variants (the fix often moves the hole one
field over). Pass = deviation rejected or clamped with ledger
unchanged, legitimate flow still completes, and the second-account
scope check still behaves. Verify historical abuse artifacts were
cleaned or explicitly accepted by the program.

## 11. Coverage ledger states

| State | Entry criterion | Exit criterion |
|---|---|---|
| `inventoried` | Flow + actors + value movement named | Invariant written |
| `modelled` | Invariant + source of truth recorded | Baseline run |
| `baseline-clean` | Legitimate flow matches invariant table | Deviations run |
| `deviation-negative` | Single-variable probes all rejected/clamped | Variants exhausted or closed |
| `signal` | Deviation accepted, consequence unpersisted/unproven | Proof packet completed |
| `ambiguity` | Rule source is assumption or conflicting copy | Program clarifies or universal invariant found |
| `confirmed` | Full proof packet (§6) complete | Report filed |
| `blocked-scope` | Commerce abuse excluded by program | Scope changes |
| `blocked-fixture` | No test payment/second account available | Fixture obtained |
| `not-applicable` | No money/entitlement/state rule in flow | — |

Rules: `ambiguity` is a terminal state for reporting purposes until
clarified — do not file it as a finding; every `confirmed` entry
carries its value ceiling and unwind status; flows closed as
`deviation-negative` list which probe families were actually run.
