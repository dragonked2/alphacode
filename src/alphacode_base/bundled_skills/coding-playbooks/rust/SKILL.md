---
name: coding-rust
description: "Rust decision playbook: ownership and borrowing choices, error-type design, async/tokio pitfalls, unsafe review, and cargo verification gates. Load via coding-playbooks when editing .rs files or a Cargo workspace."
---

# Rust Playbook

Decisions, not syntax. Assumes you can write Rust; this is about choosing
the shape that does not fight the borrow checker, the runtime, or the
next maintainer. Generic method lives in `coding-debugging`,
`coding-refactoring`, `coding-testing`; this file adds what is Rust-specific.

## Mental model & invariants

- Ownership is a resource protocol: every value has one owner, drops are
  deterministic, and `Drop` is where cleanup, flushing, and lock release
  happen. If cleanup must happen on an error path, it belongs in a guard
  type, not in a `match` arm you hope runs.
- Borrowing is compile-time aliasing control: many `&T` XOR one `&mut T`.
  When the checker rejects a design, the design usually has two writers
  or a use-after-move in disguise. Restructure (split borrows, indices,
  take/replace) before reaching for `RefCell`/`Rc`/`clone()`.
- `Send`/`Sync` are part of the API contract. A type that stops being
  `Send` because a field changed is a breaking change for every
  `tokio::spawn` caller, and the error surfaces far from the cause.
- Errors are values with types. The error type you expose decides what
  callers can match on, retry on, or must string-parse. Design it as
  deliberately as the success type.
- Panics are for violated invariants, not for expected failures. A panic
  in a library, a spawned task, or across FFI is a crash or a silently
  dead task; `Result` is the default, `expect` needs a proof in the message.
- Zero-cost abstractions are zero-cost only after monomorphization and
  inlining; generics trade compile time and binary size, trait objects
  trade a vtable and lose `Sized` conveniences. Choose per boundary:
  generics inside a crate, `dyn` at plugin/heterogeneous-collection edges.
- `unsafe` moves a proof obligation from compiler to you. Every `unsafe`
  block needs the invariant it relies on stated in a comment, and the
  safe wrapper around it must make the invariant unbreakable.

## Codebase recon checklist

- [ ] `Cargo.toml`: edition, `rust-version` (MSRV), workspace vs single
      package, features and default features, `[profile.*]` overrides.
- [ ] `rust-toolchain.toml` pin? `rustc --version` actually in use?
- [ ] Error stack: `thiserror`, `anyhow`, `eyre`, hand-rolled? Where is
      the boundary between typed library errors and context-rich app errors?
- [ ] Async runtime: tokio (which features/flavor), async-std, smol, none?
      Blocking code inside async is the top defect class; find the runtime
      before writing any `async fn`.
- [ ] Lint posture: `#![deny(...)]` in lib.rs? clippy config
      (`clippy.toml`, workspace lints)? `cargo clippy` clean or noisy?
- [ ] Test layout: unit tests in-module, `tests/` integration, doc-tests,
      benches (`criterion`?), fuzz targets (`fuzz/`)?
- [ ] `unsafe` inventory: `grep -rn "unsafe" src/ | wc -l` and where it
      concentrates. New unsafe needs a reason the safe version failed.
- [ ] Build graph cost: `cargo tree -d` for duplicate major versions;
      a second copy of a types crate (`http`, `serde` derive mismatch)
      causes "expected X, found X" errors.
- [ ] CI gates: exact commands in workflow files, not the README.

## Common defect classes (symptom → likely cause → check)

| Symptom | Likely cause | Check |
|---|---|---|
| "cannot borrow as mutable because also borrowed as immutable" in a loop | Holding a reference into a collection while mutating it | Restructure: collect keys first, use indices, `split_at_mut`, or entry API |
| `future is not Send` at `tokio::spawn` | `Rc`, `RefCell`, raw pointer, or a lock guard held across `.await` in the future | `cargo check` error names the type; find which `.await` the guard spans |
| Deadlock only under load | `std::sync::Mutex` guard held across `.await`, or lock ordering inversion | Grep guards near awaits; use `tokio::sync::Mutex` only if truly held across await, else scope the guard |
| Task silently stops, no error | Spawned task panicked; `JoinHandle` dropped/ignored | Await or log the handle; add panic hook / `task::spawn` wrapper that reports |
| Stack overflow on recursive async fn or deep enum | Future size / recursive type without indirection | `Box::pin` the recursion; check `clippy::large_futures`, box large enum variants |
| "expected struct X, found struct X" | Two versions of the same crate in the graph | `cargo tree -d`, `cargo tree -i <crate>` |
| Integer overflow panic in debug, wrap in release | Arithmetic on untrusted sizes/counts | `checked_*`/`saturating_*` at parse boundaries; fuzz the parser |
| Slow compile, huge binary | Over-generic public API, many codegen units in dev, derive-heavy crates | `cargo build --timings`; consider `dyn` at edges, `debug = 0/1` in dev profile |
| `unwrap` panic in production path | `Option` from env/config/parse treated as invariant | Audit `unwrap`/`expect` outside tests: `grep -rn "unwrap()" src/` |
| Data race reported by Miri/TSan in unsafe code | Aliasing `&mut` created from raw pointers, interior mutation through `&T` without `UnsafeCell` | Miri on the module; shrink unsafe surface, document invariants |
| Channel consumer never ends | Sender cloned into the consumer's own task/struct | Count `Sender` clones; drop the original after spawning producers |
| Cancellation leaves partial writes | `select!` branch dropped mid-operation; future not cancellation-safe | Check each awaited op for cancel-safety; use guard/`Drop` cleanup or two-phase commit |

## Debugging workflow (Rust-specific)

1. Reproduce as a failing test first: `cargo test <name> -- --exact
   --nocapture`. A reproduction that only exists as a manual run will
   regress silently.
2. Read the full compiler error, including notes and "help:" lines —
   rustc suggestions are right more often than pride admits. For trait
   errors, find the *first* unsatisfied bound; the rest cascade.
3. `RUST_BACKTRACE=1` (or `full`) for panics; `RUST_LOG=debug` with
   `tracing`/`env_logger` if the crate instruments. No logs? Add
   `dbg!` at the boundary, remove before commit.
4. Minimize: extract the failing function into a test with literal inputs.
   Borrow/lifetime errors shrink dramatically in isolation; if it compiles
   alone, the problem is the caller's types, not the function.
5. Bisect with `git bisect run cargo test <name>` when a regression has
   no obvious culprit commit. Pin the toolchain during bisection —
   a rustc upgrade mid-bisect invalidates results.
6. Instrument concurrency bugs, don't stare: log lock acquisition order,
   task spawn/abort points, channel send/recv counts. For hangs, capture
   `tokio-console` or thread backtraces (`gdb -p <pid> -batch -ex "thread
   apply all bt"`) before killing the process.
7. Undefined behavior suspicion → `cargo miri test <name>` on the module
   (nightly). AddressSanitizer via `-Zsanitizer=address` for FFI edges.
8. Heisenbug that vanishes in debug: suspect overflow semantics, timing
   (race), or optimization-exposed UB. Reproduce in `--release` with
   debug assertions on: `RUSTFLAGS="-C debug-assertions=on"`.

## Refactor strategies & safety nets

- Rename/move: rust-analyzer rename or `cargo` + compiler-guided fixes.
  The compiler is the safety net — make the change, then chase errors
  top-down; never hand-edit 40 call sites from memory.
- Extract function: if extraction needs 6+ parameters, the code wants a
  struct (context/config) or a method on an existing type. Parameter
  soup is a design signal, not a formatting problem.
- Replace `clone()`-to-satisfy-borrower with restructuring first; keep
  the clone only when profiling says it is cold or ownership genuinely
  forks. Mark deliberate clones with a comment when non-obvious.
- Enum-ify state machines: boolean flag clusters (`is_open`, `is_closed`,
  `has_error`) become one enum; `match` exhaustiveness then finds every
  site that must handle a new state. This is the highest-leverage Rust
  refactor.
- Newtype wrappers for IDs, units, and validated strings: parse once at
  the boundary (`TryFrom`), then the type carries the proof. Refactor
  `String`/`u64` parameters that keep getting swapped.
- Trait extraction: extract a trait when you need a second impl or a
  test double — not speculatively. One-impl traits with one caller are
  indirection without payoff; prefer a plain struct + functions.
- Feature-flag surgery: `cargo check --all-features` and
  `--no-default-features` after touching `#[cfg]`; feature unification
  in workspaces hides broken feature combinations until a consumer
  builds alone. Test the crate standalone: `cargo check -p <crate>`.
- Safety net order: green suite → mechanical change → `cargo check
  --all-targets` → clippy → tests → fmt. Commit mechanical and
  behavioral changes separately.

## Test strategy

- Unit tests in-module for private logic; `tests/` for public API only.
  If an integration test needs internals, the API is missing something
  or the test belongs in-module.
- Doc-tests are API documentation that cannot rot; every public function
  with non-obvious usage gets one. `cargo test --doc`.
- Property tests (`proptest`) for parsers, serializers, codecs,
  state machines: round-trip, idempotence, and invariant properties
  catch what example tests miss. Shrink failures into regression cases.
- Fuzz (`cargo fuzz`) anything parsing untrusted bytes; a parser without
  a fuzz target or property test is unfinished. Corpus seeds from real
  inputs, minimize crashes into unit tests.
- Async tests: `#[tokio::test]` with `start_paused = true` for
  time-dependent logic — virtual time kills sleep-based flakiness.
  Never `sleep` real seconds in a test to "let the task run"; await a
  channel/oneshot signal instead.
- Snapshot tests (`insta`) for large structured output (ASTs, rendered
  text, error messages); review snapshot diffs like code, never blind
  `cargo insta accept`.
- Mock at trait boundaries you own; mocking a third-party type means
  wrapping it first. Prefer a fake in-memory impl over a mock framework
  when behavior matters more than call verification.
- Compile-fail tests (`trybuild`) when the API's value is rejecting bad
  usage at compile time (typestate, builders). Keep them few; they are
  brittle across rustc versions.

## Performance pitfalls & measurement

- Measure release builds only; debug numbers are fiction. `cargo bench`
  (criterion) for micro, `perf record`/`cargo flamegraph` for real
  workloads, `dhat`/heaptrack for allocation counts.
- Allocation hot spots: `format!` in loops, `to_string()`/`to_owned()`
  on borrowed data, `collect()` into intermediate `Vec`s, `clone()` of
  large structs per iteration. Borrow (`&str`, `Cow`, slices) in hot
  paths; reuse buffers with `clear()` + refill.
- Hashing: default SipHash is DoS-resistant and slow; internal maps with
  trusted keys can use `FxHashMap`/`AHashMap`. Never swap the hasher on
  attacker-controlled keys without thinking about hash-flooding.
- Iterator chains compile to loops; the cost is usually in closures that
  capture by clone or in `collect` boundaries. Check with a profiler
  before rewriting idiomatic iterators into manual loops.
- Lock contention: `Mutex` around a whole request handler, `RwLock`
  writer starvation, atomic cache-line ping-pong. Shard, use
  `ArcSwap`/read-mostly structures, or move state into a owning task
  with a channel.
- Async overhead traps: spawning a task per tiny unit of work, blocking
  syscalls/`std::fs` on runtime threads (use `spawn_blocking` or async
  fs), unbounded channels as accidental memory queues.
- Binary size/startup: `strip`, `lto = "thin"`, `codegen-units = 1` for
  release; measure before/after — LTO can also slow builds 5x for 3%.
- Report perf claims with workload, build profile, machine, and
  median+p95; a single criterion run on a loaded laptop is an anecdote.

## Concurrency & error-handling idioms

- Prefer message passing (channels, owning task) for state with a clear
  owner; prefer `Arc<Mutex<T>>` for small shared state with short
  critical sections; prefer atomics for counters/flags only.
- Never hold a `std` lock guard across `.await`. Scope it, drop it, or
  restructure so the await happens outside. Clippy's
  `await_holding_lock` exists because this deadlocks in production.
- Bounded channels by default; unbounded is a memory-leak decision that
  needs justification and a consumer guaranteed faster than producers.
- Cancellation: every long-running task needs a shutdown path
  (`CancellationToken`, channel close, `select!` on a shutdown future).
  Dropping a `JoinHandle` detaches, it does not cancel.
- Timeouts on every external await: `tokio::time::timeout` around
  network/IO; an await without a timeout is an unbounded wait.
- Errors: `thiserror` enums in libraries (matchable, documented
  variants), `anyhow`/`eyre` with `.context()` in binaries. `?` with
  `#[from]` conversions; never `map_err(|e| e.to_string())` in library
  code — it destroys the source chain.
- Retry only idempotent operations, with backoff + jitter + a cap, and
  classify errors retryable vs terminal in the error type, not at each
  call site.
- `panic!` policy: invariant violations and programmer errors only.
  In services, catch panics at task boundaries (`JoinHandle` result,
  `catch_unwind` at FFI) so one bad request cannot kill the process.

## Design decisions that recur

| Decision | Default | Deviate when |
|---|---|---|
| `String` vs `&str` parameter | `&str` / `impl AsRef<str>` at edges | You store it — then take `String`/`Cow` explicitly |
| `Vec<T>` vs `&[T]` parameter | `&[T]` | You consume/resize it — take `Vec<T>` |
| `Option<T>` vs sentinel/default | `Option<T>` | A documented default is genuinely always correct |
| Enum vs trait object for variants | Enum (closed set) | Variants come from downstream/plugin crates |
| Generics vs `dyn Trait` | Generics in-crate | Heterogeneous collection or binary-size/compile-time pressure |
| `Arc<Mutex<T>>` vs channel-owning task | Mutex for small state | State transitions complex or contention measured |
| `thiserror` vs `anyhow` | thiserror in libs, anyhow in bins | Single-binary crate: anyhow throughout is fine |
| Builder vs struct literal + `Default` | Struct + `..Default::default()` | Required fields must be enforced / validation on build |
| `#[non_exhaustive]` on public enums/structs | Yes for evolving APIs | Exhaustive matching is the API's value (state machines) |
| New dependency vs hand-roll | Hand-roll under ~100 lines | Crypto, parsing formats, time — never hand-roll |

- Feature flags: additive only; enabling a feature must never remove
  API or change behavior of existing items. Test the feature matrix
  that consumers actually use, not just all/none.
- Public API surface audit before release: `cargo public-api` or
  rustdoc review; every `pub` item is a semver commitment.
- MSRV policy stated and CI-tested; raising MSRV is a minor-version
  event at minimum, announced in the changelog.

## Worked scenario: "service hangs under load, fine in tests"

1. Capture first: thread backtraces / tokio task dump before restart.
   Look for tasks parked on a lock or channel, not on I/O.
2. Grep the hot path for lock guards spanning `.await` and for
   `std::sync::Mutex` in async code; check `await_holding_lock` lint.
3. Reproduce with a load test at production concurrency; single-client
   tests cannot create the contention schedule.
4. Fix by scoping the guard (clone the needed data out, drop guard,
   then await) or moving state into an owning task; re-run load test
   and compare p99, not just "no hang".
5. Regression guard: enable the clippy lint in CI and add a
   concurrency test with enough tasks to contend.

## Version and ecosystem notes

- Edition migrations (2021 → 2024) are mechanical via `cargo fix
  --edition`; do them as isolated commits with full test runs.
- `async fn` in traits is stable; `async-trait` crate remains for
  `dyn` compatibility — know which constraint forces it before
  adding the dependency.
- Pin toolchain in CI to the version developers use; clippy lints
  change between releases and turn CI red without code changes.

## Review checklist

- [ ] New `unwrap`/`expect`/`panic!` outside tests: justified invariant?
- [ ] New `unsafe`: invariant comment, minimal scope, safe wrapper sound?
- [ ] Lock guards across `.await`; `Send` bounds broken by new fields?
- [ ] Spawned tasks: handle awaited/logged, shutdown path, bounded queues?
- [ ] Error types: matchable where callers must react, context where humans read?
- [ ] Clones/allocations added in hot paths without measurement?
- [ ] Public API change: semver impact, `#[non_exhaustive]` where growth expected?
- [ ] Feature combinations still compile (`--all-features`, `--no-default-features`)?
- [ ] Tests: regression test for the bug, boundary cases, no real sleeps?
- [ ] MSRV respected: no std APIs newer than `rust-version`?

## Verification gates (exact commands)

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --doc --workspace
# when features were touched:
cargo check --workspace --all-features
cargo check --workspace --no-default-features
# when unsafe or FFI was touched (nightly):
cargo miri test <module_or_test>
# when performance was the point:
cargo bench --bench <name>   # compare against the recorded baseline
```

Report which gates ran, on which tree state, and which could not run
(toolchain, platform, time) — unverified is a finding, not a footnote.
