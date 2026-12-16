---
name: optimization
description: "Improve performance, latency, throughput, memory usage, or general efficiency by defining metrics, measuring, attributing bottlenecks, and prioritizing macro-optimizations."
---

# Optimization Skill

Systematic, evidence-driven performance optimization workflow.

## Process

1. **Define Metrics** — identify the exact workload and metric (latency p50/p95/p99, throughput, memory, CPU, allocations, I/O, tokens)
2. **Measure Baseline** — capture current performance before any changes under a realistic workload
3. **Profile** — use profiling tools and traces to find actual bottlenecks; never guess
4. **Attribute** — map bottlenecks to specific code paths, hot loops, locks, allocations, syscalls, or round-trips
5. **Prioritize** — fix the highest-impact bottleneck first; separate local overhead from external/provider latency and model quality
6. **Optimize** — apply targeted changes that preserve behavior (algorithm, data structure, caching, concurrency, batching, I/O)
7. **Verify** — re-measure, confirm improvement, and check correctness and regressions

## Rules

- Never claim a speedup without a baseline or a clearly labeled estimate; distinguish measured results from expected effects
- Never guess at bottlenecks — profile first
- One change at a time so impact is attributable; note interactions when batching changes
- Document before/after metrics and environment for every optimization
- Prefer algorithmic, I/O, and round-trip improvements over micro-optimizations
- Treat numerical goals such as "10x" or "100x" as measurement targets with a named metric and correctness constraints, not slogans
- If a check, build, or benchmark is explicitly excluded by the operator, honor that constraint, label findings unverified, and do not fabricate measurements
- If optimization reduces readability, add a comment explaining why

## High-Leverage Targets

- **Round-trips**: batch independent tool calls in one response; parallelize reads/searches/probes; eliminate redundant confirmations and repeated inventory
- **Repeated work**: cache parsed schemas, skill indexes, static definitions, and unchanged observations; avoid recomputing expensive values per call
- **Sequential scans**: avoid O(n²) scans; use maps/indexes/binary search; stop scans early when only a capped signal is needed
- **Allocations**: avoid cloning or serializing large payloads; hash/stream structurally; reuse buffers; borrow instead of lowercasing or copying
- **Locks and contention**: shrink critical sections; use atomics/read locks/fast-path flags; never hold a lock across I/O or await
- **I/O and processes**: buffer writes, coalesce syscalls, avoid spawning a process when a native tool does the job, keep background jobs tracked with `bg`
- **Context**: keep outputs bounded, search before reading whole files, use ranges/offsets, and preserve prompt-cache-friendly stable prefixes

## Verification Loop

1. Capture the same benchmark or workload before and after.
2. Run the closest correctness checks available; if excluded, state exactly what remains unverified.
3. Inspect the diff for unintended behavior changes (ordering, caching staleness, redaction, error paths).
4. Report the achieved change with evidence and remaining limits.

## Common Patterns

- **Algorithmic**: O(n²) → O(n log n) or O(n)
- **Caching**: memoize expensive repeated computations with correct invalidation
- **Batching**: combine many small operations into fewer large ones or round-trips
- **Lazy evaluation**: defer work until the result is actually needed
- **Concurrency**: parallelize independent work while preserving result order and state safety
- **I/O**: async, buffering, fewer system calls
- **Memory**: reduce allocations, reuse buffers, arena allocators
