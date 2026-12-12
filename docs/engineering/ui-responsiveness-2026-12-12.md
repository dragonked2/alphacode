# UI responsiveness and interaction pass — 2026-12-12

This pass preserves the substantial provider/authentication and other changes
already present in the shared checkout. It addresses specific inspected hot
paths; it is not a completed audit of every screen or a claim that every
performance bottleneck has been removed.

## Changes

- GUI conversation search caches lowercase text per message while search is
  active. A streamed update normalizes only changed content. Removed messages
  are evicted, closing search clears the cache, and same-length corrections
  invalidate it. Stable match membership prevents repeated navigation effects.
- Search work and highlighting use a deferred query; nonmatching message
  bubbles keep their existing props. Search counters are announced politely.
  Escape restores the invoking control's focus and respects modal ownership.
- Transcript following observes content and viewport sizes and coalesces
  resize notifications per frame, replacing repeated immediate/timed scrolls.
  Upward wheel/keyboard intent interrupts an automatic jump. Short transcripts
  correctly settle at scroll position zero. Existing offscreen rendering and
  reading-width constraints follow the new content wrapper.
- GUI view navigation supports Left/Right, Home, and End with RTL direction.
  Enter/Space retain normal button activation.
- Terminal command history loads once per mount rather than on every input
  render. Output tokenization and newline counts are memoized by output text.
- TUI session filtering splits the normalized query once per candidate pass.
  Highlighting maps lowercase byte offsets to complete original graphemes,
  including expanding lowercase mappings, combining marks, joined emoji,
  contextual Greek lowercase, and overlapping matches.
- Fixed the existing KingoRouter test's compile-time recommended assertion to
  agree with the checkout's opt-in catalog policy; formatted its catalog export.

## Performance evidence

Local Node microbenchmark: 1,500 completed replies, approximately 12 MB of mixed
case text (12,542,400 bytes), 80 updates to a final streaming message, fixed `results` query. Warm
cache; compare the previous lowercase/filter/map loop with `ConversationSearch`.
Both return exactly 1,501 matching IDs on each iteration.

Reproduce with `node scripts/bench-gui-search.mjs` after installing the GUI
dependencies. Results vary with machine load; no timing threshold gates tests.

| Search work | Median | p95 |
| --- | ---: | ---: |
| Previous loop | 1.334 ms | 2.045 ms |
| Cached search | 0.146 ms | 0.349 ms |

These measurements cover JavaScript search work, not React commit, browser
paint, network latency, model inference, or Windows console-to-frame latency.
The cache trades additional lowercase-text memory for less repeated CPU work
while search is open.

## Verification

- GUI tests: 206 passed, 2 skipped; production TypeScript/Vite build passed.
- Browser: inspected compact workspace and terminal screens without console
  errors. An isolated temporary fixture using the real conversation/header
  components verified content growth, composer resizing, PageUp unpinning,
  retaining history position during growth, find results, Escape focus return,
  and End navigation to the last view. Fixture removed afterward.
- Rust formatting passed after fixing one existing catalog import ordering.
- `cargo clippy --lib -- -D warnings` passed.
- TUI session-picker tests: 22 passed, including new Unicode highlighting and
  query narrowing/expansion regressions.
- `cargo check --workspace` and `cargo check --workspace --tests` passed.
- Final `cargo test --lib` rebuild failed before test execution with LLVM's
  `no space on device` error. A separate release build was running concurrently.
  Removed only the failed test build's partial `.rcgu.o` files (about 150 MB),
  preserving the existing harness and other build outputs.
- Ran the retained test harness with four test threads for additional coverage.
  It recorded 5,545 test-result lines before its PowerShell host reported
  `System.OutOfMemoryException`; no harness process remained afterward. This
  earlier harness does not establish a clean final embedded-GUI artifact gate.
  Logs remain at `%TEMP%/alphacode-ui-full-tests.log` and
  `%TEMP%/alphacode-ui-existing-harness.log`.

### Failures outside the changed UI paths

All seven failures below were reproduced individually using the retained
harness. They concern other in-flight checkout changes; this pass preserves
their production behavior rather than replacing the provider/skill policies.

| Test area | Observed failure |
| --- | --- |
| Free-pool product label | Label did not resolve back to the routing alias. |
| Base provider catalog aliases | `kingorouter` alias collides with its provider identifier. |
| Provider metadata aliases | Same duplicate canonical alias. |
| Bundled bugbounty skill | Body no longer contains the methodology text required by its test. |
| CLI login order | Test expects KingoRouter first; current opt-in policy puts Auto Import first. |
| TUI login order | Same first-choice expectation mismatch. |
| TokenHarbor rank | Current CLI rank is 5; test expects 6. |

The broad run also reported an onboarding/auth handler test running longer than
60 seconds before the resource failure. Its cause is unverified. Free sufficient
disk space and rerun the full Cargo gate without competing heavy builds before
calling this checkout fully verified.

## Remaining coverage

Direct Windows Terminal input latency measurements while idle, after model
selection, and during streaming are still required. This pass does not change
the console reader or bounded event queue. Live model/provider streaming and
all native GUI window behaviors were not exercised. Context compaction and
provider routing already contain in-flight changes and were preserved.
