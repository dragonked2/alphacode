---
name: coding-testing
description: "Testing decision playbook: what to test at which level, property/contract/mutation testing, mock discipline, flakiness taxonomy, coverage judgment. Load via coding-playbooks when writing, fixing, or judging tests."
---

# Testing Playbook

Tests exist to catch defects and pin contracts, not to raise a
percentage. The generic `testing`/`test-writer` skills cover shapes
and patterns; this is the decision layer: level selection, doubles
discipline, and judging whether a suite actually protects anything.
Pair with the language playbook for runner specifics.

## Mental model & invariants

- A test is a claim about behavior with an oracle. If the oracle is
  the implementation itself (expected values copied from output),
  the test pins whatever the code does, bugs included.
- Test behavior at the narrowest level that can observe it: pure
  logic in unit tests, wiring in integration, user journeys in E2E.
  Higher levels cost speed and stability; spend them on what only
  they can prove.
- Deterministic, isolated, fast — or eventually ignored. Flaky and
  slow suites train teams to merge red, which is worse than no suite.
- Mocks verify interaction; fakes verify behavior; real dependencies
  verify reality. Each has a place; confusing them produces suites
  that pass while production fails.
- Coverage measures what ran, not what was checked. Branch coverage
  on critical logic plus mutation testing audits assertion quality;
  a global line percentage audits test-writing volume.
- Tests are code: they need naming, structure, and refactoring, and
  they can contain the bug. A failing test is a question — code wrong
  or test wrong — answered explicitly, never by editing whichever is
  easier.
- The regression test is part of the fix. Every defect fix without
  one is scheduled to recur.

## Recon checklist

- [ ] Runner and invocation: exact command CI uses vs local scripts;
      test discovery rules (naming, directories, tags/markers).
- [ ] Suite shape: unit/integration/E2E counts and runtimes; where
      the time goes; known flaky/quarantined tests and their owners.
- [ ] Doubles posture: mock framework, fakes, testcontainers, HTTP
      stubbing layer; what is real vs simulated at each boundary.
- [ ] Data strategy: factories/builders, fixtures, seed data, DB
      isolation (transactions, truncation, per-test schema).
- [ ] Coverage tooling and gates: what is measured, what threshold,
      whether the gate has ever blocked anything.
- [ ] Determinism controls: clock injection/freezing, random seeds,
      timezone/locale pinning in test config.
- [ ] CI behavior: parallelism/sharding, retries (masking signal?),
      artifact retention for failures (logs, screenshots, traces).

## Choosing the level (decision table)

| Question | Level | Why |
|---|---|---|
| Pure function, parser, calculator, state machine | Unit (+property) | Fast, exhaustive boundaries cheap |
| Module collaboration, DB queries, transactions | Integration (real DB) | Dialect/locking/constraint behavior is the risk |
| HTTP handler: routing, auth, validation, shape | Integration via framework test client | Wiring is the behavior |
| External API consumption | Contract + stubbed integration | Provider change is the risk; real calls are slow/flaky |
| Critical user journey across the whole stack | E2E, few | Only level that proves the assembled system |
| Invariant over input space (round-trip, idempotence) | Property-based | Examples cannot cover the space |
| Public API type inference / compile-time rejection | Type-level tests | The contract is compile-time |
| Performance regression | Benchmark with thresholds | Correctness tests cannot see slowness |
| Concurrency correctness | Deterministic interleaving / stress + race detector | Sleeps prove nothing |

Anti-patterns: E2E tests for validation rules (slow, brittle);
unit tests mocking the DB to verify query logic (tests the mock);
integration tests asserting internal call counts (brittle to refactor).

## Defect classes in test suites (symptom → cause → fix)

| Symptom | Cause | Fix |
|---|---|---|
| Suite green, production broken | Mocked boundary drifted from reality; oracle copied from output | Contract tests; real-dependency integration at boundaries |
| Flaky failures, rerun passes | Time/order/async/environment dependence (see taxonomy) | Determinism fixes, not retries; measure flake rate |
| Tests break on every refactor | Asserting implementation (call counts, internals, snapshots of everything) | Assert behavior/outputs at public seams |
| Slow suite, developers skip it | Full-context/full-stack tests for unit questions; real sleeps; serial execution | Push tests down levels; parallelize; await signals |
| Coverage high, bugs escape | Assertions weak/absent; happy-path only | Mutation testing audit; boundary/error cases |
| Order-dependent failures | Shared mutable state, DB residue, static caches | Isolation per test; shuffle order in CI to expose |
| Snapshot diffs blindly accepted | Snapshots too large/numerous to review | Smaller, targeted snapshots; delete unread ones |
| Mock setup longer than the test | Too many collaborators / wrong seam | Fake with behavior; redesign seam; integration test instead |
| Time-bomb tests (fail on a date) | Hardcoded dates, expiry assumptions | Relative dates, injected clock |
| Tests pass only on one machine | Locale/timezone/filesystem assumptions | Pin environment in test config; explicit formats |

## Debugging failing/flaky tests

1. Reproduce with the exact CI command and environment variables;
   local-green/CI-red is a divergence problem (`coding-debugging`
   checklist), not a mystery.
2. Run the single test alone, then with its file, then shuffled:
   alone-pass/suite-fail means interference; find the polluter by
   bisection over test order.
3. Measure flake rate before fixing (loop N runs, count failures);
   claim improvement only against that rate.
4. Read the assertion failure literally: expected vs actual diff is
   evidence; do not "fix" by updating expected until you know which
   side is correct.
5. Instrument the test's environment: clock, seed, DB state, network
   stubs actually hit. Most flakiness is an uncontrolled input.
6. Quarantine only with owner, ticket, and expiry; track quarantine
   count as debt. Deleting a flaky test deletes its coverage claim —
   say what behavior is now unpinned.

## Refactoring tests safely

- Rename/reorganize with runner discovery verified after (a test that
  stops being discovered is a silent deletion; compare test counts).
- Extract builders/factories when setup repeats with variation;
  keep the varying parts visible at the call site.
- Replace brittle assertions (exact log lines, full-object snapshots)
  with targeted ones during unrelated changes only if behavior pinned
  stays equal — otherwise separate commit.
- Characterization tests before refactoring production code are
  temporary scaffolding with a planned fate: keep as regression
  tests or delete once real tests exist, deliberately.

## Property, contract, and mutation testing

- Property-based: state invariants (round-trip `decode(encode(x))==x`,
  idempotence, monotonicity, conservation), generate inputs including
  edges, shrink failures to minimal cases, commit shrunk cases as
  regression tests. Best for parsers, codecs, math, state machines.
- Contract: consumer-driven (Pact-style) or schema/fixture-based;
  the provider's CI runs consumer expectations. Catches breaking
  changes at build time instead of deploy time. See
  `coding-api-contracts` for what counts as breaking.
- Mutation: mutate operators/conditions, check tests kill mutants;
  surviving mutants locate weak assertions precisely. Run on core
  logic periodically, not the whole repo every commit (cost).
- Fuzzing: coverage-guided for parsers/protocol handlers; corpus from
  real inputs; crashes minimized into regression tests. A parser
  accepting untrusted input without fuzz/property coverage is unfinished.
- Golden/approval: large structured outputs reviewed as diffs;
  update mechanism explicit, never automatic in CI.

## Mock discipline

- Mock at boundaries you own (interfaces you defined); wrap third-party
  APIs behind your own seam, then fake the seam.
- Prefer fakes (in-memory implementation with real behavior) when
  state matters; mocks when the interaction itself is the contract
  (email sent, job enqueued, payment attempted once).
- Never mock the thing under test, value objects, or the ORM to test
  query logic. Partial mocks are a design smell with a stack trace.
- Stubbed responses must be contract-checked against reality
  (fixtures recorded from provider, schema-validated), or stubs rot.
- Assert on outcomes, not call sequences, unless ordering is the
  requirement (then say why in the test name).

## Performance of the suite itself

- Budget: unit suite seconds, full suite minutes; measure per-file
  durations (`--durations`, jest/vitest reporters) and attack the top.
- Parallelize with isolation (per-worker DB/schema/ports); serial
  suites hide order dependence that parallelism exposes — fix, don't retreat.
- Replace sleeps with condition waits; replace real network with
  stubs; replace full app boot with slices where wiring allows.
- Benchmark tests separate from correctness suites, with noise-aware
  thresholds and recorded baselines (see `coding-performance`).

## Concurrency & error-path testing

- Force interleavings deterministically: latches, barriers,
  controlled executors/schedulers, virtual time. Loop-until-fail is
  a rate check, not proof.
- Race detectors on in CI for concurrent code (`-race`, TSan);
  a concurrency test without the detector checks one schedule.
- Error paths are behavior: test timeout, downstream failure,
  malformed input, partial failure, and cancellation — not only the
  happy path with one token failure case.
- Retry/idempotency tests: fail-then-succeed doubles, duplicate
  delivery, out-of-order events; assert exactly-once effects.

## Decision heuristics

- Test the risk, not the code volume: money, auth, data loss,
  concurrency, and parsing boundaries earn depth; getters and
  wiring earn smoke coverage.
- A test that never fails when the code breaks is decoration:
  spot-check by mutating the code (or running mutation testing)
  on critical paths.
- Prefer one behavior per test with a name stating condition and
  outcome; shared setup via builders with visible variation.
- When a test is hard to write, read it as design feedback:
  hidden dependencies, global state, or a seam in the wrong place.
- Delete tests that pin obsolete behavior or duplicate stronger
  tests; suite size is a cost, coverage of behavior is the asset.

## Worked scenario: "suite is green but bugs keep escaping"

1. Sample recent escaped defects; classify each: untested path,
   weak oracle, mocked boundary drift, environment difference,
   concurrency schedule, or requirement misunderstanding.
2. The dominant class decides the investment: contract tests for
   boundary drift, property tests for input-space escapes,
   integration for wiring, deterministic interleavings for races.
3. Add the regression test for each sampled defect at the level
   that would have caught it — that level is the lesson.
4. Audit assertion quality on the critical module with mutation
   testing; fix surviving mutants by strengthening oracles.
5. Track escape classes over time; a suite improving on paper
   while escapes stay flat is measuring the wrong thing.

## Anti-patterns

- Coverage targets per developer/PR that reward trivial tests.
- Mocking everything, then asserting the mocks were called —
  a tautology with setup code.
- Snapshot tests accepted in bulk during unrelated changes.
- Retrying flaky tests in CI without tracking retry rates.
- Testing through the UI what a unit test proves in milliseconds.

## Test data management

- Builders/factories with sane defaults and explicit overrides beat
  shared fixture files: the test shows what varies, defaults hide
  what does not matter.
- Production data copies are a liability: PII, staleness, size.
  Synthetic data shaped like production (distributions, edge cases)
  without being production.
- Seed data versioned with migrations; tests that depend on seed
  rows state that dependency or create their own.
- Time, randomness, and ids generated through injectable seams;
  deterministic seeds in CI, varied seeds locally to explore.
- Large fixtures (files, payloads) stored as testdata with a note
  on provenance and regeneration; binary blobs without provenance rot.

## Judging whether the suite works

- Escape analysis: defects reaching production classified by why
  tests missed them; the class distribution drives investment.
- Mutation score on critical modules, flake rate, suite duration,
  and quarantine count tracked as suite health metrics.
- A suite nobody trusts gets bypassed; trust is rebuilt by fixing
  flakiness and false failures visibly, not by adding more tests.

## Communicating test changes

- PR description names the behavior each new test pins and the
  level chosen; "added tests" without the behavior is unreviewable.
- Coverage deltas reported per touched module, not as a global
  percentage that hides where the change landed.
- Quarantined or deleted tests listed with reasons and owners;
  silent test removal is a coverage change in disguise.

- Metrics to watch after shipping: suite duration, flake rate,
  quarantine count, and escape classes. A test investment that
  does not move one of these gets re-examined, not repeated.

- New test infrastructure (runners, containers, fixtures)
  is owned like production code: documented, maintained,
  and removed when the behavior it pinned is gone.

## Review checklist (for test diffs)

- [ ] Level chosen deliberately; could this be proven faster lower?
- [ ] Oracle independent of implementation; boundaries and errors covered?
- [ ] Deterministic: clock/random/order/environment controlled?
- [ ] Doubles at owned boundaries; stubs contract-checked?
- [ ] Names state behavior and condition, not method names?
- [ ] No sleeps as synchronization; no shared mutable state?
- [ ] Regression test fails on old code (demonstrated for bug fixes)?
- [ ] Suite runtime impact acceptable; test count change explained?

## Verification gates

```bash
<full suite command as CI runs it>          # counts and duration recorded
<single new/changed test command>           # targeted, during iteration
# determinism checks where supported:
<suite with shuffled order / repeated runs> # flake-rate evidence
<coverage command>                          # branch coverage on touched modules
# mutation/fuzz where configured, on the touched core logic
```

Report: tests added/changed, what behavior each pins, suite counts
before/after, flake-rate evidence where relevant, and any coverage
claim scoped to the modules actually measured.
