---
name: coding-concurrency
description: "Concurrency decision playbook: shared-state inventory, happens-before reasoning, lock/channel/actor selection, cancellation, timeouts, backpressure, race/deadlock diagnosis. Load via coding-playbooks for threads, async, queues, or ordering work."
---

# Concurrency Playbook

Concurrency bugs are schedule-dependent: the code is wrong, the test
just has not found the interleaving. This playbook is about making
shared state explicit, choosing the synchronization model deliberately,
and proving behavior under adversarial schedules. Pair with the
language playbook for primitives.

## Mental model & invariants

- Concurrency is about interleavings, parallelism about execution.
  Async single-threaded code races at every await point; threaded
  code races everywhere. Both need the same discipline.
- Shared mutable state is the hazard. Inventory it: every field,
  collection, cache, file, and row touched by more than one
  task/thread/request. Uninventoried state is unsynchronized state.
- Happens-before is the contract: without a synchronization edge
  (lock, channel, atomic, volatile, await completion), there is no
  guarantee another thread sees your write, or sees writes in order.
- Check-then-act is a race unless atomic: `if (!map.contains(k))
  map.put(k, v)`, read-modify-write counters, balance checks before
  debit. Use atomic operations, locks, or single-owner serialization.
- Every wait needs a bound and an exit: timeout, cancellation,
  context, shutdown signal. Unbounded waits convert bugs into hangs
  and hangs into outages.
- Queues are where overload lives. Bounded with a shedding/blocking
  policy decided in advance, or unbounded until memory decides for you.
- Cancellation is cooperative and must be designed: who signals, who
  checks, what cleanup runs, what partial state is acceptable.
  Killing threads/tasks mid-operation corrupts invariants.
- Ordering guarantees exist only where you built them. If order
  matters (events, writes, messages), sequence explicitly; arrival
  order under concurrency is not submission order.

## Recon checklist

- [ ] Execution model: threads, async tasks, processes, actors,
      event loop — and where each runs (pools, sizes, queues).
- [ ] Shared-state inventory: globals/statics, caches, registries,
      connection pools, files, DB rows under concurrent writers.
- [ ] Synchronization in use: locks (which, ordering), atomics,
      channels, concurrent collections, DB transactions/locking.
- [ ] Cancellation/shutdown paths: signals, contexts, tokens;
      what happens to in-flight work on deploy/restart.
- [ ] Timeout posture: every external call bounded? Retry policy
      and its interaction with timeouts (total budget vs per-attempt).
- [ ] Backpressure: bounded queues, concurrency limits, load
      shedding, downstream capacity assumptions.
- [ ] Observability: thread/task dumps, pool metrics, queue depths,
      race detector in CI, deadlock detection.
- [ ] Idempotency: which operations can repeat safely (retries,
      redelivery, duplicate requests) and which need dedup keys.

## Choosing the model (decision table)

| Situation | Model | Watch out |
|---|---|---|
| State with clear single owner, event-driven | Actor / owning task + channel | Mailbox bound; request-reply timeouts |
| Small shared state, short critical sections | Mutex | Hold time; never call out while holding |
| Read-heavy, rare writes | RW lock / copy-on-write / immutable snapshot swap | Writer starvation; copy cost |
| Counter/flag only | Atomic | Compound invariants still need locks |
| Producer/consumer pipeline | Bounded channel/queue + workers | Backpressure policy; poison messages |
| Request fan-out | Bounded parallelism + errgroup/allSettled semantics | Downstream capacity; partial failure |
| Cross-process/service state | DB transaction, conditional update, distributed lock with TTL | Lock expiry vs operation duration; fencing |
| CPU-bound parallel work | Thread/process pool sized to cores | Shared-nothing partitioning; merge cost |
| I/O-bound many-waiters | Async tasks / virtual threads | Blocking calls stalling the loop/pool |

Prefer, in order: immutability → confinement (single owner) →
message passing → locks → lock-free. Each step down trades proof
ease for performance; demand measurement for the trade.

## Defect classes (symptom → cause → check)

| Symptom | Cause | Check |
|---|---|---|
| Intermittent wrong totals/lost updates | Read-modify-write race | Atomic increment or lock around compound op |
| Deadlock under load | Lock ordering inversion; lock held across await/blocking call | Dump stacks; global lock order; scope guards |
| Hang, CPU idle | Unbounded wait: channel/lock/future with no timeout or lost wakeup | Thread/task dump; timeout audit |
| Hang, CPU spinning | Busy-wait, retry without backoff, select-default loop | CPU profile; backoff + jitter + cap |
| Works in tests, races in prod | Schedule diversity; more cores/load in prod | Race detector + stress test with forced interleavings |
| Duplicate effects (double charge/send) | Retry/redelivery without idempotency | Idempotency keys, dedup store, conditional writes |
| Stale reads after write | Missing happens-before; cache without invalidation; replica lag | Synchronization audit; read-your-writes requirement |
| Thread/task leak growth | Spawned work with no exit; blocked on never-closed channel | Count over time; exit-condition audit per spawn |
| Pool exhaustion cascade | Blocking on downstream while holding pool threads; unbounded queue | Bulkheads, timeouts, bounded queues, shedding |
| Ordering violations | Concurrent producers, retries reordering, parallel processing | Sequence numbers, single-partition ordering, reorder buffer |
| Cancellation leaves partial state | Multi-step op interrupted between steps | Transaction/compensation; cancel-safe checkpoints |
| Priority inversion / starvation | Long critical sections, unfair locks, noisy neighbor task | Hold-time metrics; fairness; isolation |

## Debugging workflow

1. Capture state before restart: thread dump (all threads, BLOCKED
   cycles), goroutine/task dump, pool/queue metrics. The dump is
   the evidence; restart destroys it.
2. Reproduce with amplification: loop the scenario, add concurrency,
   shrink timing windows (delays at suspect points in a test build),
   run under race detector. Establish a failure rate.
3. Force interleavings deterministically in tests: latches/barriers
   at the race window, controlled executors, virtual time. A test
   that sleeps and hopes will flake or pass vacuously.
4. Audit the shared-state inventory against synchronization: for
   each item, name the guarding mechanism or the confinement proof.
   Gaps are the bug list.
5. Lock-order audit: list acquisition orders per path; any cycle is
   a latent deadlock. Impose a global order or merge locks.
6. Bisect schedule sensitivity: single-threaded/single-worker run
   passes? Then it is concurrency, not logic — narrow by disabling
   parallelism per component.
7. Verify fix by rate: same amplification that failed before, enough
   runs to beat the old rate, race detector clean.

## Refactor strategies & safety nets

- Introduce confinement: move shared state into an owning task/actor
  or behind a single lock with a documented discipline; delete the
  scattered synchronization it replaces.
- Replace check-then-act with atomic primitives (`computeIfAbsent`,
  CAS loops, conditional DB updates) at the exact race window.
- Shrink critical sections: compute outside, lock to publish;
  never I/O, callbacks, or await inside a lock.
- Add bounds: queue capacities, concurrency limits, timeouts,
  retry caps. Each bound needs an overload behavior (reject, shed,
  degrade) chosen, not defaulted.
- Thread context explicitly (cancellation tokens/contexts) through
  call chains instead of globals/ThreadLocal; clear ThreadLocal in
  pooled threads in `finally`.
- Safety nets: race-detector CI, stress tests with rates, deterministic
  interleaving tests for known windows, dump-on-hang in test harness.
- Migrate models incrementally (locks → actor) behind an interface
  with parallel-run comparison where behavior is subtle.

## Test strategy

- Deterministic interleaving tests for each known race window.
- Stress/soak: sustained concurrent load, invariant assertions
  (conservation, uniqueness, ordering), resource counts stable.
- Race detector always on in CI for concurrent packages/modules.
- Cancellation tests: cancel mid-operation, assert cleanup and
  acceptable partial state; shutdown tests with in-flight work.
- Timeout/retry tests with fake clocks and fail-then-succeed doubles;
  assert total budget respected, no retry storm.
- Idempotency tests: duplicate delivery, concurrent duplicates,
  retry after ambiguous failure — exactly-once effect asserted.

## Performance pitfalls

- Contention: global lock, hot atomic cache line, single queue.
  Shard, batch, or transfer ownership; measure with block/lock profiles.
- False sharing and convoying: pad/shard hot counters; keep critical
  sections short so waiters do not pile up.
- Oversubscription: more runnable threads than cores for CPU work;
  context-switch and cache costs exceed gains. Size pools by work type.
- Unbounded fan-out against downstreams: concurrency limit matched
  to downstream capacity; queue at your edge where you control shedding.
- Synchronization overhead in uncontended case is small; do not
  remove locks for speed without a profile naming them.

## Error-handling idioms

- Errors in spawned work must surface: joined/awaited handles,
  errgroup first-error, supervised restart with backoff. Fire-and-
  forget is fire-and-lose-the-error.
- Partial failure semantics decided per fan-out: fail-fast, collect
  all, or best-effort with reporting. Never accidental.
- Timeouts compose: per-attempt < total budget < caller deadline;
  retry only idempotent, backoff+jitter, cap attempts and time.
- Poison messages/jobs: bounded retries then dead-letter with
  alerting; one bad item must not stall the pipeline.
- Shutdown: stop accepting, drain in-flight with deadline, force
  after; log what was abandoned. Deploys are concurrency events.

## Decision heuristics

- Model the state machine before the synchronization: states,
  transitions, who may trigger them. Most race fixes are state
  modeling fixes wearing lock costumes.
- Single-writer beats multi-writer with locks wherever the
  architecture allows; queues make single-writer cheap.
- Prefer failing fast (reject, shed, timeout) to queueing
  silently; visible overload is operable, hidden overload is not.
- Idempotency is the cheapest concurrency control across
  processes: design operations to be safely repeatable first,
  then add locking only where repeatability is impossible.
- If correctness needs a comment explaining why the schedule
  cannot interleave badly, it can — add the synchronization.

## Worked scenario: "duplicate emails sent under retry"

1. Trace the send path: who retries (client, queue, scheduler),
   where ambiguity arises (timeout after send, crash before ack).
2. Decide the dedup key: business operation id, stored atomically
   with the send record (unique constraint) before dispatch.
3. Make the worker claim-then-send with conditional update;
   concurrent duplicates lose the claim and exit as success.
4. Test concurrent duplicate delivery and crash-between-claim-
   and-send; define recovery for claimed-but-unsent records.
5. Monitor duplicate-suppression rate; a spike means an upstream
   retry storm to fix at its source.

## Anti-patterns

- Sleep-based coordination ("wait 100ms for the other task").
- Double-checked locking without correct memory semantics
  for the language in question.
- Unbounded thread/task creation per request or per item.
- Distributed locks without TTL, owner token, and fencing
  where correctness depends on exclusion.
- Catching cancellation/interruption and continuing the loop.

## Distributed concurrency

- Across processes, locks become leases: TTL, owner token, and
  fencing tokens where a stale holder must not act. A lock without
  fencing is advisory under pauses (GC, VM stall, network partition).
- Prefer conditional writes and unique constraints in the datastore
  of record over distributed locks; the DB already serializes.
- Exactly-once delivery does not exist; exactly-once effect is
  built from at-least-once delivery plus idempotent consumers
  plus dedup storage.
- Ordering across partitions is not global ordering; design
  consumers to tolerate reordering or partition by the key whose
  order matters.
- Clock-based coordination (leases, expiry) assumes bounded skew;
  state the assumption and monitor skew where it matters.
- Leader election via consensus systems (etcd/ZooKeeper/DB) over
  hand-rolled heartbeat schemes; split-brain is the default failure.

## Judging whether it worked

- Invariants hold under stress with fault injection: kills,
  pauses, duplicate delivery, downstream slowness.
- Resource counts (threads, tasks, connections, queue depth)
  return to baseline after load; growth is a leak until proven else.
- Overload behavior observed, not assumed: shedding/degradation
  engages at the designed thresholds.

## Communicating concurrency changes

- PR description names the shared state touched, the model chosen,
  and the invariant each synchronization mechanism protects.
- Stress/race evidence attached: rates, detector output, load
  levels — reviewers cannot verify schedules by reading alone.
- Overload and shutdown behavior stated explicitly; these are the
  paths production exercises during incidents and deploys.

- Metrics to watch after shipping: queue depths, pool wait time,
  goroutine/thread counts, lock hold times, duplicate-suppression
  and shedding rates. Concurrency changes are monitored changes.

- Rollback plan for concurrency changes includes draining
  in-flight work; reverting code under load is itself a
  concurrency event and gets the same care as the deploy.

## Review checklist

- [ ] Shared-state inventory updated; each item's guard named?
- [ ] Check-then-act windows atomic or locked?
- [ ] Lock ordering consistent; no I/O/await/callbacks under lock?
- [ ] Every spawn has exit condition, error surfacing, bound?
- [ ] Queues/fan-out bounded with overload behavior chosen?
- [ ] Timeouts, cancellation, shutdown paths tested?
- [ ] Idempotency for retried/redelivered operations?
- [ ] Race detector + stress/interleaving tests cover the change?

## Verification gates

```bash
<test suite with race detector, e.g. go test -race ./... / TSan build>
<stress test command>            # rate/invariant evidence recorded
# hang diagnosis evidence when applicable:
<thread/task dump command>       # captured before restart, attached to report
```

Report: model chosen and why, shared-state inventory changes,
failure-rate before/after for race fixes, detector results, and
schedules/load levels not covered as unverified.
