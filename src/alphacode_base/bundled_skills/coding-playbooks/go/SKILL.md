---
name: coding-go
description: "Go decision playbook: goroutine and channel discipline, error wrapping, interface design, context propagation, race detector and vet gates. Load via coding-playbooks when editing .go files."
---

# Go Playbook

Go's simplicity is the feature: explicit errors, explicit concurrency,
small interfaces. The defects come from ignoring the explicitness —
dropped errors, leaked goroutines, context not propagated. Generic
method: `coding-debugging`, `coding-concurrency`, `coding-testing`.

## Mental model & invariants

- Goroutines are cheap, not free, and not managed: every goroutine you
  start needs a known exit condition. "It will finish eventually" is
  how leaks and wedged shutdowns happen.
- Channels synchronize; they are not queues by default. Unbuffered =
  rendezvous; buffered = bounded queue with a size you must justify.
  Closing is the sender's job, exactly once; receiving from a closed
  channel yields zero values forever — check the `ok` form.
- Errors are values, returned, wrapped with context (`%w`), and
  inspected with `errors.Is`/`As`. Panic is for programmer errors and
  unrecoverable invariants, recovered only at boundaries you control.
- `context.Context` carries cancellation, deadlines, and request-scoped
  values across API boundaries. First parameter, never stored in a
  struct, never `context.Background()` deep in a call chain that had a
  real context available.
- Interfaces are satisfied implicitly and should be small and defined
  by the consumer. Accept interfaces, return concrete types. A big
  interface with one implementation is a mock-shaped design smell.
- Zero values should be useful (`sync.Mutex`, `bytes.Buffer`,
  `http.Server` fields). Design types so the zero value works or fails
  loudly, never silently misbehaves.
- The race detector is part of correctness, not an optional extra.
  Code that has never run under `-race` with concurrent tests is
  unproven, however careful it looks.
- `defer` runs at function exit, LIFO, with arguments evaluated
  immediately. It is for cleanup pairing, not control flow; defer in a
  loop accumulates until the function returns.

## Codebase recon checklist

- [ ] `go.mod`: Go version, module path, replace directives, major
      dependencies. `go version` in use vs `go` directive vs CI.
- [ ] Layout: `cmd/`, `internal/`, `pkg/` conventions; where `main`
      lives and how config/flags/env are read.
- [ ] Error conventions: wrapping style, sentinel errors, typed errors,
      logging (`slog`/`zap`/`logrus`/stdlib `log`).
- [ ] Concurrency shape: worker pools, errgroup usage, channel
      ownership patterns, context propagation discipline.
- [ ] Lint: `golangci-lint` config (which linters enabled — errcheck,
      govet, staticcheck, revive?) or plain `go vet`.
- [ ] Tests: table-driven style, `testify` or stdlib asserts, build
      tags for integration tests, race detector in CI?
- [ ] Generated code: protobuf, mocks (`mockgen`), sqlc/ent — find the
      generator directives (`//go:generate`) before editing outputs.
- [ ] Build: `Makefile`/Taskfile targets, `CGO_ENABLED`, cross-compile
      targets, embedded files (`//go:embed`).

## Common defect classes (symptom → likely cause → check)

| Symptom | Likely cause | Check |
|---|---|---|
| Goroutine count grows unbounded | Goroutine blocked on channel send/recv nobody services; missing context exit | `pprof` goroutine profile; every `go` statement needs an exit path |
| Deadlock: all goroutines asleep | Unbuffered channel send with no receiver; lock ordering; `WaitGroup` count mismatch | Runtime stack dump (SIGQUIT); audit send/recv pairing |
| Data race under load only | Shared map/slice accessed concurrently; loop variable capture (pre-1.22 semantics in old code) | `go test -race`; maps need mutex or `sync.Map` with justification |
| `nil` pointer panic on interface | Typed nil in interface (`var e *MyError = nil; return e` as error) | Return untyped `nil`; check interface nil comparisons |
| Error context lost, root cause unknown | `%v` instead of `%w`, or error replaced by `fmt.Errorf` without wrap | Grep `fmt.Errorf` without `%w`; `errors.Is/As` must work |
| Request hangs past client disconnect | Context not propagated to DB/HTTP calls; ignoring `ctx.Done()` | Thread ctx through every blocking call; set timeouts |
| Memory retention via slice | Subslice keeps huge backing array alive | `slices.Clone` the kept part; check `append` aliasing surprises |
| Append modifies caller's slice | Shared backing array with spare capacity | Copy at API boundaries; full slice expression `s[:n:n]` |
| Map iteration order flakiness in tests/output | Randomized iteration assumed stable | Sort keys before output/compare; never assert on map order |
| Timer/ticker leaks, CPU spin | `time.Tick` in loop, ticker never stopped, `select` with ready default busy-loop | `NewTicker` + `Stop`; blocking select without default |
| HTTP handler leaks connections | Response body not closed/drained; no client timeout | `defer resp.Body.Close()` + drain; `http.Client{Timeout: ...}` |
| Shutdown hangs | Server `Close` vs `Shutdown` confusion; goroutines ignoring ctx | Graceful: stop accepting, drain with deadline, then force |
| Integer/time unit bugs | `time.Duration` vs raw int seconds; overflow on 32-bit | Type durations explicitly; `time.Second` multipliers visible |
| Deferred call in loop exhausts FDs | `defer f.Close()` inside loop body | Extract loop body to function or close explicitly |

## Debugging workflow (Go-specific)

1. Reproduce as a test: `go test ./pkg/... -run TestName -count=1 -v`.
   `-count=1` defeats the test cache — cached passes hide regressions.
2. Race suspicion → `go test -race ./...` on the package, with a test
   that actually exercises concurrency. No concurrent test, no signal.
3. Hang → send SIGQUIT to the process for a full goroutine dump, or
   `curl localhost:6060/debug/pprof/goroutine?debug=2` if pprof is
   exposed. Read what each goroutine waits on; the cycle is the bug.
4. Delve (`dlv test`, `dlv debug`) for state inspection; `fmt.Printf`
   with `%+v`/`%#v` for structured values at boundaries. Remove debug
   prints before commit; use `slog` at debug level if it should stay.
5. Minimize: extract the failing logic into a table test case with
   literal inputs. If it passes isolated, the bug is in wiring —
   context, config, or shared state.
6. Bisect: `git bisect run go test ./pkg/ -run TestName -count=1`.
   Dependency bumps in `go.mod`/`go.sum` are suspect commits too.
7. Flaky test: run `-count=20` (and `-race`) to measure flake rate
   before fixing; a fix without a before-rate is unverifiable.
   Common causes: real time sleeps, map order, port collisions,
   shared global state between tests (`t.Parallel` interactions).
8. Performance mystery: `go test -bench . -benchmem`, CPU profile via
   `-cpuprofile`, compare with `benchstat` across runs — single-run
   benchmark deltas under ~5% are noise.

## Refactor strategies & safety nets

- Rename/move: `gopls` rename, `gorename`, or compiler-guided manual
  edits. Exported renames are API breaks; check `internal/` boundaries
  before widening visibility to make a move compile.
- Extract interface only when a second implementation or a test double
  is real. Define it in the consuming package, as small as the
  consumer's actual use. Delete interfaces with one impl and no test use.
- Replace channel-as-queue with mutex+slice when no synchronization
  semantics are needed; replace mutex-shared-state with an owning
  goroutine + channels when state transitions get complex. Both
  directions are legitimate; complexity decides.
- Error-type refactor: sentinels for `errors.Is` checks callers
  branch on; typed errors for data callers extract; plain wrapped
  errors otherwise. Do not export error types nobody inspects.
- Generics where they remove real duplication (containers, transforms);
  not to make concrete code abstract. If type parameters need
  constraints gymnastics, the abstraction is wrong.
- Context threading refactor: add `ctx` as first param through the
  call chain in one mechanical pass; do not store it in structs to
  avoid signature changes — that hides cancellation from reviewers.
- Safety nets: `go build ./...` + `go vet ./...` + tests after each
  mechanical step; `gofmt`/`goimports` always. One refactor kind per
  commit; behavior changes separate.
- Dependency changes: `go mod tidy` diff reviewed; new dependency
  justified against stdlib (Go's stdlib covers more than habit assumes).

## Test strategy

- Table-driven tests as the default shape: name, inputs, want, wantErr.
  Subtests with `t.Run` so failures identify the case. `t.Helper()` in
  assertion helpers so line numbers point at the test.
- `t.Parallel()` where tests are independent — and then actually run
  with `-race` and `-shuffle=on` to prove independence.
- Fuzzing (`go test -fuzz`) for parsers, decoders, protocol handlers;
  seed corpus from real inputs, commit minimized crashers as testdata.
- Property-style checks via `testing/quick` or rapid for codecs and
  invariants (round-trip, idempotence).
- HTTP handlers: `httptest` recorder/server; integration tests behind
  build tags or `testing.Short()` skips, with testcontainers or real
  services where dialect behavior matters.
- Mocks: generated (`mockgen`) or hand-written fakes implementing the
  consumer's small interface. Prefer fakes with behavior over mocks
  asserting call counts.
- Golden files for large structured output, updated via explicit
  `-update` flag and reviewed as diffs.
- Benchmarks for hot paths with `-benchmem`; allocations/op is often
  the regression that matters before CPU does.

## Performance pitfalls & measurement

- Profile: `pprof` CPU/heap/goroutine/block/mutex profiles on a
  realistic workload; `go tool pprof -top`, flame graphs. Block and
  mutex profiles find contention CPU profiles hide.
- Allocations: interface boxing in hot paths, `fmt.Sprintf` where
  `strconv`/builder fits, slice growth without capacity hints,
  string↔[]byte conversions. `-benchmem` and escape analysis
  (`go build -gcflags=-m`) locate them.
- GC pressure: pointer-heavy structures, huge heaps of small objects;
  `GOGC`/`GOMEMLIMIT` tuning is a deployment decision with measured
  tradeoffs, not a code fix.
- Concurrency overhead: goroutine per tiny item, channel ping-pong
  where a mutex suffices, lock contention on a global. Batch work,
  shard state, or use `sync.Pool` for reusable buffers (measure —
  Pool can hurt).
- I/O: missing connection pooling limits, no `MaxIdleConns` tuning,
  reading whole bodies into memory vs streaming, N+1 queries behind
  a loop.
- JSON: `encoding/json` reflection cost on hot paths; codegen
  (easyjson/ffjson) or streaming decoder only after profiling says so.
- Report: Go version, `GOMAXPROCS`, workload, benchstat comparison,
  allocs/op. Single benchmark runs prove nothing.

## Concurrency & error-handling idioms

- `errgroup` for fan-out with first-error cancellation; bounded
  parallelism via semaphore channel or `errgroup.SetLimit`. Unbounded
  goroutine fan-out against a downstream is a self-DoS.
- Every blocking operation takes context and respects it: DB queries
  (`QueryContext`), HTTP (`NewRequestWithContext`), channel ops in
  `select` with `ctx.Done()`.
- Worker pool pattern: fixed workers, jobs channel closed by producer,
  results collected, `WaitGroup` or errgroup for completion, context
  for abandonment. Decide what happens to in-flight jobs on shutdown.
- Mutex discipline: embed or name the guarded fields, hold briefly,
  never call out to unknown code (callbacks, interface methods) while
  holding. `RWMutex` only when reads dominate and are measured.
- Atomics for counters/flags (`sync/atomic` typed API); anything more
  complex wants a mutex or ownership. Lock-free cleverness needs a
  benchmark and a race-detector run to justify itself.
- Errors: wrap with operation context (`fmt.Errorf("load config: %w",
  err)`), check every error return (errcheck), handle or explicitly
  document ignoring (`_ =` with reason). Log or return, not both —
  double-logging destroys signal.
- Panic/recover at goroutine boundaries you spawn for request handling;
  a panic in a spawned goroutine crashes the process unless recovered.
  Recover, log with stack, convert to error/metric.
- Retries: idempotent ops only, backoff+jitter, context-aware sleep,
  classify retryable errors explicitly.

## Design decisions that recur

| Decision | Default | Deviate when |
|---|---|---|
| Pointer vs value receiver | Pointer if mutating or large; value if small immutable | Consistency within a type beats per-method optimization |
| Interface vs concrete parameter | Concrete until a second impl/test double exists | Consumer-side small interface at real seams |
| Channel vs mutex for shared state | Mutex for state, channel for handoff/coordination | Ownership transfer or pipeline shape favors channels |
| Sentinel vs typed vs wrapped error | Wrapped plain errors; sentinel/typed only if callers branch | API boundaries where clients must classify |
| `context` value vs explicit parameter | Explicit parameter | Request-scoped cross-cutting data (trace id, auth) only |
| Generics vs interface{} vs codegen | Concrete; generics for container/transform duplication | Reflection-heavy designs: rethink first |
| Package-level state vs struct instance | Struct instance, injected | Truly global registries with sync discipline |
| `init()` vs explicit setup | Explicit setup in main | Driver registration patterns only |
| Stdlib vs dependency | Stdlib first | Dependency removes real complexity with maintenance signals |
| Table test vs individual tests | Table for input/output families | Distinct scenarios with distinct setup |

- Package naming: short, no stutter (`http.Server`, not
  `http.HTTPServer`); package boundaries follow dependency direction,
  `internal/` for non-public code.
- Exported surface is a compatibility commitment once others import
  the module; unexport aggressively, export on demand.

- `errors.Join` for aggregating independent failures; check with
  `errors.Is` as usual.
- Prefer `slog` structured logging with context; log at the
  boundary that decides the outcome, once.
- Benchmarks need `-count` repetition and benchstat; allocation
  regressions show in `-benchmem` before CPU moves.

## Worked scenario: "goroutines grow until OOM in production"

1. Capture goroutine profile (`pprof`) before restart; group by stack
   to find the accumulating wait point.
2. Identify the spawn site and its exit condition; usual causes:
   blocked send on abandoned channel, missing context cancellation,
   consumer died on error without draining producers.
3. Reproduce with a test that triggers the abandonment path
   (client disconnect, downstream error) and assert goroutine count
   returns to baseline (`goleak` in tests).
4. Fix exit paths: select on `ctx.Done()` at every blocking op,
   close channels by owner, bound worker pools.
5. Guard: `goleak` in the package's tests, goroutine-count metric
   with alert threshold in production.

## Version and ecosystem notes

- Go version in `go.mod` gates language features and loop-variable
  semantics (1.22+); CI and developers on the same toolchain line.
- `go.mod` toolchain directive can auto-download newer toolchains;
  pin deliberately in restricted environments.
- Major-version module paths (`/v2`) for breaking library changes;
  `go get -u` updates reviewed with `go mod tidy` diffs.

## Review checklist

- [ ] Every `go` statement: exit condition, context, error reporting?
- [ ] Errors checked, wrapped with `%w`, not logged-and-returned?
- [ ] Context propagated, timeouts on external calls, no stored ctx?
- [ ] Channels: owner closes once, buffer size justified, ok-form reads?
- [ ] Shared state: mutex/atomic/ownership clear, race-tested?
- [ ] Deferred cleanup in loops; response bodies closed and drained?
- [ ] Exported API additions minimal; interfaces small and consumer-side?
- [ ] Tests table-driven, `-count=1` clean, no sleeps for synchronization?
- [ ] `go.mod` changes reviewed; new deps justified vs stdlib?

## Verification gates (exact commands)

```bash
gofmt -l .                       # must print nothing
go vet ./...
go build ./...
go test ./... -count=1
go test -race ./...              # at least the touched packages
golangci-lint run                # if the repo configures it
# when benchmarks/perf are the point:
go test ./pkg/ -bench . -benchmem -count=6 | tee new.txt
benchstat old.txt new.txt
```

Report Go version, gates run, race coverage, and skipped integration
tests (tags/services) as unverified with reasons.
