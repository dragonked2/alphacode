---
name: pack-graphql
description: Decision pack for GraphQL — schema/field authorization gates, batching and cost limits, injection handoffs, severity and ledger states above hunt-graphql.
---

# Pack: GraphQL

This pack is the decision layer for GraphQL surfaces. `hunt-graphql`
owns introspection, alias/batch technique, and schema extraction;
this file owns claim thresholds: when schema visibility matters, how
field-level authorization is judged, and where GraphQL findings hand
off to class packs (`pack-idor`, `pack-sqli`, `pack-ssrf`, `pack-xss`)
instead of duplicating them. GraphQL is a transport and resolver
graph, not a vulnerability class by itself.

Decision summary:

| Question | Answer rule |
|---|---|
| Introspection enabled — finding? | Only if schema itself is sensitive or program forbids it. |
| Field returns other tenant's data? | IDOR root cause; prove via pack-idor packet. |
| Batching allowed — finding? | Only if it defeats a named limit (auth, OTP, rate). |
| Deep query slow — finding? | Cost-limit absence argued with bounded measurement. |
| Error suggests field names? | Recon lead; authorization decides severity. |

## 1. Scope & safety gate

- Queries and mutations run against your fixture accounts and objects;
  mutations that affect shared/workspace data use canary objects built
  for the test. No mutation against real users' records to prove a
  resolver lacks checks.
- Cost/depth probing is bounded measurement: smallest query that
  demonstrates missing limits, few repetitions, no sustained load.
  Subscription flooding and batch amplification against production
  rate limits follow the same bound — prove the limit key, do not
  exhaust it for others.
- Batching against authentication/OTP mutations: characterize with
  your fixture credentials and a small named batch size; never
  credential-stuff or OTP-guess at volume through aliases.
- Introspection and suggestion harvesting stay within program rules;
  some programs forbid schema extraction — then field discovery uses
  only client-observed operations and cells park accordingly.
- Persisted-query and cache probes use your own operations and
  canaries; never poison a shared cache entry other users will
  execute.
- File-upload mutations (multipart GraphQL) follow upload safety:
  your account, inert canary files, cleanup.
- Respect rules on automated GraphQL scanners; detection-only modes
  with fixture credentials.

Gate output: fixture identities/tenants, permitted discovery methods,
batch/cost probe bounds, mutation canary plan, excluded operations.

## 2. Threat model & invariant

Invariant: every field resolver enforces the same authentication,
object authorization, tenant scoping, input validation, and rate/cost
limits as the equivalent REST operation — per field, per object, per
alias — regardless of how the query is shaped, batched, nested, or
persisted. The query document is attacker-controlled structure;
authorization cannot be a property of the document the client was
expected to send.

Failure shapes:

- Field-level authorization gaps: type-level check passes, sensitive
  field (email, billing, internal notes, tokens) resolves for anyone
  who can reach the parent object.
- Node/object authorization gaps: global `node(id:)` or nested
  relations crossing tenant/owner boundaries (BOLA in GraphQL dress).
- Mutation authorization gaps: mutations reachable by lower roles,
  mutations trusting client-supplied owner/tenant arguments.
- Batch/alias amplification: one request, many operations, defeating
  per-request rate limits, OTP attempt budgets, or cost accounting.
- Cost/depth exhaustion: nested relations and list fields multiplying
  resolver work without depth, complexity, or timeout limits.
- Injection through arguments: SQL/NoSQL/SSTI/SSRF/XSS payloads in
  resolver inputs — root cause belongs to the class pack, GraphQL is
  the entry point.
- Information disclosure: introspection, field suggestions, verbose
  errors, debug extensions exposing schema, internals, or other
  tenants' identifiers.
- Persisted-query/cache abuse: hash collisions, cache key confusion,
  allowlist bypass via operation-name or variable manipulation.
- Subscription authorization gaps: realtime fields streaming other
  tenants' events; connection-level auth not rechecked per topic.
- Directive/extension abuse: client directives or extensions
  (`@include` tricks, tracing, federation `_entities`) reaching
  resolvers or data they should not.

Attacker model: unauthenticated or low-privilege API user crafting
documents the official client never sends. If a field requires admin
role and checks it, schema visibility alone does not change that.

## 3. Surface inventory (where it hides, signals)

Inventory schemas and entry points; then fields by sensitivity.

Entry points:

- `/graphql` and variants: versioned, tenant-scoped, admin, mobile,
  partner, federation gateway, subscriptions websocket endpoint.
- Persisted-query endpoints, GET-based query execution (CSRF-shaped
  mutations via GET), batch endpoints accepting operation arrays.
- GraphiQL/Playground/altair consoles in production, debug modes.

Schema inventory priorities:

- Types mirroring sensitive objects: user, tenant, billing, API keys,
  sessions, audit logs, internal/admin types.
- Fields: contact data, tokens/secrets, role/permission flags,
  internal notes, feature-flag or impersonation helpers.
- Mutations: account settings, role/member management, billing,
  API-key lifecycle, password/MFA, data export/deletion.
- Relations: nested lists crossing tenants, `node` interface,
  connection edges with cursors encoding ids.
- Arguments: owner/tenant ids, filter DSLs, sort fields, URL inputs
  (SSRF handoff), rich-text inputs (XSS handoff), search strings
  (SQLi handoff).
- Directives and federation fields: `_service`, `_entities`,
  custom directives with server-side effects.

Signals: introspection answering unauthenticated; suggestions in
errors; aliases accepted without limit; batch arrays accepted;
operation cost unmeasured in response extensions; subscriptions
accepting arbitrary topics; same backend exposed via REST with
stricter checks than GraphQL (differential gold).

Prioritize: mutation authorization > field-level sensitive data >
node/relation tenant crossing > batch-defeated auth limits >
cost limits > schema disclosure.

## 4. Detection workflow (ordered experiments, controls)

Fixtures: accounts A1 (owner), A2 (peer/other tenant), low-role and
admin-role fixtures if provisionable; canary objects with markers;
baseline operations captured from the official client.

Ordered experiments:

1. Entry-point baseline: unauthenticated vs authenticated request,
   introspection state, batch acceptance, GET execution, error
   verbosity, suggestion behaviour.
2. Schema map: types/fields/mutations by sensitivity; where
   introspection is off, reconstruct from client operations and
   suggestions within program rules.
3. Field authorization matrix: sensitive fields requested as A2 and
   unauthenticated, via parent objects A2 legitimately reaches and
   via direct node ids of A1 canaries.
4. Relation crossing: nested traversals from A2's objects into A1's
   through relations, connections, and search fields; marker decides.
5. Mutation matrix: sensitive mutations as low-role/A2 against canary
   objects; owner/tenant argument tampering; mutation via GET and
   via batch where relevant.
6. Batch/alias limit test: small named batch against a rate-limited
   operation on your fixture (login/OTP only within gate bounds);
   determine limit key — per request, per operation, per account, IP.
7. Cost/depth measurement: incrementally nested canary query, bounded;
   record resolver/time behaviour and any complexity rejection.
8. Injection handoffs: arguments reaching query/fetch/render layers
   probed per class pack workflow, one family at a time.
9. Subscription authorization: subscribe as A2 to A1 canary topics,
   trigger event as A1, observe delivery; connection vs topic auth.
10. Persisted/cache behaviour: register your operation, replay with
    altered variables, check allowlist enforcement and cache keying
    with canary data only.

Controls: official-client operation succeeds for owner throughout;
denial shape recorded (null field, error, empty connection) per
surface; marker absence verified not to be pagination/filter artefact
by owner-side query in same run.

## 5. Payload/probe families (safe canary-based, authorized-testing only)

Families by invariant tested; concrete documents in `hunt-graphql`.

- Discovery probes: introspection queries, suggestion elicitation,
  type/field enumeration within program rules.
- Authorization probes: sensitive-field selection, node-id
  substitution with fixture ids, relation traversal to canaries,
  mutation argument tampering (owner/tenant/role fields).
- Amplification probes: alias batches of canary reads, operation
  arrays, fragment reuse — sized to characterize limits, not exhaust.
- Cost probes: depth nesting through self-relations, list-field
  multiplication with small page sizes, complexity measurement.
- Injection handoff probes: class-pack canaries in string/filter/URL/
  rich-text arguments (SQLi boolean pair, SSRF listener, XSS marker).
- Error/oracle probes: existent vs nonexistent id differentials,
  validation error detail, debug extension exposure.
- Subscription probes: topic substitution with fixture ids, event
  canary delivery checks.
- Cache/persisted probes: hash registration, variable substitution,
  operation-name confusion with your own operations.
- Upload probes: multipart mutation with inert canary file to your
  account, serving-origin checks per upload rules.

Forbidden in this pack: batch credential/OTP guessing at volume,
cost-exhaustion load, cache poisoning affecting others, subscription
flooding, schema extraction where program forbids it, mutations on
real users' data. Amplification is characterized, never weaponized.

## 6. Proof packet (exact artifacts required to claim)

- Entry point and auth state: endpoint, fixture identity, role,
  tenant; baseline official operation for contrast.
- Exact GraphQL document(s) and variables, with canary markers and
  fixture ids labelled; response excerpts showing marker/sensitive
  field or mutation effect.
- Authorization expectation: why A2/unauthenticated should be denied
  — product behaviour, REST twin behaviour, sharing state.
- For batch/limit claims: limit named (what it protects), batch size
  used, per-request vs per-operation accounting evidence, fixture
  credentials only.
- For cost claims: query shape, measured time/resolver evidence,
  bound observed, absence of rejection at stated depth/complexity.
- For injection handoffs: class-pack proof packet attached; GraphQL
  document is the delivery evidence, not a second finding.
- Denial contrast: correctly denied sibling field/mutation where one
  exists, bounding the gap.
- Cleanup: canary objects/mutations reverted, subscriptions closed,
  persisted operations noted.

Introspection output alone, suggestion errors alone, or a schema dump
without an authorization or limit consequence is a lead/hygiene note
unless the program explicitly prices schema disclosure.

## 7. False-positive guards (look-alikes and how to kill them)

- Introspection enabled on a public API with public schema. Kill:
  sensitivity argument or program rule required; otherwise hygiene.
- Sensitive field null for A2 but present for A1 — authorization
  working, possibly with error-shape oracle. Kill: oracle severity
  only, do not claim data exposure.
- Batching allowed but limits counted per operation. Kill: measure
  accounting; batching itself is a feature.
- Deep query rejected by timeout at infrastructure layer. Kill:
  bounded measurement distinguishes missing cost limits from
  slow-but-bounded execution; report actual bound.
- Field accessible because parent object is public/shared. Kill:
  sharing-state check and private-canary retest (see `pack-idor`).
- Mutation succeeds on own canary with tampered owner argument but
  server ignores the argument. Kill: verify resulting ownership as
  the other fixture; ignored input is not mass assignment.
- Suggestions revealing field names that are in public docs/client.
  Kill: novelty and consequence required for disclosure claims.
- Subscription connects but delivers no foreign events. Kill: event
  canary delivery decides, not handshake success.
- Duplicate of REST root cause sharing resolver/service layer. Kill:
  one report, entry points listed; ledger keeps both surfaces.

## 8. Severity & impact calibration

- Critical: unauthenticated/low-privilege mutation or field access
  yielding account takeover, cross-tenant sensitive data at scale,
  batch defeat of OTP/login limits proven on fixtures with math
  showing practical guessing.
- High: cross-tenant sensitive field/relation access, sensitive
  mutations by low role, subscription streaming other tenants'
  private events, injection handoff confirmed at class-pack high.
- Medium: peer-level private field exposure, batch amplification of
  data reads defeating rate limits, cost limits absent with measured
  expensive queries, persisted-query allowlist bypass to arbitrary
  operations within own authorization.
- Low: introspection/suggestions on sensitive schema without auth
  consequence, existence oracles via node errors, verbose debug
  extensions, GET-based query execution without mutation impact.
- Informative/none: public schema introspection, batching with
  per-operation limits, depth limits present but generous.

Modifiers: auth required, tenant crossing, field sensitivity, batch
multiplier actually measured, mutation vs read. GraphQL never adds
severity by itself; the data, action, or limit defeated carries the
rating, with query-shape novelty noted as the delivery mechanism.

## 9. Chaining (what it combines with)

- Field/node authorization gap → IDOR/BOLA claim packet (`pack-idor`);
  alias batching multiplies it into bulk extraction.
- Resolver argument injection → SQLi/SSRF/XSS class packets; single
  finding, GraphQL document as vector evidence.
- Batch/alias + OTP/login mutation → limit defeat (`pack-auth`
  attempt-budget math); fixture-bounded proof only.
- Introspection/suggestions + field gaps → discovery chain; severity
  from the gap, discovery credited as method.
- Subscription topic gap + realtime private events → live data
  exposure; event canary carries proof.
- Persisted-query cache confusion + tenant data → cross-tenant
  response serving; canary-only poisoning of your own entries.
- Federation `_entities` + weak subgraph auth → object access across
  services; verifier matrix per subgraph.
- GET mutation + CSRF shape → state change via link; prove on
  fixture with benign mutation, classify root cause once.

Chain discipline: one root cause, one report, linked class packets;
amplification multipliers measured, never extrapolated to volumes
not tested.

## 10. Remediation & retest verification

Expected fix shapes:

- Field- and object-level authorization in resolvers or a policy
  layer applied per field/alias, tenant scoping in data loaders,
  deny-by-default for sensitive fields and mutations.
- Introspection disabled or authenticated in production where schema
  is non-public; suggestions and debug extensions off; error detail
  minimized.
- Depth, complexity/cost, alias, and batch limits with per-operation
  rate accounting, especially on auth/OTP mutations; timeouts and
  pagination caps on list fields.
- Persisted-query allowlists enforced server-side with variable
  validation; cache keys including principal/tenant where responses
  are private.
- Subscription authorization per topic/object, rechecked on
  membership/role change; connection auth alone insufficient.
- Input validation at resolver arguments per class pack (parameterized
  queries, URL policy, output encoding) — GraphQL layer does not
  substitute.

Retest: replay proof documents as each fixture; run the field/mutation
matrix siblings, not only the reported field; confirm official client
operations, legitimate batching, and subscriptions still work; verify
limits reject at stated thresholds without breaking normal queries.
Partial fixes (field fixed, relation path open) keep ledger cells
split per path.

## 11. Coverage ledger states (what counts tested/parked/negative)

Ledger unit: entry point × type/field-or-mutation × principal pair,
plus separate rows for batch/cost limits, subscriptions, and
persisted-query behaviour. Injection handoffs cross-reference the
class pack ledger row instead of duplicating verdicts.

States:

- `confirmed`: proof packet complete; root-cause class named.
- `lead-schema`: schema/suggestion visibility without consequence.
- `negative`: matrix cell run with fixtures and denial shape
  recorded; owner baseline intact.
- `limit-characterized`: batch/cost behaviour measured, no named
  limit defeated; bound recorded for future comparison.
- `parked-fixture`: needs role/tenant/subgraph access unavailable;
  name the blocker.
- `parked-policy`: introspection, batching, or cost probes restricted
  by program rules; cite rule.
- `untested`: schema/entry point inventoried, matrix not run.
- `out-of-scope`: excluded endpoint/operation; cite rule.

Coverage summary: counts per state plus sensitive fields/mutations
still untested by principal pair. "GraphQL covered" requires the
sensitive-field and mutation matrices resolved for the primary entry
point and limit rows characterized, with parked blockers named — an
introspection dump is inventory, not coverage.
