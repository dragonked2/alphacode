# Performance and stability pass — 2026-12-02 (v1.1.30)

Scope: the `bash` tool's exit-status reporting and the destructive-command gate,
both of which sit on the hot path of every tool call, plus an honest accounting
of what this pass did and did not measure.

This is a focused source/behaviour audit. It is **not** a whole-program profile,
a live-provider TPS benchmark, or a claim of a specific wall-clock multiplier.

## User-visible defects fixed

| Symptom | Root cause | Change | Evidence |
| --- | --- | --- | --- |
| `bash` blocked with "held for justification … concrete target" on routine cleanup | `paths::classify_target` graded **any** glob `Confirm` before checking whether its parent was inside the working directory, and `Confirm` with a concrete target is held by `gate`. | A glob whose parent is the working directory (or beneath it) is now graded like the concrete path beside it (routine, `Low`). Protected dirs and globs outside the cwd still escalate; `Catastrophic` is unchanged. | `false_positive_tests::a_glob_inside_the_working_directory_is_routine_cleanup`, `…_outside_the_working_directory_is_still_confirm` |
| Red `✖` / "Command exited with status 1" over a correct result (`grep` no-match, false `test`, `diff` with differences) | `CommandFailure::check` escalated **every** non-zero exit to a tool error, and `format_command_output`/`ui_tools` classified the literal `Exit code: 1` as a failure. | Exit 1 with an answer-only output is classified informational: it returns `Ok`, the output is preserved, and the transcript gets `Note: exit status 1 (informational, not an error)` (no `Exit code:` marker). A status-1 run containing a real error marker still raises. | `informational_exit_tests::*` |
| `find … \| head` "failed" under `pipefail` | `pipefail` propagates the upstream stage's SIGPIPE (141), which had no specific hint. | Exit 141 now carries an accurate SIGPIPE explanation. | `informational_exit_tests::sigpipe_gets_an_expected_outcome_hint` |

## Performance change (measured scope)

- `contains_failure_marker` previously did `text.to_ascii_lowercase()` then
  `contains` — copying the entire (potentially tens-of-KB) command output per
  look-up. It was called twice per non-zero exit once the informational check
  landed. It now scans the bytes in place with
  `contains_ascii_case_insensitive` (no allocation). This is a bounded, local
  allocation removal on the exit path, not a benchmarked multiplier.

## Existing optimizations confirmed present (not re-done)

Read-only tool calls already execute through a bounded parallel plan
(`agent::parallel_tools`). Session persistence already writes a deltas-only
journal append with in-memory byte accounting. The TUI already has an exact
full-frame prep cache, an incremental body-append path, a sampled
`content_fingerprint` cache key, memoized per-message line cache, and a
stale-while-revalidate git/todo cache. Release profile already uses `opt-level
3`, thin LTO, and single-codegen-unit for hot crates.

## Limits

No live provider was called. No end-to-end TPS, frame-rate, or startup number is
claimed here. The `bash` changes affect behaviour (status classification), which
is verified by unit tests; the allocation removal is reasoned, not profiled.
Existing unrelated working-tree changes were left untouched.

## Verification

- `cargo test --lib` (compiled and run on this revision) — see the release notes
  for the exact pass counts.
- `cargo fmt --check` / `cargo clippy --lib` run as part of the release gate.