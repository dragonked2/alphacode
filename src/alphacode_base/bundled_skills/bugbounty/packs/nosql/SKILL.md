---
name: pack-nosql
description: NoSQL injection decision pack — prove operator/query-structure injection with own-account canaries, or close query surfaces with type controls.
---

# Pack: NoSQL Injection (decision layer)

Companion to `hunt-nosql`, which catalogs operator spellings per
database. This pack decides whether user input changed query
*structure* (operators, logic, projection) rather than merely query
*values*, and how to prove that inside your own accounts without
touching anyone else's data.

## 1. Scope & safety gate

- Authorized scope, your own accounts and records. Every probe is
  designed so that even total success returns only your canary
  records or a boolean about your own data.
- Never use operator probes to enumerate, extract, or authenticate as
  other users. Auth-bypass-shaped probes run only against accounts
  you created, with credentials you set, and the "bypass" lands in
  your own account.
- No destructive operators, no update/delete injection proof on
  shared data, no regex or script-expression probes that could scan
  or stall a shared collection. Performance-affecting probes
  (unanchored regex, `$where`-style script) are lab-only; on shared
  systems they are argued from structure proof, not run.
- Blind extraction techniques are out of bounds as proof: a boolean
  differential on your own canary record proves structure injection;
  character-by-character extraction of anything proves only excess.
- Stop conditions: a probe returns records that are not yours (stop,
  do not page through them, record count and timestamp, disclose),
  or response behavior suggests collection-wide scans.

## 2. Threat model & invariant

Document/column stores build queries from structured input. If user
input is merged into a query object without type enforcement, a value
position can become an operator position: comparisons, logic,
existence, regex, or nested-path conditions the developer never
wrote.

Invariant to test, per query surface:

> User input occupies value positions with enforced types; it cannot
> introduce operators, logic structure, field paths, or projection
> changes into the executed query.

Failure shapes:

| Shape | Meaning |
|---|---|
| Operator injection | Object where a scalar was expected becomes a comparison/logic operator |
| Type juggling | String/number/boolean confusion changes match semantics |
| Field-path injection | Dotted/bracketed keys reach nested fields not intended as filters |
| Logic injection | `$or`-style structure widens a query beyond its intended scope |
| Projection/sort injection | Input controls returned fields or ordering, leaking via presence/order |
| Second-order | Stored value later used as query structure by jobs/search |

Note the trust boundary: JSON APIs hand the attacker structured input
by default; form/query-string parsers manufacture structure from
bracket notation. Both are in scope; they fail differently.

## 3. Surface inventory

Inventory query-building surfaces:

- Login/lookup by username, email, token, invite code — equality
  queries where operator injection changes who matches.
- Search/filter endpoints: every filter field, sort field, and
  pagination cursor that reaches a query builder.
- ID lookups where the id type is ambiguous (string vs ObjectId-like
  vs number).
- GraphQL/REST fields typed loosely (JSON scalar, free-form filter
  objects, "where" passthroughs).
- Admin/reporting queries, export filters, saved-search features
  (stored query structure).
- Webhook/import handlers that query by attacker-supplied keys.

Plant canary records: two accounts you control with known field
values (a unique canary string in a searchable field, known
passwords), plus records differing in exactly one field so boolean
differentials have a clean oracle. Record for each surface: expected
types per field, auth required, response visibility (records,
count, boolean, timing), and whether results are scoped to your
tenant by an additional server-side condition — that scoping
condition is often what an injected logic operator tries to escape,
and whether it can is the severity question.

## 4. Detection workflow (ordered experiments, controls)

1. **Baseline equality (control).** Query your canary value; confirm
   exactly your record returns. Query a nonexistent value; confirm
   empty. This pair is the oracle.
2. **Type probe.** Send the field as a different scalar type (number
   for string, boolean, null). Behavior change reveals type handling;
   clean rejection is a control.
3. **Operator-position probe.** Send an object where the scalar was,
   carrying an operator that matches your canary by construction
   (e.g. not-equal to a value your record is not, or greater-than a
   floor your record exceeds). Returning your record where the
   baseline nonexistent-value query returned empty proves structure
   injection — using only your data.
4. **Negative operator control.** The same operator shape with a
   condition your record does *not* satisfy must return empty. Without
   this, "returned something" might be a fallback listing, not
   injection.
5. **Logic-widening probe.** Where a tenant/owner scoping condition
   exists, test whether injected logic can widen beyond it — target:
   your second account's canary record, queried from your first
   account. Crossing between your own accounts proves the boundary
   failure completely.
6. **Field-path probe.** Dotted/bracketed key reaching a nested field
   of your own record that is not an intended filter; match/no-match
   differential against controls.
7. **Auth-surface variant.** On login, operator probe against your
   own username with a wrong password baseline: success into your
   own account proves auth-query structure injection. Never aim this
   at an account you do not own, and do not iterate it.
8. **Blind differential.** Count-only or boolean responses: same
   probe/control pairs, judged on count/boolean flips. Timing is a
   last resort and needs interleaved controls; regex-based timing on
   shared collections is prohibited by §1.

Decision rule: confirmed when operator/logic/field-path probes flip
the oracle in both directions (match when condition holds for your
canary, empty when it does not), against baseline controls.

### Edge cases that change the verdict

- **Aggregation pipeline passthrough:** filter objects reaching
  pipeline stages gain operators far beyond comparison; documented
  stage allowlists decide intended vs injected.
- **Update-operator injection:** profile updates accepting operator
  keys can modify fields outside the form; test on your record with
  a harmless field, read back, revert.
- **Sort-order oracle:** ordering by a sensitive field of your own
  records can leak relative values even when fields are not
  returned; booleanize with canary records of known values.
- **Regex on your own field:** anchored pattern matching your canary
  proves regex operator acceptance without scanning others' data;
  unanchored forms stay lab-only.
- **Null/missing-field semantics:** operators matching missing fields
  can widen queries to records lacking the field entirely; your
  records with and without the field are the control pair.
- **Case-insensitive collation:** matching that ignores case or
  accents can collide distinct accounts at login lookup; test with
  your two usernames differing only by case if the product allows.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families are structural shapes; operator spellings per database live
in `hunt-nosql`.

- **Comparison-operator object:** scalar field replaced by an operator
  object satisfied by your canary, plus its unsatisfied twin.
- **Existence/type operators:** probes that match by field presence or
  type on your own records.
- **Logic-structure object:** top-level logic key combining your
  canary condition with a false condition, testing scope widening
  between your two accounts.
- **Bracket-notation form:** the same structures encoded through
  query-string/form parsers, for surfaces without JSON bodies.
- **Field-path keys:** dotted paths into nested fields of your own
  record.
- **Array-wrapped values:** array where scalar expected, testing
  implicit any-of semantics.
- **Sort/projection shapes:** input naming fields to return or order
  by, judged by whether non-intended fields of your own record
  appear or ordering flips predictably.

Out of bounds: script-expression operators, unanchored regex scans,
extraction loops, update/delete operator proof on shared data, and
any probe whose success condition is another user's record.

## 6. Proof packet

- Surface entry: endpoint, field, expected type, scoping conditions,
  auth.
- Baseline match/empty controls and canary record definitions.
- Operator probe and its unsatisfied twin, with responses showing
  the oracle flip.
- Scope statement: whether tenant/owner scoping held or was crossed
  between your own accounts.
- Auth impact if applicable: own-account login proof, with wrong-
  password baseline.
- What was deliberately not done: no other records read, no
  extraction, no destructive or scan-heavy operators.
- Failed families, for fix verification.

## 7. False-positive guards

- **Fallback listings:** some search endpoints return everything on
  unrecognized input. The unsatisfied-twin control (§4.4) separates
  fallback from injection.
- **Intended operator support:** documented filter DSLs legitimately
  accept operators; the finding is operators beyond the documented
  set or escaping tenant scoping, not operator support itself.
- **Type coercion by design:** numeric-string equivalence in a search
  field is not injection unless it changes who/what matches beyond
  intent.
- **Error oracles:** a database error echoing your operator proves
  parsing, not execution; require the oracle flip.
- **Own-record-only visibility:** operator injection that can only
  ever match your own scoped records is real but low; do not report
  it as data exposure without the scoping-crossing proof.
- **Client-side filtering:** if the server returns your records and
  the client filters, operator shapes changing client behavior are
  not server injection.

## 8. Severity & impact calibration

- **Critical:** unauthenticated auth-query injection (own-account
  proof, mechanism general), or logic injection escaping tenant
  scoping to arbitrary records.
- **High:** authenticated cross-tenant query widening, operator
  injection on sensitive lookup fields (tokens, reset codes) argued
  from structure proof.
- **Medium:** injection confined to own-tenant data with sensitive
  fields reachable via field-path/projection, blind boolean oracle
  on scoped data.
- **Low:** operator acceptance with scoping intact and only own data
  reachable, type juggling without match-semantics impact.
- Calibrate on the scoping condition: the same operator probe is
  critical or low depending on whether server-side scoping survives
  it. State which, with evidence.

## 9. Chaining

- **Operator injection → auth bypass:** login equality query; proof
  stays in your own account.
- **Field-path/projection → sensitive-field disclosure:** nested
  fields (flags, hashes-as-fields, internal notes) on records you
  can already reach; reachability of others' records is the separate
  scoping question.
- **Stored filter → second-order query:** saved searches/exports
  executing attacker structure under another context; document the
  executing context.
- **Injection + IDOR:** operator widening plus enumerable ids;
  report the boundary failures distinctly.
- No chaining into extraction or mass disclosure: the chain ends at
  the boundary crossed, evidenced by your canaries.

## 10. Remediation & retest verification

Expected fixes: schema validation with enforced scalar types before
query construction; allowlisted filter fields and operators;
parameterized query builders that cannot accept operator objects in
value positions; tenant scoping applied outside user-influenced
structure; rejecting `$`-prefixed and dotted keys in user input where
not intended.

Retest protocol:

1. Baseline canary query still matches; nonexistent still empty.
2. Operator probe and twin both return empty/rejected.
3. Logic-widening probe cannot reach second account's canary.
4. Bracket-notation encoding of the same shapes also rejected —
   JSON-only fixes leave form parsers open.
5. Sibling filter fields spot-checked; one validated field beside
   raw siblings is a partial fix.

## 11. Coverage ledger states

| State | Meaning | Evidence required |
|---|---|---|
| `confirmed-scope-escape` | Logic/operator crossed tenant/owner scoping | Two-account canary proof |
| `confirmed-auth-query` | Operator injection on login/lookup | Own-account proof + baseline |
| `confirmed-own-scope-only` | Structure injection, scoping held | Oracle flip + scoping check |
| `operator-accepted-no-flip` | Shapes parsed, oracle unchanged | Probe/twin negatives |
| `type-enforced` | Non-scalar input rejected | Type probes + errors |
| `intended-dsl-bounded` | Documented operators, scoping intact | Docs + escape negatives |
| `blocked-stop-condition` | Probe returned others' records; halted | Count/timestamp note |
| `untested` | Query surface inventoried, no probes | — |

Close the class when every query surface has a state and every
`confirmed-*` entry states whether scoping held.
