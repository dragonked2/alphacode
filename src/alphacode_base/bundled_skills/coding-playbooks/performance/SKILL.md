---
name: coding-performance
description: "Performance decision playbook: baseline/profile/attribute discipline, percentile thinking, algorithmic and I/O decision rules, caching/batching tradeoffs, honest speedup reporting. Load via coding-playbooks for latency, throughput, memory, or CPU work."
---

# Performance Playbook

Performance work without measurement is superstition with a diff.
The generic `optimization`/`performance-profiling` skills state the
process; this is the decision layer: what to measure, which lever to
pull, and what claim the evidence supports. Pair with the language
playbook for profiler specifics.

## Mental model & invariants

- Performance is a property of a workload on a system, not of code
  in isolation. Every claim names: workload, environment, build,
  metric, and distribution (p50/p95/p99), or it is marketing.
- Latency, throughput, and resource cost trade against each other.
  Batching raises throughput and latency; caching cuts latency and
  adds staleness/memory; parallelism cuts latency and adds contention.
  State which one you are buying and what you are paying.
- The bottleneck is singular at any moment (Amdahl): optimizing
  non-bottleneck code changes nothing user-visible. Profile finds it;
  intuition usually names the wrong place.
- Tail latency is user experience at scale: p99 of a fan-out request
  is the p50 of its slowest dependency. Averages hide the users who
  churn.
- Queues convert overload into latency, then into memory, then into
  collapse. Bounded queues with shedding beat unbounded queues with
  hope; utilization near 100% means queueing delay explodes.
- Algorithmic complexity beats constant factors, I/O elimination beats
  CPU tuning, and round-trip count beats payload micro-trimming —
  in that order, almost always.
- A faster wrong result is a regression. Correctness gates run with
  every performance change; caching/batching change semantics and
  must be reviewed as behavior changes.

## Recon checklist

- [ ] The metric and target: latency percentile, throughput, memory
      ceiling, CPU cost, startup time — with a number and a deadline.
- [ ] The workload: representative inputs, data sizes, concurrency,
      cache state (cold/warm), downstream behavior. Production traces
      or load tests over synthetic guesses where possible.
- [ ] Current baseline measured on that workload, recorded with
      environment (machine, versions, build mode, flags).
- [ ] Observability available: profiler, tracing, metrics, query logs,
      allocation tracking. If none, adding measurement is step one.
- [ ] Constraints: correctness invariants, consistency requirements,
      memory budget, cost ceiling, compatibility — the walls the
      optimization must not move.
- [ ] Recent changes in the window: deploys, data growth, traffic
      shift. Regressions have causes; find them before optimizing
      around them.

## The discipline: baseline → profile → attribute → change → verify

1. **Baseline**: repeatable workload, multiple runs, distribution
   recorded. If run-to-run variance swamps the expected gain, fix
   the measurement first (isolation, warmup, more iterations).
2. **Profile**: CPU sampling/flame graph for compute, allocation
   profile for GC/memory, block/lock profile for contention, trace
   waterfall for distributed latency, query log for DB time.
3. **Attribute**: map hot spots to code paths and classify: algorithmic,
   I/O wait, serialization, allocation, contention, downstream.
   The class decides the lever; do not tune constants for an
   algorithmic problem.
4. **Change one lever at a time** where feasible; when batching
   changes, state that attribution is joint.
5. **Verify**: same workload, same conditions, before/after
   distributions, correctness suite green, resource side effects
   (memory, downstream load) checked. Report the delta with its
   variance, not a single best run.

## Symptom → likely cause → first check

| Symptom | Likely cause | First check |
|---|---|---|
| p50 fine, p99 terrible | GC pauses, lock contention, downstream tail, retries, queueing | Trace waterfall percentiles; GC/lock profiles |
| Slow only at scale/data growth | O(n²) path, missing index, unbounded result set | Complexity audit; query plans; payload sizes vs data |
| Slow first request, fast after | Cold start: JIT, opcache, connection pools, lazy init | Startup profile; warmup behavior; pool sizing |
| Throughput plateaus, CPU low | I/O bound, pool exhaustion, downstream limit, lock | Wait-state profile; pool metrics; downstream latency |
| CPU high, throughput low | Busy loop, contention spinning, serialization, logging volume | CPU flame graph; log rate; lock profile |
| Memory grows with uptime | Unbounded cache/queue, leak, fragmentation | Heap profile/dump diff; cache size metrics |
| Latency spikes periodic | GC, cron/batch jobs, cache expiry stampede, autoscaling events | Timeline correlation: GC logs, job schedule, TTL alignment |
| One endpoint slow, others fine | N+1, missing index, chatty downstream, huge payload | Query count; trace spans; response size |
| Regression after deploy | New query pattern, cache disabled, dependency change, logging | Diff the path; compare profiles old vs new |
| Fast in staging, slow in prod | Data volume/shape, cache warmth, instance size, noisy neighbors | Prod-shaped data; resource limits; traffic mix |

## Decision rules by lever

### Algorithm & data structure
- Membership in loop → set/map; repeated sort → sort once or heap;
  nested loops over same data → index/join; string building in loop
  → builder/join. State complexity before/after.
- Choose structures by access pattern: hash for lookup, tree for
  ordered/range, array for scan, trie for prefix. Measure constant
  factors at real sizes — asymptotics lie at small n.

### I/O and round trips
- Count round trips first: N+1 queries, per-item API calls,
  sequential awaits of independent work. Batch, join, parallelize
  (bounded), or cache — in that preference order.
- Payload: project only needed fields/columns, paginate/stream large
  results, compress where bandwidth-bound (measure CPU cost).
- Connection pooling sized to downstream capacity; pool queue wait
  is latency — monitor it, do not just enlarge pools.

### Caching
- Cache only with: measured hit benefit, invalidation story, size
  bound, TTL/staleness budget agreed with the data owner, stampede
  protection on hot keys. A cache without invalidation is a bug
  scheduled for later.
- Layer choice: in-process (fast, per-instance staleness), shared
  (Redis/memcached, network cost), HTTP/CDN (public data), DB buffer
  pool (indexes). Prefer the layer closest to the reader that meets
  consistency needs.
- Memoize pure functions with bounded size; cache negative results
  deliberately or not at all.

### Batching & parallelism
- Batch where per-item overhead dominates (DB writes, API calls,
  syscalls); bound batch size and flush latency; partial-failure
  semantics decided explicitly.
- Parallelize independent work with bounded concurrency matched to
  the bottleneck resource (cores for CPU, downstream capacity for I/O).
  Unbounded fan-out moves the queue downstream and calls it speed.
- Async/event-driven for I/O concurrency; threads/processes for CPU;
  know which resource you are actually short of.

### Allocation & memory
- Reduce allocation rate before tuning GC: reuse buffers, borrow
  instead of copy, stream instead of materialize, avoid intermediate
  collections in hot paths.
- Memory ceiling work: measure live set vs heap, find retainers
  (dominators), bound every cache/queue/registry. Raising the heap
  without a leak check postpones and enlarges the crash.

### Startup & cold paths
- Lazy-load heavy modules, defer non-critical init, pre-warm pools
  and JIT where the platform allows; measure cold vs warm separately
  and report both.

## Debugging performance regressions

1. Confirm with the baseline workload on old vs new build, same
   conditions; rule out environment/data drift first.
2. Bisect with the benchmark as the test, respecting noise margins
   (repeat runs, median comparison).
3. Diff profiles (flame graph differential) to see what grew.
4. Check the usual deploy-coupled causes: query plans changed,
   cache cold/disabled, logging level, dependency version, instance
   size, feature flag enabling a heavier path.

## Refactor-for-performance safety

- Performance refactors are behavior changes until proven otherwise:
  ordering, error timing, partial results, and consistency all move.
  Characterization tests first on the affected path.
- Keep the readable version's structure where the gain is marginal;
  comment deliberate ugliness with the measurement that justifies it.
- Guard the gain: benchmark in CI with noise-aware thresholds, or
  the regression returns silently within quarters.

## Test strategy

- Correctness suite green is necessary, not sufficient: add tests for
  cache invalidation, batch partial failure, pagination boundaries,
  and concurrency limits introduced by the change.
- Load test at and beyond expected peak to find the failure mode
  (queueing, shedding, collapse) before production does.
- Soak test for leak-class changes: memory/queue metrics over time,
  not a single snapshot.

## Concurrency & error-handling interactions

- Timeouts and retries are performance features: a retry without
  backoff under overload is a self-inflicted traffic multiplier.
- Backpressure and load shedding protect tail latency; decide what
  gets dropped, queued, or degraded, explicitly.
- Lock contention fixes: shrink critical sections, shard, read-mostly
  structures, or ownership transfer — measured with block profiles,
  not guessed.
- Circuit breakers convert downstream slowness into fast failure;
  tune thresholds against measured downstream behavior.

## Decision heuristics

- Optimize the path users wait on, weighted by traffic: a 10%
  gain on the hot endpoint beats 10x on an admin page.
- Prefer removing work to speeding work: cache, batch, skip,
  paginate, project fewer fields, call less often.
- Set a budget before starting (latency, memory, cost) and stop
  when met; unbounded optimization consumes correctness margin.
- Every optimization that adds state (cache, pool, index) adds
  an operational obligation; price it into the decision.
- If the gain needs a paragraph to explain but no profile to
  support it, it is not ready to merge.

## Worked scenario: "search endpoint p95 doubled after data growth"

1. Baseline p50/p95/p99 and query count/time at current data
   volume; confirm growth correlation vs deploy correlation.
2. Profile: trace spans split DB vs app vs downstream; query
   plans for the top queries at production cardinality.
3. Usual causes: index no longer selective, N+1 multiplied by
   result size, unbounded result materialization, sort without
   index. Fix the named one: index, eager load, pagination,
   projection.
4. Re-measure same workload and data volume; check write-path
   cost of any new index and memory of any new cache.
5. Guard: latency alert on the percentile, query-count test,
   data-volume-aware load test in the release checklist.

## Anti-patterns

- Micro-optimizing cold code while the hot path waits on I/O.
- Caching to hide an N+1 that a join would eliminate.
- Parallelizing against a saturated downstream and calling the
  queue transfer a speedup.
- Benchmarking on a laptop with dev builds and extrapolating
  to production claims.
- Tuning GC/pool/flag folklore copied from another system
  without local profile evidence.

## Capacity and cost thinking

- Know the saturation point and the failure mode beyond it:
  graceful degradation, shedding, or collapse. Load test finds it
  before marketing does.
- Headroom policy explicit: run at a target utilization that keeps
  queueing delay acceptable for the latency SLO; 100% utilization
  is a latency outage with good CPU graphs.
- Cost per request/transaction as a metric alongside latency;
  optimizations that cut latency by multiplying instances may
  lose on cost — state the trade.
- Downstream capacity is part of your budget: your speedup that
  saturates a shared DB is a transfer, not a gain.
- Autoscaling reacts to signals with lag; pre-warming and
  load-shedding cover the gap that scaling cannot.

## Judging whether it worked

- Same workload, same conditions, distributions compared; gain
  persists across runs and cache states, not one lucky run.
- Tail percentiles and error rate move with the mean, or the
  improvement is incomplete.
- Guardrail in place (benchmark threshold, latency alert) so the
  gain survives future changes, with an owner for the alert.

## Communicating performance changes

- PR description carries baseline, after-numbers, workload, and
  environment in a table reviewers can sanity-check.
- Semantic trades (staleness, ordering, partial results) called
  out explicitly for product/owner sign-off where relevant.
- Rollout with metric watch: the percentile that motivated the
  work is watched through deploy, with a rollback trigger stated.

## Review checklist

- [ ] Baseline and after-numbers on the same workload, distributions shown?
- [ ] Bottleneck identified by profile, not intuition?
- [ ] Correctness suite green; semantic changes (cache/batch/order) reviewed?
- [ ] Resource side effects: memory, downstream load, cost?
- [ ] Bounds on every new cache/queue/pool/fan-out?
- [ ] Gain guarded by benchmark/threshold where regression is likely?
- [ ] Claim scoped: workload, environment, build, variance?

## Verification gates

```bash
<benchmark/load command>     # before and after, same conditions, repeated
<correctness suite command>  # green with the change
<profiler command>           # hot spot moved/shrunk as predicted
# report: metric, workload, environment, p50/p95/p99 or throughput,
# memory/CPU side effects, variance across runs
```

No baseline, no speedup claim. Estimates are labeled estimates with
their assumptions; measured results name their conditions.
