---
name: coding-debugging
description: "Debugging decision playbook: reproduce-minimize-bisect-instrument workflow, symptom-to-cause tables, flakiness and CI/local divergence taxonomy, evidence discipline. Load via coding-playbooks when the cause of a failure is not yet proven."
---

# Debugging Playbook

For failures whose cause is not yet proven. The generic `debug` skill
covers mindset; this is the decision procedure: what evidence to gather,
in what order, and when a hypothesis is proven enough to fix. Pair with
the language playbook for tool specifics.

## Mental model & invariants

- A bug is a divergence between expected and actual behavior at some
  boundary. Debugging is locating the first boundary where actual
  diverges — everything downstream is symptom.
- Evidence outranks intuition, and recent-change bias is real but not
  proof. The base rates: the last change, the boundary (input/config/
  environment), shared state, and only then exotic causes.
- A hypothesis must be falsifiable and cheap to test. "Maybe it's the
  cache" is not a hypothesis; "clearing the cache makes the repro pass"
  is. Prefer the test that splits the space in half.
- Reproduction is the contract: no repro, no fix — only a guess with a
  diff attached. Intermittent bugs need a rate (fails N of M runs),
  not an anecdote.
- Fix the cause at the layer that owns the invariant. Patching the
  symptom site (null check at crash point, retry around corruption)
  leaves the defect alive for the next caller.
- Every fix ships with the regression test that failed before it.
  A fix without a test is a rumor.

## Recon checklist (before touching code)

- [ ] Exact failure: error text, stack trace, wrong output vs expected,
      first occurrence time, frequency, blast radius (one user/all).
- [ ] What changed: deploys, dependency bumps, config, data migration,
      infra, traffic pattern — in the window before first occurrence.
- [ ] Environment of failure vs environment of success: versions,
      config values, data shape, load, timezone, locale, resources.
- [ ] Existing signals: logs, metrics, traces, error tracker entries,
      related tickets. Read them before generating new evidence.
- [ ] The code path: entry point → failing frame, callers, shared
      state, external calls. Map first, instrument second.
- [ ] Prior art: search issues/commits for this error string; someone
      may have fixed a sibling already (and the fix pattern applies).
- [ ] Reproduction assets: failing test, captured input, request log,
      core/heap/thread dump. Preserve volatile evidence before restart.

## The workflow: reproduce → minimize → bisect → instrument

### 1. Reproduce

- Get the failure into a test or a scripted command with a pass/fail
  signal. Manual clicking is exploration, not reproduction.
- Flaky: loop it. `for i in $(seq 1 50); do <cmd> || echo FAIL $i; done`
  Establish the rate; every later claim compares against it.
- Cannot reproduce: narrow the conditions (data, timing, load,
  environment) from the failure evidence. Add observability and wait
  with a plan — what signal, watched where, decides the next step —
  rather than guessing a fix.
- Production-only: capture inputs (sanitized), config snapshot, and
  versions; replay locally or in staging. Never debug by deploying
  speculative fixes to production.

### 2. Minimize

- Shrink input, config, and code path while the failure persists:
  smallest input, fewest flags, direct function call instead of full
  stack. Each reduction that keeps the failure deletes a suspect.
- Delta-debug data: halve the input, keep the failing half. Parsers,
  queries, and payloads shrink fast this way.
- If minimization kills the bug, the removed piece is implicated —
  timing, ordering, size, or interaction. That is a finding, not a
  dead end; record which removal mattered.
- The minimized case becomes the regression test. Name it for the
  defect, assert the correct behavior, watch it fail before fixing.

### 3. Bisect

- Code: `git bisect` with an automated test command when a regression
  window exists. Verify the "good" endpoint actually passes first;
  bisecting from a bad good-endpoint wastes the whole run.
- Data/config: toggle halves (feature flags, config blocks, dataset
  halves) with the same split-the-space discipline.
- Call path: binary-search the boundary — assert/log invariants at the
  midpoint of the path; move toward the divergence. The first wrong
  value is upstream of every symptom.
- Dependencies: pin/unpin suspect versions; lockfile diffs are code
  changes with other people's names on them.

### 4. Instrument

- Logs at boundaries with shapes and ids, not prose: input size, key
  fields, branch taken, counts. Structured, removable, and never
  containing secrets or PII.
- Debugger when state is complex and repro is deterministic;
  conditional breakpoints in loops; watchpoints on the corrupted field
  to catch the writer in the act.
- Dumps before restarts: thread dump for hangs, heap dump for memory,
  goroutine/task dump for async stalls. A restart destroys the crime
  scene; capture first, mitigate second.
- Tracing/profiling when the bug is latency or load-dependent:
  where time goes, what waits on what, queue depths at failure.
- Assertions as tripwires: encode the invariant you believe holds;
  the first violation localizes the defect. Keep the good ones as
  permanent guards.

### 5. Fix and verify

- Smallest change at the owning layer; explain the mechanism in the
  commit/PR: cause, why this fixes it, what else it could affect.
- Regression test fails before, passes after — demonstrate both.
- Re-run the surrounding suite; check sibling call sites for the same
  defect pattern (the bug you found is rarely unique).
- For flaky fixes: re-measure the rate over enough runs to claim
  improvement; one green run proves nothing at a 10% flake rate.

## Symptom → cause table (ordered by base rate)

| Symptom | Likely causes, in order |
|---|---|
| Worked yesterday, broken today, no code change | Dependency/config/data/infra change; expired cert/token; upstream API change; clock/DST |
| Works locally, fails in CI | Env vars, timezone/locale, filesystem case, resource limits, test order/parallelism, missing services, version drift |
| Fails only under load | Race, pool exhaustion, unbounded queue, lock contention, downstream rate limit, GC/memory pressure |
| Fails only sometimes, same input | Race, iteration-order dependence, time dependence, cache state, retry masking partial failure |
| Wrong output, no error | Stale cache, off-by-one, unit/timezone conversion, silent fallback/default, partial write read as complete |
| Crash far from cause | Corrupted shared state, null/None propagated, async error detached from origin, memory corruption (native) |
| Hang, no error | Deadlock, unbounded wait (no timeout), infinite loop/retry, pool starvation, backpressure deadlock |
| Memory grows until OOM | Unbounded cache/queue, listener/subscription leak, retained references, per-request accumulation in long-lived process |
| Slow after deploy | N+1 introduced, index dropped/not used, cache disabled, chatty calls, logging volume, cold JIT/opcache |
| Data corruption | Partial transaction, concurrent writers without locking, encoding conversion, truncation, retry double-apply |

## Flakiness taxonomy

- **Time**: sleeps as synchronization, wall-clock assertions, DST,
  expiry races. Fix: injected clocks, await signals, virtual time.
- **Order**: shared state between tests, map/set iteration order,
  parallel test interference. Fix: isolation, sorting, unique resources.
- **Async**: floating promises/tasks, unawaited cleanup, race between
  assertion and completion. Fix: await the actual completion signal.
- **Environment**: ports, temp files, network, locale. Fix: ephemeral
  ports, per-test temp dirs, fakes at boundaries.
- **Load**: timeouts tuned for idle machines, resource contention in
  CI. Fix: condition-based waits with generous deadlines, not fixed sleeps.
- Quarantine is a last resort with an owner and an expiry; a skipped
  flaky test without a ticket is a deleted test with extra steps.
  Retries in CI mask signal — track retry counts as a defect metric.

## CI/local divergence checklist

1. Versions: language runtime, dependencies (lockfile actually used?),
   OS/libraries. Diff `env` and version outputs, do not eyeball.
2. Configuration: env vars present locally from shell profile but
   absent in CI (or vice versa); config files generated vs committed.
3. Data: seed/fixture differences, empty-vs-populated DB, migration state.
4. Resources: CPU/memory limits, disk space, file descriptor limits,
   parallel test workers contending.
5. Filesystem: case sensitivity, path separators, symlinks, permissions,
   line endings (CRLF in scripts/fixtures).
6. Time/locale: TZ, LANG, clock skew; tests asserting formatted dates.
7. Network: services mocked locally but real in CI, DNS, proxy settings.
8. Order/parallelism: run the failing test alone locally; run the full
   suite locally in CI's order/parallelism to reproduce interference.

## Refactor-adjacent debugging

- When a refactor breaks behavior, the characterization tests are the
  spec: whichever side is wrong (test or code) gets named explicitly
  before changing either. Never edit the test to match new behavior
  silently.
- Mechanical vs behavioral changes in one diff make bisection useless;
  split them so `git bisect` can land on the behavioral commit.
- "Refactor" that changes error types, ordering, timing, or resource
  usage is a behavior change for callers; debug it as one.

## Test strategy for debugging

- The regression test is the deliverable alongside the fix: minimal,
  named for the defect, asserting correct behavior at the owning layer.
- Add the boundary siblings: if the bug was empty input, test single,
  max, and malformed too — the fix may handle one and break another.
- Property/fuzz when the defect class is input-shaped (parser crashes,
  invariant violations): the found case becomes a seed, the property
  guards the class.
- Concurrency bugs: deterministic interleaving tests (latches,
  barriers, controlled schedulers) over loop-until-fail; keep the
  loop as a rate check, not the only evidence.

## Performance-bug debugging

- Reproduce with a workload and a number (p95, throughput, memory)
  before profiling; "feels slow" is not a baseline.
- Profile the failing workload, not a convenient one; attribute time
  to code, waiting, or downstream before optimizing anything.
- Compare against the last good version under identical conditions;
  bisect performance regressions like correctness ones, with the
  benchmark as the bisect test and noise margins respected.

## Concurrency & error-handling failure modes

- Error swallowed at a boundary, surfacing later as missing data:
  grep catch/except blocks on the path; enable strict error reporting
  in test/dev so warnings become failures.
- Retry storms: retries without backoff/jitter/cap turning a blip into
  an outage; check retry counts in logs during the incident window.
- Cancellation ignored: tasks that never check context/signal keep
  running after timeout, holding resources; verify shutdown paths.
- Partial failure: multi-step operations without transaction or
  compensation leave half-applied state; look for the step that
  succeeded before the one that failed.

## Decision heuristics under time pressure

- Incident vs bug: if users are impacted now, mitigation (rollback,
  flag off, shed load) precedes root-cause. Capture dumps/logs
  first — mitigation destroys evidence.
- Rollback is a diagnostic: if rollback fixes it, the window is the
  deploy; if not, the cause is data/config/environment/downstream.
- Timebox hypothesis branches: each branch gets a cheap falsifying
  test and a budget; sunk cost is not evidence.
- Escalate with evidence, not vibes: reproduction, rate, window,
  what was ruled out and how. The next person's first hour depends
  on your ruled-out list.
- Two-person rule for destructive diagnostics (data fixes, cache
  flushes in prod): state expected effect and rollback before running.

## Worked scenario: "intermittent 500s, no pattern in logs"

1. Quantify: rate, start time, correlation with deploys/traffic/
   specific endpoints/tenants from metrics, not log sampling.
2. Capture failing request ids end-to-end (trace) vs succeeding
   ones; diff their paths — downstream call, payload size, tenant
   data shape, instance identity.
3. Instance-correlated → bad node/config/cache; payload-correlated
   → data-shaped bug, minimize that payload; time-correlated →
   downstream/cron/expiry.
4. Reproduce the correlated condition locally or in staging;
   add the missing log/metric at the divergence boundary if the
   evidence gap is what blocks diagnosis.
5. Fix, then verify rate goes to zero over a window longer than
   the previous inter-failure gap; absence for five minutes proves
   nothing at a 1% rate.

## Anti-patterns

- Shotgun fixes: changing three things and declaring victory —
  the bug may be masked, and the next regression is unbisectable.
- Debugging by deploying print statements to production without
  a capture plan, sampling, or removal date.
- Treating the first stack frame in library code as the cause
  without tracing what your code passed into it.
- Closing as "cannot reproduce" without stating conditions tried,
  rate bounds, and observability added for recurrence.
- Fixing the instance instead of the class: one bad record repaired,
  the writer that corrupts records untouched.

## Review checklist (for a bug-fix diff)

- [ ] Mechanism explained: cause identified, not just symptom patched?
- [ ] Regression test fails on old code, passes on new — demonstrated?
- [ ] Sibling sites with the same pattern checked/fixed?
- [ ] Fix at the owning layer; no new silent fallback or swallowed error?
- [ ] Flaky claim backed by before/after rates over enough runs?
- [ ] Instrumentation removed or converted to permanent, safe logging?
- [ ] Blast radius stated: what else this change can affect?

## Verification gates

```bash
# The reproduction, before and after (exact command recorded in the PR):
<test command for the regression test>     # must fail pre-fix, pass post-fix
<full suite command for the package>       # no new failures
# Flaky: loop the reproduction enough times to beat the old rate:
for i in $(seq 1 50); do <repro command> || echo "FAIL $i"; done
# Regression window known:
git bisect run <automated test command>
```

Report: cause, evidence, fix, regression test, commands run with
results, and what remains unverified (environments, load levels,
rates not re-measured). A fix whose mechanism cannot be stated is
not ready.
