# Interactive performance validation

Run only after implementation is complete. Record the exact baseline and candidate revisions, host, OS, runtime versions and release profile with the outputs. Keep provider/network time separate from local merge, frame and typing measurements.

## GUI transcript CPU benchmark

From the candidate checkout root, create a temporary baseline with the merge module at the chosen base revision. These example commands use Bash and the existing GUI dev dependencies:

```bash
baseline=$(mktemp)
git show 84a2dbb0a713f76bfe156977141fbed2b857e0ab:src/cli/gui/ui/src/utils/transcriptMerge.ts > "$baseline"
(cd src/cli/gui/ui && npm ci && node bench/transcript-merge.mjs "$baseline" src/utils/transcriptMerge.ts)
rm -f "$baseline"
```

The runner compares identical synthetic 1,500-, 5,000- and 10,000-row histories with a 40-row server window (unchanged, append, stale, repeated prompts, replacement and active stream). It aborts on different row order/identity, lost content, or an unexpected unchanged-result allocation. It excludes fixture construction, TS transpilation, assertions, I/O, model/provider and render work from timed calls. It alternates variant order and reports nearest-rank p50/p95/p99 with identical warmup. Repeat three times on an otherwise idle host and save all JSON, not just the best run. Treat sub-microsecond timings and noisy tail differences cautiously. This synthetic benchmark is not a desktop responsiveness or end-to-end speed claim.

## Validation matrix

| Surface | Procedure and evidence |
| --- | --- |
| GUI automation | From `src/cli/gui/ui`, run `npm test` and `npm run build`. Include stale snapshots, identical repeats, pending edits, stream retirement, cancellation, reconnect and switch-away/return while streaming. Confirm exact text/order and stable row identity on no-op snapshots. |
| Desktop GUI | On the same WebView/runtime, compare baseline and candidate with identical synthetic local replay and stable viewport. At latest, streams and late image/card sizing stay pinned without visible jumps; after scrolling up, content remains anchored until explicit return (including find, background and chat switch). Record long tasks, frame timeline and DOM/profile traces for a 10,000-row history. |
| Desktop presentation | Exercise wide and narrow windows, 100%/150% scale, English and Arabic RTL, light/dark and reduced-motion modes. Keyboard-only: open/close the action menu and Find, navigate matches, close via Escape, and verify visible focus and return focus. Check the accessible names and tab order with the OS accessibility inspector. |
| Linux TUI | Run the affected transcript-search, UI, composer and Unicode regressions and formatting/workspace gates specified in `AGENTS.md`. In an actual keyboard-driven terminal, exercise compact/normal/wide viewport, resize with Find open, incremental search/cancel, UTF-8 (Arabic, CJK, combining, tab, emoji), keyboard shortcuts and terminal restoration. |
| Windows TUI | Compare pinned release builds in the same Windows Terminal version/font/theme/viewport/power mode. Start fresh instances for idle, post-model-selection and deterministic local streaming cases so the bounded sample ring does not mix phases. Use a local-only `--debug-socket` session to record `draw-stats` reader-to-frame-flush p50/p95/p99, maximum and sample count for at least 300 input-bearing frames per phase, plus a numbered burst to detect lost or reordered input separately. Reference: [latency diagnostics](tui-ux-and-transport-hardening.md#latency-diagnostics). |

Use the [existing Windows TUI budget](../archive/alphacode-improvement-roadmap.md#release-gates) of p95 ≤ 33 ms, p99 ≤ 66 ms and no dropped/reordered inputs where applicable. Reader-to-flush is not key-to-photon, and grouped keys are not independent samples. Synthetic Node/PTY results do not replace live Windows Terminal or desktop WebView evidence. Label missing platform runs as unverified; do not publish a speed multiplier or release on missing evidence.
