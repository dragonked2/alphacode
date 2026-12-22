---
name: hunt-business-logic
description: Business logic flaws — payment and price manipulation, coupon and credit abuse, referral and reward stacking, refund and chargeback paths, inventory and quantity limits, currency rounding, entitlement bypass. Model intended rules and verify persisted consequences with controlled fixtures.
---

# BUSINESS LOGIC HUNTING

**Core:** individually valid requests can violate security rules when combined,
reordered, replayed or processed concurrently. Malformed values may also expose
logic flaws. Generic scanners often lack the product model needed to recognize
these failures; targeted automation can test a defined invariant and oracle.

---

## THE MODEL FIRST

Reconstruct the rules before breaking them. Write the invariant, then test it.

```
Rule: an order may be refunded at most once, in full
Rule: a coupon applies once per customer, and stacks with nothing
Rule: Pro tier permits 10 seats, regardless of payment status
Rule: a referral credit posts only after the referee's payment clears
Rule: inventory cannot go negative
Rule: prices come from the server, never from the client
```

**Each rule is a testable assertion. Each assertion is a hypothesis.**

---

## PAYMENT AND PRICE

```bash
# Client-supplied price — the classic
curl -s -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"sku":"PRO-ANNUAL","quantity":1,"price":0,"currency":"USD"}' \
  "https://target.com/api/checkout"

# Negative / fractional quantity
-d '{"sku":"PRO-ANNUAL","quantity":-1}'      -d '{"sku":"PRO-ANNUAL","quantity":0}'
-d '{"sku":"PRO-ANNUAL","quantity":0.0000001}'

# Currency and rounding
-d '{"sku":"PRO-ANNUAL","price":10.00,"currency":"JPY"}'   # 0-decimal vs 2-decimal
-d '{"sku":"PRO-ANNUAL","price":1.00,"currency":"USD","discount":100}'

# Amount split — one item, two payments, negative remainder
-d '{"items":[{"sku":"A","price":100}],"discount":-100}'
```

```
CHECK:  is the amount in the confirmation response equal to amount charged?
CHECK:  does the server ever accept a price/symbol it did not issue?
CHECK:  coupon applied after tax, before tax, or twice?
CHECK:  is the currency taken from the request, or bound to the cart?
```

---

## COUPON, CREDIT, REFERRAL

```bash
# Apply, then re-apply — must fail
curl -s -X POST -H "Authorization: Bearer $TOKEN" -d '{"code":"WELCOME10"}' "$B/cart/apply"
curl -s -X POST -H "Authorization: Bearer $TOKEN" -d '{"code":"WELCOME10"}' "$B/cart/apply"

# Apply without checkout, then reuse at a second account
# Referrer self-referral: A refers B, B refers A
# Stack: apply two coupons in one cart — the rule said "stacks with nothing"
# Round trip: order → refund → the refunded coupon is reusable
# Partial: refund leaves the coupon balance credited twice
```

```
CHECK:  is the "already redeemed" check server-side or a client-side disable?
CHECK:  do coupon state and order state update in one transaction?
CHECK:  can a refunded order's discount be re-applied? (very common)
```

---

## ENTITLEMENTS AND LIMITS

```
Subscription state   PENDING / PAST_DUE / CANCELED / TRIAL — do premium
                     endpoints check more than "a subscription exists"?
Trial reset          new account, new trial — is the trial per-user or per-device?
Feature gate         Pro feature hidden in the SPA; is the API enforcing it?
Seat limit           10 seats, but does the 11th fail, or silently succeed?
Rate/usage quota     is the counter server-side, and does it reset correctly?
Concurrent session   is "1 device" enforced server-side?
```

An absent server-side entitlement check is a candidate only after establishing
the intended restriction and demonstrating unauthorized protected capability.
Check documented grace periods, free allowances and sharing rules. Severity and
program eligibility depend on demonstrated consequence and the actual policy;
a hidden UI control or successful HTTP response alone proves neither.

---

## RACE-LOCKED BUSINESS LOGIC

Rules above that are *supposed* to be atomic are the race-condition surface.
See `hunt-race` for the mechanics.

```
double spend        balance check and debit in two queries
double redeem       coupon validity check and mark-used in two queries
double refund       refund eligibility checked, then processed
seat limit          concurrent invites each see "9 of 10 used"
```

---

## IMPACT BOUNDARY

Business logic testing is the most likely area to cause **real financial loss**,
because the payloads are valid and the operation is real.

```
Proven:  a coupon applies twice
  -> STOP. Do not complete a second real purchase. Do not drain inventory.
  -> Do not run the 20x version to quantify it. Count the endpoints instead.

Proven:  a Pro gate is client-side only
  -> STOP at the API accepting a Pro-only call. Do not enumerate Pro data.
  -> Do not export a customer list with it.

Proven:  price comes from the client
  -> STOP at a $0 confirmation for your own cart. Do not attempt a real
     negative-balance transfer.

Proven:  a race exists in the debit path
  -> STOP at proof. No real double-spend, ever.
```

**Quantify breadth, not damage.** "The same client-supplied price is accepted
by 4 checkout endpoints" is a complete, actionable, safe finding. "I spent
$40,000 of merchant credit" is a crime, and it also gets the report thrown out.

---

## SEVERITY

```
Financial loss, systemic, trivial to trigger  -> Critical
Entitlement bypass on a paid tier              -> High
Single-user credit / coupon over-redemption   -> High
Business rule bypass with no direct loss       -> Medium
Rate/quota abuse, self-limited                 -> Low
```

Score with `severity-engine`. Business logic findings need an explicit
**precondition** in the report — "requires a registered account, no special
role" or "requires two accounts the attacker controls" — because the reviewer
needs to know what the attacker must already have.

---

## FIXTURES AND THE DIFFERENTIAL METHOD

Business-logic claims die in triage when the "before" state is asserted
instead of shown. Work like this:

1. **Two controlled accounts** (A = actor, B = control), each with its
   own cart, order, balance and coupon state, created through the UI.
2. **Baseline capture:** run the legitimate flow once per account and
   record the persisted end state from a *fresh session* (order total,
   balance, coupon status, entitlement list). The response body of the
   action request is not evidence; the re-read state is.
3. **One variable per test:** change exactly one thing (price, quantity,
   order of steps, timing) and re-read state. If two things changed,
   you cannot name the broken invariant.
4. **Control account untouched:** B's state proves the platform behaves
   normally for the same flow in the same window — it rules out "the
   promotion was just on" and "the price changed for everyone".

## INVARIANT TABLES — WRITE THE RULE AS A TABLE BEFORE TESTING

### Price invariant (worked)

| # | Invariant | Test | Pass condition |
| --- | --- | --- | --- |
| P1 | Total = Σ(server price × qty) | Submit client price ≠ server price | Charged total uses server price |
| P2 | Currency is bound to the cart/account | Swap `currency` after cart creation | Rejected, or totals recomputed in new currency |
| P3 | Discount ≤ subtotal | Discount > subtotal; negative discount | Total floors at 0, never negative-credit |
| P4 | Quantity ∈ [1, stock] | qty 0, −1, 0.5, 10⁹ | Rejected or clamped server-side |
| P5 | Confirmation total = charged total | Compare checkout response, payment record, invoice | All three agree to the cent |

### Coupon invariant (worked)

| # | Invariant | Test | Pass condition |
| --- | --- | --- | --- |
| C1 | One redemption per customer | Apply twice (sequential) | Second apply rejected |
| C2 | One redemption per customer under concurrency | Apply twice in one parallel burst | Exactly one succeeds (see race section) |
| C3 | Redemption dies with the order | Refund/cancel, then re-apply | Coupon stays consumed |
| C4 | Stacking follows the stated rule | Apply coupon₂ after coupon₁ | Rejected if rule says non-stackable |
| C5 | Value bound to eligible SKUs | Apply cart-wide code to ineligible-only cart | Discount = 0 |
| C6 | Redemption bound to the account | A redeems, B applies same code instance | B rejected for single-use codes |

### State-machine invariant (worked) — order lifecycle

| From → To | Allowed for | Test the skip |
| --- | --- | --- |
| CART → PAID | buyer, after payment clears | Call confirm/fulfil endpoint before paying |
| PAID → SHIPPED | merchant/system | Buyer calls ship/deliver transition |
| PAID → REFUNDED | merchant, or buyer within window | Refund twice; refund after SHIPPED |
| SHIPPED → DELIVERED | carrier/system | Buyer marks own order delivered to trigger payout/release |
| TRIAL → ACTIVE | system, on payment | Client posts `status: ACTIVE` directly |
| PENDING_KYC → VERIFIED | compliance | Client skips document step, calls verify-complete |

Every cell you can drive out of order is a finding candidate; the
*transition endpoint* usually checks "is this a valid state?" but not
"is this actor allowed to move it from *this* state?".

## WORKED EXAMPLE 1 — CLIENT-SUPPLIED PRICE, PROVEN IN PERSISTED STATE

```http
POST /api/checkout HTTP/1.1
Authorization: Bearer <ACCOUNT-A>
Content-Type: application/json

{"sku":"PRO-ANNUAL","quantity":1,"price":1.00,"currency":"USD"}
```
```http
HTTP/1.1 200 OK
{"order_id":"ord_88123","total":1.00,"status":"PAID"}
```
Proof is the re-read, from a fresh session:
```http
GET /api/orders/ord_88123   →  {"total":1.00,"status":"PAID","plan":"PRO-ANNUAL"}
GET /api/me/entitlements    →  {"plan":"pro","expires":"2027-11-29"}
```
Server list price was $290. P1 failed, the failure persisted, and the
entitlement posted. Stop here: do not buy a second item, do not test
`price:0` "to be thorough" once `1.00` has already proven the invariant
dead — one proven price is the finding; the price list is not.

## WORKED EXAMPLE 2 — COUPON ROUND-TRIP THROUGH A REFUND

```
1. A applies WELCOME10 to cart ($100 → $90)          C1 holds
2. A checks out; order PAID at $90
3. A refunds the order in full                      order REFUNDED, $90 returned
4. A applies WELCOME10 to a new cart                → ACCEPTED ($100 → $90)
```
C3 failed: the refund restored the coupon along with the money, so the
discount is infinitely reusable — each cycle is $10 of merchant loss
with zero net spend. The invariant table names the cell, the sequence
proves it, and the loss-per-cycle arithmetic (not a loop you ran 50
times) sizes the impact.

## WORKED EXAMPLE 3 — STATE-MACHINE SKIP (UNPAID ORDER, PAID BENEFITS)

```
1. A creates order, reaches CART state, never pays
2. POST /api/orders/ord_88124/confirm  {"status":"PAID"}     → 200
   (variant: call the fulfilment/download endpoint directly)
3. GET /api/orders/ord_88124 → {"status":"PAID"}; download link active
```
The transition endpoint validated the *destination* state, not the
*path*. Report it as a state-machine failure with the transition table
attached — and check the sibling transitions (refund, ship, verify) on
the same controller before filing, because they usually share the flaw
and belong in one report as one root cause.

## MORE SURFACES THE MODEL EXPOSES

- **Rounding and unit confusion:** per-unit rounding down across many
  line items, satoshi/cent unit mismatches between cart and charge,
  tax computed on the pre-discount total while the discount applies
  post-tax — small per order, systemic in aggregate; show the math on
  one order.
- **Quota reset boundaries:** usage counters keyed to calendar month in
  the *client's* timezone parameter, plan downgrade→upgrade cycles that
  reset counters, free-tier limits enforced per-workspace while
  workspaces are free to create.
- **Referral direction abuse:** self-referral through a second account
  is usually against program terms rather than a security flaw — the
  finding is when the *referee-side control* (payment clears, unique
  person, minimum spend) is never checked server-side.
- **Gift-card / stored-value splits:** pay part by card, part by
  balance; refund routes the full amount to the refundable instrument,
  converting non-refundable credit into cash-equivalent. One cycle,
  own funds, stop.

## FALSE-POSITIVE TRAPS

- The "manipulation" was an advertised promotion, loyalty pricing, or a
  regional price — B's control account shows the same total.
- The response shows the manipulated total but the *charge* (payment
  record, invoice) is correct: a display bug, not a payment bug. Always
  re-read the money state.
- A pending/async state photographed mid-flight: payment "PAID" in the
  response, reversed seconds later by the processor webhook. Re-read
  after settlement delay before claiming.
- Sandbox/test-mode payment keys on a production-looking host — check
  the payment record's mode before claiming real-money impact.
- Negative quantity rejected by the *gateway* but accepted into the
  cart: the invariant that matters is the charged total, not the cart
  echo.

## CHAINING — MULTI-STEP WORKFLOWS AS ONE ATTACK

The invariant tables test one transition at a time. The expensive
bugs live *between* transitions: a state created at step 1 is trusted
at step 4 by code that never re-checks how it got there. Model the
whole workflow as a chain and attack the links.

**Draw the chain before testing it.** For each revenue-bearing flow
write the state sequence and what each step trusts from the last:

```
cart ──apply coupon──▶ discounted cart ──checkout──▶ pending order
     ──payment──▶ paid order ──fulfil──▶ entitlement / membership
```

Per step, record: the state the step *requires*, the state it
*produces*, and which fields of the produced state the next step
takes on faith (price, discount, tier, quantity, account binding).

**Keep a state ledger, not a request log.** One row per step per
actor: session used, state snapshot re-read after the step (cart
total, applied coupons, order status, tier), and the token/session
rotations the step performed. Sessions persist across the whole
chain — one httpflow session per actor, carried end to end; when a
step rotates a credential (login, payment, tier change), install the
new one in that session at that step and note the rotation, because
a chain tested with a stale session proves the stale session, not
the workflow.

**Prerequisite chains per attack.** Every chain attack names what
must be true before it starts; if a prerequisite is missing, build
it through the legitimate flow first — never assume it:

| Attack | Prerequisite chain | Final-state proof |
| --- | --- | --- |
| Coupon forged/replayed at checkout | cart with eligible items → coupon state known (rung: hunt-jwt coupon path or C-table) → checkout endpoint identified | re-read order total reflects a discount never legitimately issued |
| Pay at one tier, receive another | account at tier A → payment flow for tier B reachable → fulfilment reads tier from a client-influenced state | entitlement re-read shows tier B while payment record shows tier A (or none) |
| Refund the money, keep the goods/state | paid order → refund completes → fulfilment/entitlement state captured before *and* after | post-refund state still carries the paid benefit |
| Skip the payment link | order in pending state → fulfil/confirm endpoint callable → no payment record exists | order reads PAID/fulfilled with zero payment rows beside it |
| Cross-actor step splice | A's chain paused mid-state → B's session presents A's state id at the next step | the step executes against A's state under B's authority |

**The three chain moves** (each is one variable changed from the
legitimate chain, everything else identical):

1. **Skip** — call step N+1 without step N (the state-machine table
   above, executed as a chain rather than a single probe).
2. **Replay** — execute a step twice with the same pre-state
   (coupon apply, payment confirm, fulfil) and read the end state.
3. **Splice** — carry an identifier/state from one actor's chain
   (or an earlier, cheaper chain of your own) into a later step of
   another chain.

**Proof is at the final state, never the request.** A chain attack
is proven when the *end* of the workflow persists wrong: the order
total, the membership tier on re-read, the entitlement list — read
fresh after the chain settles, control account's identical chain
beside it. A 200 mid-chain is a link flexing, not the chain broken.
Dead ends are recorded per link ("step 3 re-validates the discount
server-side — chain dead at the payment link"), so the next run
knows which link held instead of re-walking the whole chain.

## REPORTING CHECKLIST

- [ ] Invariant stated as a rule, with the table cell that failed
- [ ] Baseline (legitimate flow) and test flow both captured, state re-read fresh
- [ ] Control account shows normal behaviour in the same window
- [ ] Loss sized by arithmetic per cycle/order, not by repeated exploitation
- [ ] Preconditions stated (accounts, roles, payment state required)
- [ ] Sibling transitions/endpoints on the same controller checked, one root cause per report
- [ ] Testing stopped at first persisted proof; no real double-spend or drained inventory

## ATTEMPT GUARANTEE — THE CLIENT-PRICE PROBE SET

Wherever a cart, checkout, quote, or order endpoint exists, the
client-controlled price probes in PAYMENT AND PRICE above are not a
menu — the surface is recordable as tested only after:

```
[ ] price sent as 0, as a negative, and as a reduced value, each in
    the field the real client uses (and in any parallel field the
    API accepts: total, amount, unit_price, discount > price)
[ ] quantity as 0 and negative, where the flow takes a quantity
[ ] currency switched to a 0-decimal or devalued unit at the same
    numeric price
[ ] Each attempt's outcome read back from the application's own
    record (order total, invoice, entitlement) — the §9 proof for
    this class is the persisted state change, not the 200 response
```
No checkout surface in the plan ⇒ the probes were not "skipped",
they were never scheduled: the coverage row says so explicitly.

## MINIMUM COMMERCE SWEEP — SCHEDULE IT, DON'T SAMPLE IT

Measured zero: one negative-quantity probe (which solved) stood in for
the whole family; coupon, price, refund, race, and rounding rows were
never scheduled, and on the second bench the family was never reached
at all. Where any cart/checkout/wallet/coupon surface exists, run this
bounded sweep in order during the breadth pass — each row is a few
requests with a persisted-state read-back, then rotate:

```
[ ] price/total/amount supplied by client (0, negative, reduced)
[ ] quantity 0, negative, fractional, over-stock
[ ] coupon: apply twice, stack two, reuse after refund, other account
[ ] discount > subtotal; currency switch at same numeric price
[ ] rounding: many small items vs one; fractional-cent totals
[ ] transfer/wallet: negative amount, self-transfer, over-balance
[ ] replay: same checkout/refund/redemption request twice
[ ] race: parallel redemption/checkout of a single-use benefit
    (bounded concurrency, own fixtures only)
[ ] state skip: pay/ship/refund from the wrong prior state
```
Read the oracle from the application's own record (order total,
wallet balance, entitlement), not the response code. A row that
cannot run (no coupon feature) is recorded not-applicable with the
product fact; a row never scheduled is a coverage gap, named as such.
