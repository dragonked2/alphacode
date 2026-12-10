# Alphacode 1.1.41 improvement coverage

Requested scope: performance, speed, responses, stability, accuracy, tools,
output, input, UI/UX, connections, providers, models, harness, automation,
skills, logic, mindset, and workflow. The numerical target is 10× in each area.

Status: source changes implemented, validation excluded by user instruction.
No check, test, compiler, benchmark, or binary packaging was run. None of the
rows below establishes a measured 10× gain or production correctness.

| Area | Implemented change | Evidence still required |
| --- | --- | --- |
| Performance | Cursor-based SSE framing; no temporary string for valid UTF-8 chunks; fast unchanged-schema path | CPU/allocation profiles with small and large catalogs |
| Speed | Up to eight concurrent ordinary file reads with ordered results | Serial/concurrent wall time on identical warm/cold files |
| Responses | 1.1.41 preserves split UTF-8 and drains events after heartbeats | Provider integration and time-to-first/last-visible-token |
| Stability | Atomic MCP persistence; bounded blank frames; scheduler normalization | Interrupted-write, reconnection, and long-session runs |
| Accuracy | Equally strong automatic skill intents decline selection | Labeled routing corpus, false activation and missed activation rates |
| Tools | Multi-file reads retain inline errors and deterministic section order | Existing multi-file read regression suite and cancellation tests |
| Output | Ordered multi-file sections; multiline SSE; direct response-text snapshot comparisons | Content/order equivalence and multilingual stream fixtures |
| Input | Lazy cached path normalization; deferred model filtering | Input-to-paint p50/p95/p99 while searching and streaming |
| UI/UX | Search input stays urgent while filtering is deferred | Keyboard, IME, screen-reader and large-model-list interaction runs |
| Connections | 15-second connect deadline; session resubscription; 256-request bound; HTTP body deadlines | Stalled handshake, late open, disconnect/reconnect, selected-chat recovery |
| Providers | Shared reads for live model-unavailability entries | Concurrent provider-route selection and contention measurements |
| Models | Preserve identical model sets while refreshing freshness timestamps | Account-switch, stale snapshot and changed-catalog regression runs |
| Harness | Blank-line circuit breaker; deadline examined after reads | Oversized, blank, unknown, EOF and slow-reader fixtures |
| Automation | Valid interval bounds; finite reserve; zero-token guard; load-time pruning | Invalid-config fixtures and rate-budget simulation |
| Skills | Unclosed-marker termination; borrowed suffixes; ambiguity handling; bounded local references | Malformed marker and labeled intent regression suites |
| Logic | Explicit conservative behavior for ambiguity and invalid numeric input | Edge-case and concurrent-update tests |
| Mindset | Broad tasks require a coverage ledger and distinguish targets from evidence | Evaluated task-completion and unsupported-claim rates |
| Workflow | Preserve release tags, state skipped verification, track all requested areas | End-to-end engineering task evaluation |

## Measurement contract for the 10× target

Use the same source baseline, workload, hardware, provider/model/account,
network conditions, cache state and output correctness criteria. Measure local
overhead separately from external provider inference and rate limits. Report
sample size, repeated-run distributions, and median plus tail latency.

For latency, 10× means baseline latency divided by candidate latency is at
least 10 on the stated workload. For throughput, it means at least 10× completed
correct operations per unit time at equal resource limits. Accuracy, stability
and UX require named quality metrics; “10× better” has no single defined unit.
Do not achieve speed claims by losing output, bypassing authorization,
increasing costs without disclosure, or reducing correctness coverage.

## Remaining limits

- TUI rendering and Windows console scheduling were not modified in this
  release work. Their end-to-end latency remains unmeasured.
- External models, inference hardware, network latency and provider quotas
  cannot be made universally 10× better by local source edits.
- Dynamic skill commands still use synchronous shell execution; this patch
  fixes parser nontermination, not arbitrary child-process hangs.
- MCP persistence is atomic per write; it does not merge competing stale
  writers. Config reloads and concurrent mutations need integration coverage.
- A generic blocking harness reader requires transport-level read timeouts;
  checking elapsed time cannot preempt a blocked read.
- Prompt changes describe execution expectations; their effects on model
  quality and task completion have not been evaluated.
- All described changes are consolidated into the source-only v1.1.41 release.
  The original source tag at 4eefe820 was replaced at the user's explicit request;
  earlier downloads can contain the older snapshot. No new binaries were built.
