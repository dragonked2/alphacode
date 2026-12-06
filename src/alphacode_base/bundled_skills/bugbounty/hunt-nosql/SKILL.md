---
name: hunt-nosql
description: NoSQL injection hunting — MongoDB operator injection via JSON/querystring type confusion, authentication bypass with $ne/$regex, blind extraction, aggregation pipeline abuse, Couchbase/Elasticsearch query injection. Pairs with hunt-sqli, hunt-api, hunt-auth-bypass.
---

# NOSQL INJECTION — Advanced Guide

**Core:** NoSQL injection is a *type* bug before it is a syntax bug: the app expects a string, the attacker sends an object, and the query engine interprets the object's operators. Every JSON body, querystring parsed with extended syntax, and form parser that builds nested objects is a candidate.

## 1. THE TYPE-CONFUSION PRIMITIVE

```
Expected:  {"user": "alice", "pass": "secret"}
Attack:    {"user": "alice", "pass": {"$ne": ""}}        -> matches any non-empty password
           {"user": {"$gt": ""}, "pass": {"$gt": ""}}    -> first user in collection (often admin)
           {"user": "admin", "pass": {"$regex": "^a"}}   -> oracle: password starts with 'a'
```
Entry shapes to try everywhere a string is expected:
- JSON body: replace the scalar with `{"$ne": null}`, `{"$gt": ""}`, `{"$regex": ".*"}`, `{"$exists": true}`, `{"$in": ["a","b"]}`.
- Querystring (Express/qs-style parsers): `?user=admin&pass[$ne]=x`, `?id[$gt]=`, `?filter[price][$lt]=100`.
- Form bodies with extended urlencoding, and GraphQL variables (JSON end-to-end — pair with `hunt-graphql`).
- Arrays: `{"user": ["admin"]}`, `{"$or": [...]}` at the top level of a filter object the app merges into its query.

## 2. AUTHENTICATION BYPASS & BLIND EXTRACTION

- Login with `$ne`/`$gt` on the password field (above) — the canonical Critical. If username is also an operator, `$gt:""` selects the first account; enumerate order with `$regex` on the username to target a specific one.
- Blind extraction via `$regex` is a binary oracle: `^a`, `^b`, ... per character, per position. Automate against your own account first to prove the oracle, then show one character of a target field — full extraction is rarely needed for the report and often against program rules.
- `$where` / JavaScript execution (older Mongo, some ODM paths): `{"$where": "this.password.length > 5"}` as a boolean oracle; `sleep`-equivalents for timing oracles where `$where` is enabled.
- Error oracles: malformed operators (`$foo`) returning driver errors leak the ODM/driver and confirm the injection point even when results don't change.

## 3. BEYOND MONGO

- **Aggregation pipelines:** user input merged into `$match`, `$lookup`, or `$group` stages; a `$lookup` into arbitrary collections (named via input) reads data the endpoint never exposes. Pipeline-stage injection through array parameters.
- **Couchbase N1QL / Elasticsearch:** query-string query (`query_string` with Lucene syntax) accepting user input = field-level data access (`_exists_:passwordHash`-class mistakes in exposed search), script_score/painless injection in legacy clusters.
- **DynamoDB / Firestore:** filter expressions built by string concatenation; Firestore security-rules bypass via query shape (a query the rules allow that returns documents the UI filters client-side — the rules, not the query, are the boundary).
- **Redis:** user input reaching command construction (RESP injection via CRLF in values) and Lua script injection in app-built EVAL strings.

## 4. SECOND-ORDER & WRITE-SIDE

- Operators stored, then executed later: register a username/profile field containing an object through an API that stores raw JSON, then hit the flow that uses it as a query (admin lookup, export, search) — the injection fires in a privileged context.
- Update-operator injection: profile-update bodies merged into `$set` — send `{"$set": {"role": "admin"}}` shapes or dotted keys (`{"profile.role": "admin"}`) where the app passes your object as the update document (mass-assignment's NoSQL form, pair with `hunt-api`).
- Denial-of-service honesty: `$regex` with catastrophic patterns and `$where` loops are real but usually informational — don't burn program goodwill demonstrating them beyond one request.

## 5. DETECTION DISCIPLINE

Differential first, payloads second: baseline response -> operator variant that must be true (`$gt:""` on an id lookup) -> variant that must be false (`$lt:""`). A true/false pair that tracks your operator, not the value, is injection evidence; a single 500 is not.
Watch for partial sanitization: apps that strip `$` keys at the top level but not nested, or sanitize the body but not the querystring (and vice versa) — test every parser the endpoint accepts (JSON, form, querystring, multipart).

## REPORTING CHECKLIST
- Show the exact JSON/querystring you sent and the string the app expected — the type confusion *is* the bug.
- Auth bypass: demonstrate login as a named test account; extraction: one character position proven via the oracle is enough.
- Name the engine/ODM evidence (error strings, behavior) — fixes differ per driver.
- Note which parsers were tested; "JSON only" leaves the querystring seam unclaimed by your own report.

---

## 5b. THE LADDER — DETECTION IS NOT THE FINDING

Walk the rungs in order; a 500 or a rejected operator is rung 1,
not a conclusion:

1. **Detect.** One operator variant per parser the endpoint accepts
   (JSON body, querystring, form). A driver error naming the engine
   confirms the injection point exists; it proves nothing about
   effect yet.
2. **Interpret the differential.** Run the must-be-true /
   must-be-false pair (§5) on a lookup you control. A pair that
   tracks your operator IS the injection evidence — an uninterpreted
   "weird response" is a missed finding, not a negative. If both
   variants equal the baseline, check the silent-strip trap (§7)
   before recording a negative.
3. **Escalate to the cheapest proof.** In order: auth bypass against
   a named test account (`$ne`/`$gt` on the password field) → a
   boolean oracle proven on your own account's field → one character
   of a sensitive field via that oracle. Stop at the first that
   lands; each is a complete proof of its tier.
4. **Prove, don't extract.** One character position, one named test
   account, one canary document — the report's evidence is the
   differential pair plus that single demonstration. Full extraction
   adds program-rules risk and zero severity.
5. **Name the untested parsers.** If only the JSON body carried the
   operator, the entry says the querystring and form parsers are
   untested — the seam you did not check is part of the result.

## 6. WORKED ENGINE SECTIONS

### Redis — RESP and Lua injection

Redis has no query language to inject into until user input reaches
*command construction*: string-concatenated commands in app code, or
values that later get embedded into a command or an `EVAL` script.

```
Baseline:   SET session:<id> <value>            (value is data — safe)
RESP break: value containing CRLF terminates the value argument:
            value = "x\r\nINCRBY balance 1000\r\nSET session:<id> x"
            -> if the client sends the value inline (not as a bulk
               string), the embedded CRLF starts a new command.
Lua seam:   EVAL "return redis.call('get', KEYS[1])" built as
            EVAL "return redis.call('get', '" .. input .. "')"
            -> input  x') or 1 --  reshapes the script.
```
Prove with a canary key you own: make the injected command `INCR` a
counter key created for the test, read it back through the app, then
delete it. Never demonstrate with `FLUSHDB`, `CONFIG SET` (persistence
and RCE paths) or keyspace enumeration of other users' sessions — the
counter proves command execution completely. Note the client library
in the report: RESP injection is only possible where the driver sends
inline commands or the app concatenates; a driver that always uses
bulk strings is a negative result worth recording.

### Elasticsearch — query_string, fields and templates

The injection surface is wherever user input is placed inside a query
DSL structure the user was meant to fill only with a *value*.

```
query_string (Lucene syntax reaches the parser):
  q = user input        ->  q = "alice"            (intended)
  q = "_exists_:passwordHash"     -> field-existence oracle over the index
  q = "role:admin AND _exists_:resetToken"  -> boolean composition oracle
Field injection via JSON: a search body the app builds as
  {"query": {"match": { USER_FIELD: USER_VALUE }}}
  with USER_FIELD controlled -> query any indexed field, incl. ones
  the UI never exposes.
Script seams (legacy): "script_fields" / script_score with painless
  source concatenated from input — treat like code injection; prove
  with a harmless arithmetic field (doc value + 0) whose result you
  can observe, never with file/network access from the script.
Search templates: a stored template whose parameters are filled by
  string substitution re-opens injection even when the live search
  endpoint is parameterised.
```
Differential: a query that must match (`_exists_:<field your own
document has>`) versus one that must not (`_exists_:<invented
field>`), run against an index containing your own test document.
Field-existence oracles over *other* tenants' fields are shown with
one field name already known from the app's own responses — do not
enumerate the mapping.

### Cassandra / Scylla — CQL injection

CQL injection needs string concatenation in app code (prepared
statements are immune), and its shape differs from SQL: no UNION, no
stacked queries, limited subqueries — the oracle is the filter itself.

```
Login-shaped concatenation:
  SELECT * FROM users WHERE name = '<INPUT>' AND pass = '<INPUT>'
  INPUT (pass) = ' OR name = 'admin      -> closes and rebalances
  the predicate where the driver permits it.
ALLOW FILTERING oracles: where the app appends user input to a
  WHERE clause, boolean conditions over indexed/partition columns
  give a per-character oracle via clustering-column comparisons,
  far slower than Mongo $regex — budget accordingly and prove one
  character position only.
Batch/LWT seams: input reaching a BATCH statement or an
  IF condition changes the write semantics, not just the read set;
  test on your own row and read the settled state.
```
Fingerprint first: driver errors (`InvalidQueryException`,
`line … no viable alternative`) confirm CQL parsing of your input.
A keyspace/table name in an error is information disclosure on its
own; the injection claim still needs the true/false predicate pair.

### Couchbase — N1QL worked note

N1QL is SQL-shaped: `' OR 'x'='x` differentials apply, and the
distinctive seam is the **bucket/scope name** built from tenant
input — a tenant identifier concatenated into `FROM \`bucket\``
crosses tenants without touching the WHERE clause at all. Test the
identifier positions (bucket, keyspace in `USE KEYS`) as well as the
value positions, with your second tenant's canary document as the
proof target.

## 7. FALSE-POSITIVE TRAPS

- **The silent strip:** the app removes `$`-prefixed keys and your
  operator never reaches the engine — results equal the baseline
  because the query became *empty*, not because it matched. Check
  with a must-be-false operator (`$lt: ""` on a string field): if
  true-shaped and false-shaped variants return identical results,
  you have sanitisation or an ignored parameter, not injection.
- **`$ne` matching nulls:** `{"$ne": ""}` also matches documents
  where the field is *missing*. A login "bypass" that lands on a
  field-less service document is a data-modelling artefact — verify
  the returned identity is a real account you targeted.
- **Oracle over your own data only:** a `$regex` oracle proven
  against your own account's field proves the primitive; claiming
  extraction from other users requires the program to permit it and
  one demonstrated character — do not silently upgrade the claim.
- **WAF/driver 400s:** a rejected operator proves a filter saw the
  input, not that the engine would have executed it. The injection
  evidence is the differential pair, never the error alone.
- **Type confusion without effect:** some parsers accept the object
  and the ODM casts it back to a string (`"[object Object]"` queries
  that match nothing). If no operator changes any result, record a
  negative and move on.
- **Firestore "bypass" that is just the rules working:** a broad
  query the security rules permit is a rules finding (report it as
  such, with the rule text), not query injection — mislabelling it
  gets the report closed as N/A.

## 8. IMPACT FRAMING

- **Auth bypass** (logged in as a named controlled account that is
  not yours-by-credentials): Critical path — frame by the account's
  privilege, demonstrate with the lowest-privilege named test
  account available.
- **Blind oracle over a sensitive field:** High when the field class
  is credential/session material, proven at one character position;
  the field class carries the severity, not an imagined full dump.
- **Cross-collection / cross-tenant read** (pipeline `$lookup`,
  bucket-name injection): frame by the data class actually reached,
  with your own canary in the target collection as proof.
- **Write-side operator injection** (`$set` role change on your own
  object): frame as privilege escalation only when the changed field
  is honoured by a subsequent authorised read.
- **DoS-shaped primitives** (catastrophic regex, `$where` loops):
  informational unless a single request demonstrably degrades the
  service; say so plainly rather than inflating.

## Reporting checklist — additions

```
[ ] Engine section used matches the fingerprinted engine; driver/
    ODM evidence quoted (error strings, behaviour)
[ ] True/false differential pair recorded for the exact parser
    (JSON / querystring / form) that carried the operator
[ ] Redis: proof limited to an owned canary key; no persistence or
    destructive commands used
[ ] Elasticsearch: oracle proven against your own document;
    field claims limited to names evidenced in app responses
[ ] Cassandra: predicate pair shown; extraction claim limited to
    the demonstrated character position
[ ] FP traps excluded: silent strip, $ne-null match, own-data-only
    oracle, filter-only 400s
[ ] Parsers NOT tested listed explicitly (querystring vs body gaps)
```

## ATTEMPT GUARANTEE — OPERATOR INJECTION IS NOT OPTIONAL

This class was missed in practice by hunts that probed NoSQL surfaces
with string payloads only. The coverage ledger may record a NoSQL
surface as tested **only after** the operator-probe set has actually
been sent to it:

```
For EVERY JSON login, search, filter, and lookup endpoint:
[ ] {"$ne": null} and {"$gt": ""} substituted for each scalar field,
    one field at a time (password field first on auth endpoints)
[ ] {"$regex": ".*"} on one identifier field (enumeration oracle)
[ ] Querystring form of the same: ?field[$ne]=x through the app's
    extended parser, when the endpoint takes query input
[ ] The response compared against the scalar baseline (status, body
    shape, returned record count) — the differential is recorded
    either way
```
A surface probed only with strings is recorded as UNTESTED for this
class, never as clean.
