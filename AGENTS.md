# Alphacode project instructions

## Build and verification

This repository is one Cargo package, `alphacode`, with its manifest at the repository root and library entry at `src/lib.rs`. Directories named `src/alphacode_*` are modules, not packages; do not pass them to `cargo -p`.

Run the relevant checks with:

```text
cargo fmt --all -- --check
cargo check --workspace
cargo check --workspace --tests
cargo test --lib
cargo clippy --lib -- -D warnings
```

### Do not rebuild the world to check warnings

`RUSTFLAGS` is part of Cargo's fingerprint. If you run
`RUSTFLAGS="-D warnings" cargo clippy …` in the normal target directory, Cargo
recompiles the entire dependency graph and this crate, and the next ordinary
`cargo check` recompiles it *again* on the way back. On this tree that is
minutes in each direction, and it is the single most common way to turn a
fifteen-second check into a ten-minute one.

Run the strict gates in their own target directory instead:

```text
make check-strict      # cargo check --workspace --tests with -D warnings
make clippy-strict     # CI's exact clippy invocation
make test-one FILTER=the_test_name    # filtered run, no relink per check
make test-fast         # cargo nextest when installed, else the plain harness
```

These keep strict and dev artifacts warm independently, so both stay fast.

The lib test binary is ~150 MB and links on every source change. Iterating by
name (`make test-one FILTER=…`) reuses it; running the whole suite to check one
function pays the full link cost for nothing. Reserve the full suite for the
final gate.

On Windows, build outside OneDrive. Keep `CARGO_TARGET_DIR` at `C:\Users\or0to\AppData\Local\Temp\alphacode-target`. Load the VS 2022 MSVC environment in the same PowerShell process before building:

```powershell
$vc = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
cmd /c "`"$vc`" >nul 2>&1 && set" | ForEach-Object {
  if ($_ -match '^([^=]+)=(.*)$') {
    [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process')
  }
}
$env:CARGO_TARGET_DIR = "C:\Users\or0to\AppData\Local\Temp\alphacode-target"
```

When working in a shared checkout, inspect diffs before reverting or stashing; preserve other in-flight changes.

## Change and performance workflow

- Read the complete code path touched by a change, including its callers, shared
  state, error paths, and existing helpers, before adding an abstraction,
  dependency, cache, or parallel work. Prefer the smallest change that satisfies
  the actual requirement. Keep validation, security checks, accessibility, and
  recovery behavior even when simplifying code.
- For performance work, state the suspected bottleneck and the user-visible
  effect first. Reproduce it with a repeatable workload, profile or measure the
  relevant path, and record the baseline before changing code. Compare the same
  workload and conditions after the change; include correctness checks and
  median plus tail latency where latency matters. Do not infer a speedup from
  code size or an unrelated benchmark.
- For fixes involving branching, loops, parsing, persistence, money, security,
  concurrency, or external side effects, add a focused regression test for the
  failure mode and relevant boundary cases. Keep expected behavior explicit;
  successful compilation alone does not establish correctness.
- Review the surrounding flow, not just the changed lines. Check callers and
  consumers, malformed and partial inputs, cancellation and retry behavior,
  resource ownership, concurrency, and realistic load where relevant. Report
  findings with the observed behavior, failure consequence, evidence, and a
  concrete fix. Label unverified concerns as hypotheses.
- Before finishing, summarize the behavior changed, why the approach fits the
  existing design, checks run, and material risks or checks that remain. Keep
  benchmark claims scoped to the workload, machine, build, and configuration
  actually measured.

## Working on large projects (workflow and mindset)

This repository has ~1,600 Rust files and a 150 MB test binary. Accuracy and
speed come from narrowing the search before touching code, not from typing fast.

1. **Map before you edit.** Find the entry point, callers, shared state and
   existing helpers first. Send several searches at once (symbol names, string
   literals, file paths, error messages). Read the whole call path around a
   suspected defect, not only the line that looks wrong.
2. **Pick the smallest real fix.** Reuse existing helpers and modules. Do not
   add a new abstraction, dependency or cache until the actual requirement and
   bottleneck are proven. Preserve validation, scope checks, error recovery and
   accessibility when simplifying.
3. **Confirm the failure in source.** A bug report or doc claim is a lead, not a
   fact: verify the current code still has the defect. The jcode and bug-bounty
   audit docs list concrete defects; check each location before acting.
4. **Fix causes, not symptoms.** Never weaken an assertion, skip a test or hide
   an error to make a check pass. When a test fails, decide whether the test or
   the production behavior is wrong, and write down which one and why.
5. **Batch work.** Make independent searches, reads and edits in one round
   trip. Keep changes focused; inspect `git diff` before reverting or stashing
   so other in-flight edits survive.
6. **Regression tests for behavioral fixes.** For branching, parsing,
   persistence, security, concurrency and external side effects, add a focused
   test for the exact failure and its boundary cases in the same change.
7. **Verify cheaply, then once fully.** Run the narrowest check that covers the
   change first (`make test-one FILTER=...`). Use `make check-strict` /
   `make clippy-strict` for strict gates so the normal target stays warm. Run
   the full suite only as the final gate. If the user says not to run checks,
   say clearly what stayed unverified.
8. **Measure performance.** State the suspected bottleneck and user-visible
   effect, record a baseline on a repeatable workload, change one thing, and
   compare the same workload (median and tail latency where latency matters).
   Never claim a speedup without a measurement; label unmeasured ideas as
   hypotheses.
9. **Finish with evidence.** Report what changed, why it fits the design, what
   checks ran, and what remains unverified or risky. Do not claim observed
   behavior you did not observe.

## TUI regression checks

- Keep Windows console reads independent of rendering and daemon work. Preserve the bounded event queue and event order. Never make ordinary typing wait for another key or a paste timer.
- Measure input latency from the console reader through the frame flush so the result includes time waiting in the app's queue. Exercise Windows Terminal while idle, after selecting a model, and during streaming. Check tail latency as well as the median.
- When changing visible TUI wording, update the buffer-level assertions in the same change and run the affected render tests. Verify CI on the exact tagged revision before publishing.

## Security and challenge work

Use security tools only within the target and actions authorized by the user, challenge, or program scope. Read supplied challenge files and scope first, keep testing within that boundary, avoid unrelated data, and report evidence and limitations accurately.

Alphacode includes native recon tools: `subfinder`, `httpx`, `waybackurls`, `gau`, `katana`, `ffuf`, and `dnsx`. They invoke separately installed binaries. Typical Go installs:

```text
go install github.com/projectdiscovery/subfinder/v2/cmd/subfinder@latest
go install github.com/projectdiscovery/httpx/cmd/httpx@latest
go install github.com/tomnomnom/waybackurls@latest
go install github.com/lc/gau/v2/cmd/gau@latest
go install github.com/projectdiscovery/katana/cmd/katana@latest
go install github.com/ffuf/ffuf/v2@latest
go install github.com/projectdiscovery/dnsx/cmd/dnsx@latest
```

Use `read`, `write`, and `bash` for authorized file and code analysis; `webfetch`, `websearch`, `httpflow`, and `jwt` for permitted network or token analysis; and `memory`, `alphagrep`, and `session_search` for reusable findings. For complex analysis, automate repeatable steps and preserve concise evidence and notes.

Built-in security workflows cover reconnaissance, web and API testing, authentication and authorization checks, injection, configuration review, business logic, binary analysis, verification, reporting, and recovery. Choose focused tools, validate findings, and avoid presenting unverified hypotheses as confirmed issues.
