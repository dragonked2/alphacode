---
name: performance-profiling
description: "Identify performance bottlenecks: CPU profiling, memory analysis, I/O optimization, and benchmarking strategies."
---

# Performance Profiling Skill

Systematic performance investigation and optimization.

## Process

1. **Define target** — what metric to improve (latency, throughput, memory)
2. **Baseline** — measure current performance under realistic conditions
3. **Profile** — use appropriate profiler for the bottleneck type
4. **Identify** — find the top hotspots (usually 20% of code causes 80% of time)
5. **Optimize** — targeted fix for the biggest bottleneck
6. **Verify** — re-measure, confirm improvement, check for regressions

## Profiling Tools by Bottleneck

- **CPU**: flame graphs, sampling profilers, perf/Instruments, Rust `cargo flamegraph` / `perf` on Linux
- **Memory**: heap dumps, allocation trackers, leak detectors, RSS/watch counters
- **I/O**: strace, network traces, disk benchmarks, syscall counts
- **Concurrency**: thread analyzers, lock contention profiling, task timelines
- **Agent/tool latency**: split wall time into queue wait, tool execution, logging/serialization, provider round-trip, and model time

## Where to Look First

- **Per-call overhead**: serialization, cloning large inputs, schema construction, env reads, mutex locks, filesystem `exists()` checks, string lowercasing, repeated work in a shared choke point
- **Per-turn overhead**: rebuilding tool definitions/schemas or skill indexes every turn, re-reading unchanged files, sequential independent tool calls, unbounded context growth
- **Per-search overhead**: scanning or allocating copies of large corpora on every query; prefer precomputed indexes, bounded scans, early exits, and cached parsed data
- **Startup overhead**: eager loading/parsing of bundled resources that can be lazy or shared once per process

## Benchmarking Rules

- Warm up before measuring (JIT, caches, connection pools)
- Run enough iterations for statistical significance
- Measure in production-like environment
- Isolate from noise (dedicated machine, no other workloads)
- Use percentiles (p50, p95, p99), not just averages
- Report the exact workload, baseline, change, and correctness constraints
- Distinguish measured local gains from unverified hypotheses; if measurement is excluded, say so plainly and do not invent numbers
- Verify correctness and edge cases after optimization — a faster wrong result is a regression
