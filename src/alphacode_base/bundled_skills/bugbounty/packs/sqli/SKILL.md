---
name: pack-sqli
description: Decision pack for SQL injection — channel selection, stop-at-proof extraction limits, DBMS/ORM calibration, severity and ledger states above hunt-sqli.
---

# Pack: SQL Injection

This pack is the decision layer. `hunt-sqli` owns payloads per DBMS,
blind technique, and WAF escalation; this file owns when an anomaly
becomes injection, how much extraction proof requires (very little),
and how ORM/second-order variants are judged. Load both. The
stop-at-proof rule here overrides any extraction technique there.

Decision summary:

| Question | Answer rule |
|---|---|
| Error message with SQL text — finding? | Lead. Controlled differential is the finding. |
| How much data to extract? | Version/db/user + one self-owned canary row. Then stop. |
| Boolean difference once? | Noise until repeated against controls. |
| ORM in use — safe? | Only if no raw fragments, ordering, or operator injection. |
| Time delay — proof? | Only calibrated, repeatable, dose-responsive. |

## 1. Scope & safety gate

- Extraction ceiling, absolute: DBMS version, current database, current
  user, and at most one canary record you planted or own. No user
  tables, no password hashes, no other tenants' rows, no schema dumps
  beyond what naming the injection point requires.
- No write primitives: no `INSERT`/`UPDATE`/`DELETE`/`DROP`, no stacked
  queries with side effects, no file read/write functions, no
  out-of-band exfiltration channels carrying real data. If a probe
  accidentally mutates, stop and disclose in the report.
- Time-based probes: smallest delay that calibrates, few repetitions,
  never on endpoints where delay ties up scarce workers for other
  users; avoid during program-declared peak/blackout windows.
- Authentication-bypass via injection: prove against your own fixture
  account only; logging in as a real user is harm, not proof.
- Respect program rules excluding automated scanners or specific
  endpoints (payment, auth) from injection testing; those cells park.
- Second-order: stored probes go in your own records and are cleaned
  up; never plant payloads in fields other users' workflows process.
- If responses begin returning third-party data unprompted, stop,
  record the fact and field names only, and report.

Gate output: extraction ceiling acknowledged, canary record identity,
permitted channels (error/boolean/time/OOB-canary), excluded endpoints.

## 2. Threat model & invariant

Invariant: user input never changes the structure of a query. Values
are bound as parameters; identifiers (table, column, sort direction),
operators, and query fragments come from server-side allowlists, never
from request data, at every layer including ORM escape hatches and
reporting/export query builders.

Failure shapes:

- Classic in-band: error-based or union-based, data in response.
- Boolean blind: true/false oracle via content, status, or size.
- Time blind: conditional delay oracle.
- Out-of-band: DNS/HTTP callback carrying a canary value — proof
  channel only in this pack, never a data channel.
- Second-order: payload stored safely, later concatenated into a query
  by another feature (admin search, export, cron, migration).
- ORM injection: raw fragments, `orderBy`/`sort` identifier injection,
  operator/object injection in query DSLs, unsafe `where` string
  interpolation behind a safe-looking API.
- NoSQL sibling: operator injection in document stores is a different
  class with similar decisions; do not file it as SQLi (see hunt-nosql).
- Auth-query injection: login/reset queries where boolean control
  equals authentication bypass.
- Identifier injection: table/column/sort/group-by from input; often
  blind and underrated because no union is possible.

Attacker model: unauthenticated or low-privilege user controlling a
parameter that reaches a query, seeking data beyond their authorization
or authentication bypass. If the parameter is only reachable by admins
querying their own tenant, impact collapses — role context is part of
the claim.

## 3. Surface inventory (where it hides, signals)

Inventory query-shaped features; parameters are secondary.

High-yield surfaces:

- Search, filtering, faceting, sorting, pagination cursors.
- Reports, exports, dashboards, admin grids with column selectors.
- Login, password reset, invite lookup, API-key lookup.
- IDs in paths where the lookup is hand-rolled (legacy endpoints).
- GraphQL arguments feeding resolvers that build queries (discovery via
  `pack-graphql`, proof via this pack).
- Import/mapping tools, saved searches, alert rules, audit-log queries.
- Geo/distance, date-range, and "advanced query" DSL features.
- Stored fields later used in admin/support search (second-order).
- Error pages and debug modes leaking query fragments — signals, and
  sometimes an information-disclosure cell of their own.

Signals:

- Sort/order/direction parameters, column-name parameters, `fields=`
  selectors — identifier injection candidates.
- Filter DSLs accepting operators (`$gt`, `like`, `in`) from JSON.
- Behaviour differences between string and numeric contexts; quotes
  causing 500s while other punctuation does not.
- ORM error text, SQLSTATE codes, query timing proportional to result
  size, `LIKE` wildcard behaviour (`%`, `_`) in search.
- Legacy/versioned endpoints beside a modern ORM-backed twin.
- WAF presence: note it; a blocked probe says nothing about the query.

Prioritize: unauthenticated query surfaces > authenticated search/report
> admin-only > second-order requiring victim workflow.

## 4. Detection workflow (ordered experiments, controls)

Fixtures: a canary record you own with a unique marker, reachable
through the feature under test; a second account if tenant scoping
matters to impact.

Ordered experiments:

1. Baseline: normal value, record status, size, content shape, timing
   distribution over a few requests.
2. Syntax probe: quote/bracket/comment characters appropriate to
   context; record error or behaviour change. One probe class at a time.
3. Boolean pair: condition known true vs known false, syntactically
   parallel, differing only in truth value. True must match baseline
   shape; false must differ predictably.
4. Oracle validation: condition on a known fact (canary marker prefix,
   current database name length range) answered correctly both ways.
5. Channel selection: error > union > boolean > time > OOB-canary, in
   that preference; use the least invasive channel that proves control.
6. Minimal proof extraction: version, database, user; one canary row
   field. Stop. This is the ceiling from section 1.
7. Context mapping: numeric vs string, identifier vs value, LIKE
   pattern vs equality — determines fix and severity, recorded for
   triage.
8. Sibling sweep: same parameter name on other endpoints, same feature
   via API/mobile/GraphQL, stored-field second-order triggers. Each
   sibling its own cell; do not assume shared code.
9. Auth-context check: role required, tenant scoping of the underlying
   query (does injection escape tenant filter or only reorder within
   it) — argued from canary behaviour, not by reading other tenants.

Controls: boolean pair repeated to exclude caching/A-B variance;
timing calibrated with no-delay and known-delay requests interleaved;
syntax probe compared against a benign punctuation control. If the
differential cannot be reproduced on demand, it is a lead, not a
finding, however suggestive the first response was.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by decision purpose; concrete strings per DBMS live in
`hunt-sqli`. All probes target your canary or metadata about the
connection itself.

- Syntax/context probes: quote, comment, parenthesis balance tests.
- Boolean pairs: tautology/contradiction in value context; `AND`/`OR`
  variants matched to numeric vs string context.
- Error elicitation: type-conversion and duplicate-key style errors
  that echo a canary value or version string, where DBMS supports it.
- Union shape probes: column-count discovery, then a single row
  carrying marker + version/db/user. No table exploration beyond
  confirming the canary table if needed for the report.
- Time conditionals: smallest calibrated delay, condition on known
  fact, interleaved controls.
- Identifier probes: sort column/direction substitutions from a small
  allowlist-escape set; case-expression ordering as boolean oracle on
  canary data.
- LIKE/wildcard probes: `%`/`_` behaviour to distinguish pattern
  injection from full SQLi; severity differs, name it correctly.
- Operator/DSL probes: JSON operator objects where the API accepts
  structured filters; classify as ORM/NoSQL sibling if no SQL exists.
- Second-order canaries: stored marker payloads in your records,
  triggered through your own use of the downstream feature.
- OOB canary: callback containing only a token you chose, proving
  query execution reached the network function; no data payloads.

Forbidden in this pack: dumping tables, credential/hash extraction,
file read/write, stacked mutations, bypassing into real accounts,
scanner-driven mass extraction. Automated tools, where program rules
allow them at all, run in detection-only mode with the ceiling above.

## 6. Proof packet (exact artifacts required to claim)

- Injection point: endpoint, parameter, context (value/identifier/
  operator), authentication and role required.
- Baseline + syntax probe + boolean pair transcripts, with the true
  case matching baseline and false case differing as predicted.
- Oracle validation: known-fact condition answered correctly.
- Minimal extraction evidence: version/database/user output, and/or
  canary row marker returned through the injection. Nothing beyond.
- Channel statement: error/union/boolean/time/OOB, with timing data
  (samples, medians, controls) for time-based claims.
- Tenant/role scope argument: what data class the query can reach,
  evidenced by canary behaviour and feature design, labelled inference
  where not directly shown.
- Restraint note: extraction ceiling observed, no third-party data
  accessed, cleanup of stored canaries.
- Reproduction steps triage can run with their own fixture in minutes.

Error text alone, a single timing outlier, or a scanner banner without
the differential packet is a lead. Claims of "full database compromise"
require the scope argument, not adjectives.

## 7. False-positive guards (look-alikes and how to kill them)

- Generic 500 on quote: input validation or WAF, not injection. Kill:
  boolean pair must control behaviour, not merely break it.
- Boolean difference from caching, pagination, or A/B tests. Kill:
  repetition, cache-busting, interleaved true/false ordering.
- Timing variance from load. Kill: calibrated interleaved controls,
  dose-response (double condition, double delay), median statistics.
- LIKE wildcard search working as designed. Kill: pattern behaviour
  without syntax control is at most information disclosure by design;
  check whether wildcards escape tenant scope before claiming.
- ORM operator acceptance that only filters own data. Kill: scope
  argument — operator injection within own tenant may be low/none.
- Error-based echo of your own input, not query results. Kill:
  extracted value must be something you did not supply (version, db).
- Second-order payload that never reaches a query. Kill: trigger the
  downstream feature yourself; untriggered storage is a lead.
- Injection in a mock/demo dataset or intentionally vulnerable
  training surface in scope by mistake. Kill: confirm production data
  context with canary record before claiming severity.
- Duplicate root cause across endpoints sharing one query builder.
  Kill: one report, entry points listed; siblings still ledgered.

## 8. Severity & impact calibration

- Critical: unauthenticated injection with data extraction channel, or
  auth-query injection yielding authentication bypass, or injection
  escaping tenant isolation to other tenants' data classes.
- High: authenticated low-privilege extraction, boolean/time blind
  with reliable oracle over sensitive data, identifier injection
  enabling data ordering oracle over sensitive fields.
- Medium: blind injection over low-sensitivity data, injection
  confined to own tenant but exposing fields the UI withholds,
  second-order requiring admin workflow trigger.
- Low: error-only with no extraction channel proven, wildcard/LIKE
  scope escape with metadata-only exposure, admin-only injection into
  own-tenant reporting.
- Informative/none: syntax errors without control, operator filtering
  of own data by design, injection-shaped behaviour in demo data.

Modifiers: channel reliability (in-band > boolean > time), auth
required, tenant escape, data sensitivity of reachable tables argued
from feature design. Blind does not mean low — a reliable boolean
oracle over credential tables is high/critical; an in-band union over
public catalogue data may be medium. Rate reachable data, not payload
cleverness.

## 9. Chaining (what it combines with)

- Auth-query injection → authentication bypass on fixture; stop at
  proof of session for your own account.
- Injection + IDOR-shaped query (no tenant filter) → cross-tenant
  extraction path; scope argument carries the chain (see `pack-idor`).
- Second-order injection + admin search/export → admin-context data
  exposure; trigger workflow is part of the proof.
- Error disclosure (verbose SQL errors) + blind injection → channel
  upgrade; report root cause once, note the amplifier.
- GraphQL argument → resolver query injection; discovery and proof
  split across packs, single finding.
- Injection in password-reset lookup → token oracle; prove against
  your fixture's token existence only, never redeem another's.
- Sort/identifier injection + export → bulk ordering oracle; impact
  argued from exported field sensitivity.

No chain may be used to justify exceeding the extraction ceiling.
Chains are argued from proven control plus documented feature design.

## 10. Remediation & retest verification

Expected fix shapes:

- Parameterized queries/prepared statements for all values; ORM query
  builders used without raw string interpolation.
- Server-side allowlists for identifiers: sort columns, directions,
  table/column selectors mapped from enums, never passed through.
- Structured filter DSLs validated against an operator allowlist with
  typed values; LIKE patterns escaped with explicit `ESCAPE`.
- Least-privilege DB account: no file privileges, no cross-schema
  access beyond application need; tenant filter enforced in query
  layer, not only in handlers.
- Verbose SQL errors suppressed in production responses.

Retest: replay baseline/syntax/boolean packet; confirm true/false pair
now behaves identically (both treated as literal values); probe sibling
parameters and the second-order trigger; verify legitimate search,
sort, and filter behaviour including wildcard characters in real data.
Check error responses no longer leak query text. Record DBMS/channel
evidence observed; a WAF rule alone is not a fix — if probes are merely
blocked at edge, say retest is inconclusive for root cause.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: endpoint × parameter × context (value/identifier/
operator) × role. Stored fields get a second row for the downstream
trigger.

States:

- `confirmed`: differential packet + minimal extraction complete.
- `lead-anomaly`: syntax/timing anomaly without controlled oracle.
- `negative`: baseline, syntax probe, and boolean pair run; no
  differential; identifier parameters checked against allowlist
  behaviour. A WAF block alone is not negative.
- `blocked-edge`: probes stopped by WAF/validation before reaching
  application; root-cause state unknown, named as such.
- `parked-policy`: scanner/auth-endpoint restrictions or extraction
  rules prevent the workflow; cite rule.
- `parked-trigger`: second-order payload stored, downstream trigger
  requires role/workflow unavailable to fixtures.
- `untested`: query-shaped surface inventoried, not probed.
- `out-of-scope`: excluded surface; cite rule.

Coverage summary: counts per state, plus unauthenticated and
search/report surfaces still untested or blocked-edge. "SQLi covered"
requires every query-shaped feature resolved per parameter context,
with blocked-edge never silently counted as negative.
