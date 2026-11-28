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
