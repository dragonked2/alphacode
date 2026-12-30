---
name: coding-api-contracts
description: "API contract decision playbook: compatibility rules, versioning, idempotency, pagination, error contracts, deprecation, consumer-driven contract tests. Load via coding-playbooks for public APIs, schemas, events, or client libraries."
---

# API Contracts Playbook

An API is a promise other people's code depends on. The generic
`api-design` skill covers shape; this covers the promise over time:
what breaks consumers, how to evolve safely, and how to prove it.
Applies to HTTP/GraphQL/gRPC, events/messages, SDKs, file formats,
and database schemas others read.

## Mental model & invariants

- Compatibility is defined by consumer behavior, not producer intent.
  A change is breaking if a conforming consumer can break — including
  strict parsers, exhaustive switches, and snapshot tests downstream.
- Additive is usually safe, subtractive/renaming/retyping is not.
  "Usually": adding an enum value breaks exhaustive consumers; adding
  a required request field breaks every existing caller.
- The contract includes more than schema: status/error codes, error
  shape, ordering, pagination semantics, rate limits, latency,
  idempotency, and consistency guarantees. Changing any is a contract
  change.
- Be conservative in what you send, liberal in what you accept —
  with limits: tolerant readers survive evolution; strict validation
  at your boundary protects your invariants. Both, deliberately placed.
- Versioning is a migration tool, not a habit. Prefer compatible
  evolution; version when the break is real, and budget for running
  both versions through the migration.
- Deprecation without telemetry is guessing: you cannot remove what
  you cannot measure usage of. Instrument before announcing removal.
- Idempotency and retry semantics are part of the contract for every
  mutating operation, because networks fail ambiguously and clients retry.

## Recon checklist

- [ ] Consumers: who, how many, internal/external, SDKs generated or
      hand-written, pinned versions, update cadence you can enforce.
- [ ] Contract artifacts: OpenAPI/GraphQL SDL/proto/JSON Schema,
      where they live, whether they are generated from code or
      hand-maintained (drift direction matters).
- [ ] Compatibility tooling: schema diff in CI (buf breaking,
      openapi-diff, graphql-inspector), contract tests, consumer tests.
- [ ] Versioning scheme in force: URL/header/media-type, package
      semver, event schema registry compatibility mode.
- [ ] Error contract: shape, code taxonomy, retryable classification,
      documentation consumers actually code against.
- [ ] Operational contract: auth, rate limits, quotas, pagination
      limits, timeouts, SLOs — documented or folklore?
- [ ] Data contract: DB schema read by others, event payloads in
      flight, stored serialized forms with old shapes still present.
- [ ] Deprecation policy: notice period, sunset headers, support
      window, precedent from previous removals.

## Compatibility decision table

| Change | Verdict | Notes |
|---|---|---|
| Add optional response field | Safe* | *Strict consumers validating exact shape can break; know yours |
| Add required request field | Breaking | Add optional with default, tighten later if ever |
| Remove/rename field | Breaking | Deprecate, measure, then remove in new version |
| Change field type/format | Breaking | New field alongside, migrate, remove old |
| Add enum value (response) | Breaking for exhaustive consumers | Document unknown-value handling; version if consumers switch exhaustively |
| Add enum value (request accepted) | Safe | Old clients unaffected |
| Tighten validation | Breaking | Previously accepted input now rejected; measure first |
| Loosen validation | Safe | Watch invariants downstream assumed the tightness |
| Change error code/shape for same failure | Breaking | Consumers branch on codes; add, don't repurpose |
| Change ordering guarantee | Breaking if relied on | Document ordering or explicitly not guaranteed |
| Change pagination semantics | Breaking | Cursor vs offset, page size caps, total-count presence |
| Add endpoint/operation | Safe | Mind auth/rate-limit defaults |
| Change auth requirements | Breaking | Migration path + dual-accept window |
| Protobuf: reuse field number | Breaking, corrupting | Reserve removed numbers/names forever |
| GraphQL: make nullable → non-null (output) | Safe | Reverse is breaking; input direction flips |
| DB column rename read by others | Breaking | Expand–migrate–contract with views/dual-write |

Rule of thumb: if unsure, treat as breaking and use the migration
machinery. The cost of an unnecessary version is small next to a
silent consumer outage.

## Defect classes (symptom → cause → guard)

| Symptom | Cause | Guard |
|---|---|---|
| Clients broke after "additive" change | Strict parsers, exhaustive enums, exact-shape tests | Know consumer strictness; contract tests; canary consumers |
| Duplicate creations on retry | No idempotency key; ambiguous timeout retried | Idempotency-Key with stored result; dedup window documented |
| Pagination skips/duplicates items | Offset over mutating data; unstable sort | Cursor over stable unique key; tie-breaker in sort |
| Error handling impossible for clients | Prose-only errors, reused codes, 200-with-error | Machine-readable codes, taxonomy, retryable flag |
| Version explosion, none removable | No usage telemetry, no sunset enforcement | Instrument per-version usage; deprecation policy with dates |
| Schema drift code vs spec | Hand-maintained spec, generated clients stale | Generate one from the other; CI diff gate |
| Stored data unreadable after change | Serialized forms/events with old shape, no tolerant reader | Backward-compatible readers; upcasters; replay tests |
| Rate-limit surprise outages | Undocumented limits, retry storms | Document limits, 429 + Retry-After, client backoff guidance |
| Breaking change shipped as patch | Semver not enforced by tooling | Breaking-change detection in CI; release checklist |
| Partial failure ambiguity in batch API | All-or-nothing unstated; per-item results missing | Per-item status contract; atomicity stated explicitly |

## Debugging contract failures

1. Reproduce with the consumer's exact request/payload and client
   version; capture raw bytes — shape drift hides in parsed views.
2. Diff contract artifacts between versions (schema diff tooling);
   classify each delta against the table above.
3. Check the tolerant-reader assumptions: unknown fields, unknown
   enum values, missing optional fields, null vs absent.
4. Inspect stored/in-flight data for old shapes (events, jobs,
   serialized blobs) — deploys change code instantly, data never.
5. Measure consumer impact by version/client telemetry before
   deciding rollback vs forward-fix vs compatibility shim.

## Evolution strategies

### Compatible evolution (default)
- Add optional fields with sensible defaults; never repurpose fields.
- Expand–migrate–contract for renames/type changes: add new, dual-write,
  backfill, migrate readers, remove old after telemetry says zero.
- Tolerant readers everywhere you consume: ignore unknown fields,
  handle unknown enum values with a default branch, treat absent
  and null per documented semantics.

### Versioning (when breaking is unavoidable)
- New version alongside old; translation layer if feasible so logic
  lives once. Sunset date and migration guide published with launch.
- SDK semver honestly: breaking = major, with changelog naming the
  break and the migration. Generated SDKs version with the schema.
- Events: schema registry compatibility checks (backward/forward/full)
  chosen per topic; upcasters for stored events; never mutate a
  published event's meaning.

### Deprecation procedure
1. Announce with replacement and date; mark in schema/docs
   (`deprecated` directives, Sunset/Deprecation headers).
2. Instrument usage per consumer; contact top consumers directly.
3. Warn in responses/logs where feasible; brownout windows for
   critical removals.
4. Remove only when usage is zero or the date passes with explicit
   sign-off; keep the removal in its own deploy, revertible.

## Contract design decisions

### Errors
- Stable machine-readable `code`, human `message`, optional `details`
  per field; HTTP status consistent with code taxonomy.
- Classify retryable vs terminal; include `Retry-After` on 429/503.
- Never leak internals (stack traces, SQL, other tenants' data) in
  error details; correlation id for support instead.

### Idempotency & concurrency
- Mutating endpoints accept idempotency keys; same key + same payload
  returns original result, same key + different payload is an error.
- Optimistic concurrency via ETag/If-Match or version fields where
  lost updates matter; state the conflict response contract.
- Batch operations: atomicity and per-item results stated; partial
  success representable in the response shape.

### Pagination, filtering, ordering
- Cursor pagination over a stable unique sort for large/mutating sets;
  offset only for small stable ones. Page-size default and cap documented.
- Sort keys include a unique tie-breaker; ordering guarantee stated
  or explicitly disclaimed.
- Filtering semantics (exact vs prefix, case sensitivity, null
  handling) documented; unknown filter params rejected or ignored —
  choose and document.

### Validation & limits
- Validate at the boundary with precise field errors; reject unknown
  request fields or ignore them — choose deliberately (rejecting
  catches client typos, ignoring eases evolution).
- Document size limits, rate limits, quotas; enforce with clear
  errors, not connection resets.

## Test strategy

- Contract tests: consumer expectations run in provider CI
  (Pact or schema/fixture based); provider changes that break
  consumers fail before deploy.
- Schema-diff gate in CI on every contract artifact change;
  breaking verdict requires version bump + migration note.
- Golden request/response fixtures per version; old-version fixtures
  keep passing until sunset.
- Tolerant-reader tests: unknown fields/enums, missing optionals,
  old stored payloads replayed through current readers.
- Idempotency tests: duplicate submission, concurrent duplicates,
  retry after timeout — exactly-once effect asserted.
- SDK tests against a stub implementing the contract, plus smoke
  tests against the real service in staging.

## Performance & operational contract

- Latency/throughput expectations are contract: pagination caps,
  payload size limits, and rate limits protect both sides; changing
  them is a contract change requiring notice.
- Chatty APIs impose round-trip costs on consumers; offer batch/
  include/expansion deliberately rather than forcing N+1 client-side.
- Caching headers (ETag, Cache-Control) are promises; wrong caching
  semantics break consumers more quietly than schema changes.

## Concurrency & error-handling semantics

- At-least-once delivery assumed for events/webhooks: consumers dedup
  by event id; producers state ordering guarantees per key or none.
- Webhooks: signed payloads, retry schedule documented, replay
  protection (timestamp/nonce), consumer timeout expectations.
- Long operations: async job pattern with status endpoint and
  completion webhook/polling contract, instead of hanging requests.

## Decision heuristics

- Design for the consumer you cannot update: external, mobile,
  and partner clients set the compatibility bar; internal-only
  APIs with enforced upgrades can move faster, explicitly.
- Prefer fewer, coarser operations with clear semantics over
  chatty fine-grained ones; each operation is a promise to keep.
- Names and units are contract: `timeout_ms` not `timeout`,
  currency with amount, timestamps with zone. Ambiguity here
  becomes breaking-change debt later.
- Reserve extensibility deliberately: optional fields, unknown-
  enum tolerance, and extension points documented — not accidental.
- When in doubt, ship the narrower contract; widening later is
  compatible, narrowing is breaking.

## Worked scenario: "rename a field clients already use"

1. Classify: rename = remove + add = breaking. Confirm consumer
   inventory and strictness from telemetry and contract tests.
2. Expand: add the new field alongside the old, dual-populate,
   document old as deprecated with a removal date.
3. Migrate: notify consumers, track per-consumer usage of the
   old field, update SDKs/docs/examples.
4. Contract: remove the old field only at zero measured usage
   or in a new major version, in its own revertible deploy.
5. Verify contract tests and golden fixtures for both shapes
   throughout; keep tolerant readers on your own consumers.

## Anti-patterns

- Repurposing a field's meaning because the name still fits.
- Versioning by copying the whole API for a one-field change
  when compatible evolution was available.
- Deprecation announcements without telemetry, replacement,
  or date — indistinguishable from documentation noise.
- Error messages as the only machine-readable signal.
- Breaking changes hidden in dependency/SDK minor releases.

## Governance that scales

- Contract artifacts in version control, reviewed like code;
  breaking-change detection automated in CI, not left to memory.
- API review for new public surfaces: naming, units, error
  taxonomy, pagination, idempotency, limits — before first consumer,
  when changes are free.
- Consumer registry: who consumes what, which version, contact.
  Deprecation without a registry is broadcast-and-hope.
- Changelog discipline: every contract delta recorded with its
  compatibility verdict; release notes generated from it.
- Sandbox/test environment parity for external consumers; contract
  surprises discovered in production are governance failures.

## Judging whether it worked

- Zero unplanned consumer breakage per release; contract-test
  coverage of known consumers tracked.
- Deprecations complete on schedule with measured zero usage.
- Time for a new consumer to integrate successfully, measured —
  the contract's usability is part of its quality.

## Review checklist

- [ ] Every contract delta classified safe/breaking against consumer behavior?
- [ ] Schema-diff/contract tests green; version bump matches verdict?
- [ ] Idempotency, pagination, error codes, ordering semantics preserved?
- [ ] Deprecations announced with replacement, date, telemetry?
- [ ] Stored/in-flight old shapes still readable?
- [ ] Docs/changelog/migration guide updated with the change?
- [ ] Rate/size/latency contract changes communicated?

## Verification gates

```bash
<schema diff command>        # e.g. buf breaking, openapi-diff, graphql-inspector
<contract test command>      # consumer expectations against provider
<full test suite command>    # including old-version golden fixtures
grep -rn "<removed_field>" . # producers/consumers/docs still referencing it
```

Report: deltas classified, version decision and why, consumer impact
and telemetry, migration/deprecation plan, gates run, and consumer
segments not covered by contract tests as unverified.
