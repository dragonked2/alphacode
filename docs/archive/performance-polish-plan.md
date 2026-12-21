> **Archived 2026-12-21.** Superseded by the current measured-baseline improvement passes; kept for historical context only and no longer an active plan.

# Performance and interface polish

Scope: improve the existing terminal and graphical workspace without replacing
their interaction models or adding dependencies.

## Implementation (before any checks or compilation)

- Remove heap allocation from terminal event coalescing while retaining bounded
  delivery, original timestamps, and key/drag/resize ordering.
- Improve narrow terminal status fitting: reclaim space with compact variants
  before discarding useful lower-priority information. Preserve Unicode cell
  widths and display order.
- Make conversation search navigation consistent with deferred results, reset
  selection when the query changes, and show a clear pending state.
- Isolate graphical workbench panels with recoverable error boundaries, keeping
  navigation available after a panel render failure.
- Add focused regression coverage for event ordering, compact status layouts,
  and search navigation. Preserve English/Arabic and reduced-motion behavior.

## Verification (only after implementation is finished)

Run frontend tests and production build, formatting, workspace and test checks,
library tests, and library Clippy. Use the documented MSVC environment and
external Cargo target directory. Review diffs for unintended changes.

Measure input through frame flush where a live Windows Terminal session is
available, including idle/model-selection/streaming median and tail latency.
Report unavailable interactive scenarios explicitly; do not infer end-to-end
speedups from allocation removal or passing unit tests.

## Progress

- Repository inspection and implementation plan complete.
- Planned implementation complete. Checks started only after all planned code
  and regression coverage were in place.
- Frontend: 247 tests passed, 2 skipped; TypeScript and Vite production build
  passed. Vite still warns about the existing large main application chunk
  (635.01 kB, 188.15 kB gzip); this pass does not claim to solve bundle size.
- Browser smoke check: Ctrl+F, query entry, empty results, disabled navigation,
  Escape dismissal, and search layout at 1280 and 390 pixel widths. Used a
  standalone preview without an engine connection, not a live streamed chat.
- Whole-repository formatting reports unrelated existing issues. Changed Rust
  files were formatted independently to preserve other work.
- Rust workspace check and test-target check passed. Library test build and
  Clippy remain in progress.
- No running Alphacode Windows Terminal session was available in the desktop
  inventory. Live input-to-flush median/p95/p99 and streaming latency remain
  unmeasured; allocation removal is a structural improvement, not a measured
  end-to-end speedup.

## Tool-card lookup follow-up

Replaced repeated catalog scans with a shared case-insensitive ID index. All
51 tools preserve object identity, mixed-case lookup, and unknown-name behavior.
Frontend verification now passes 248 tests (2 skipped) and the production build.

Local Node microbenchmark: nine warmed samples of 100,000 lookups across all
uppercase catalog IDs plus an unknown ID. Median scan: 19.05 ms; median indexed
lookup: 2.85 ms (about 6.7 times faster for this operation). This measures lookup
CPU cost only and does not establish an end-to-end UI speedup. Main bundle remains
635.06 kB (188.18 kB gzip).

Reproduce from `src/cli/gui/ui` with
`node scripts/benchmark-tool-lookup.mjs`. A repeat on Node v24.21.0 while Rust
builds were active measured 31.50 ms versus 3.53 ms; the variation reinforces
that these are local CPU observations rather than a guaranteed speed ratio.

Conversation recovery now resets a failed boundary on chat changes without
remounting a healthy transcript, preserving the existing chat transition logic.
The production rebuild passed after this lifecycle change. Two focused boundary
lifecycle tests passed: healthy children retain identity; failed panels reset
only when their context changes. These exercise lifecycle logic without a DOM
renderer and do not replace a full live error-recovery interaction check.

Bundle inspection: emitted `dist/index.html` preloads the Markdown vendor chunk,
not Settings or ToolsCatalog. Settings imports the catalog chunk when opened;
this is a potential settings-open optimization, not evidence that the catalog
is on the startup loading path. No speculative chunking change was applied.
