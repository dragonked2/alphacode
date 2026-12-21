> **Archived 2026-12-21.** Superseded by the current measured-baseline improvement passes; kept for historical context only and no longer an active plan.

# Maintainability plan (review-28, item 27)

This is a **plan, not a refactor**. The review-28 pass had no compile
feedback available (cargo was explicitly out of scope), so no mechanical
split was attempted: splitting 5–8k-line files blind, without
`cargo check`, risks breaking module visibility (`pub(super)` draw
functions, `#[cfg(test)]` blocks that read sibling files as text) for no
verified gain. Each step below is sized to be done — and verified — on
its own.

Line counts at review-28 (2026-11-30):

| File | Lines | Notes |
| --- | --- | --- |
| `src/cli/gui.rs` | 7,865 | ~1,100 of them are the `#[cfg(test)]` module at the end |
| `src/alphacode_tui/tui/ui_input.rs` | 5,626 | Composer rendering + input geometry + its own tests |
| `src/alphacode_provider_openrouter_runtime/mod.rs` | 4,747 | Largest provider runtime file |

## 1. `src/cli/gui.rs` → `src/cli/gui/` (the directory already exists)

`src/cli/gui/` already holds `db.rs`, `desktop.rs`, `web.rs`,
`provider_connections.rs`, `transcript_text.rs`, `turn_state.rs`, and
`ui/`. Split by the seams the file already has, one move per PR, each
verified with `cargo check --workspace --tests` + the gui test module:

1. **Workspace file operations** — the `*_in_workspace` helpers
   (create/write/rename/delete + path normalisation) →
   `gui/workspace_files.rs`. Pure functions, no bridge state: lowest risk.
2. **Shell/command execution** — the timeout/output-cap helpers around
   the shell runner → `gui/shell_exec.rs`.
3. **Live-turn state projection** — the `live_thinking` / `live_tools` /
   generated-images state updates → extend the existing
   `gui/turn_state.rs` rather than creating a parallel file.
4. **Request dispatch** — the large action `match` stays in `gui.rs` for
   last; it is the file's spine. Only move it once 1–3 are out and the
   file is under ~3,000 lines.
5. Keep the `#[cfg(test)]` module with whichever file owns the function
   under test; note some gui tests read `build.rs` /
   `scripts/install.ps1` / `.github/workflows/release.yml` as text and
   assert on their contents — those tests must move with the constant
   they guard, not with the file they happen to sit in.

Acceptance per step: no public API change, `cargo test --lib gui`
green, diff is (almost) pure code motion.

## 2. `src/alphacode_tui/tui/ui_input.rs`

Seams visible in the file today:

1. **Geometry/cursor math** — `rendered_input_cursor_col`,
   `rendered_input_selection_cols`, wrap/segment helpers → 
   `ui_input_geometry.rs` (pure functions, heavily unit-testable).
2. **Composer chrome** — `composer_frame_block`,
   `draw_composer_brand_badge`, border/brand rendering →
   `ui_composer_chrome.rs` (a sibling `ui_composer_chrome.rs` already
   exists at the `tui/` level; extend it instead of adding a third
   chrome file, after checking what it already owns).
3. **Status/pending/notification rows** — `draw_status`, `draw_pending`
   style one-row renderers → `ui_input_status.rs`.
4. `draw_input` itself stays as the orchestrator. It is `pub(super)`;
   do not widen visibility to make a split "work" — move the callees,
   keep the caller.
5. Per the repo AGENTS.md: any visible wording change must update the
   buffer-level assertions in the same change, and render tests for the
   affected widgets run before the split is called done. Also see the
   review-28 scaffold in `tests/review28_gui_tui_scaffolds.rs` for the
   outstanding input-border-after-streaming render-buffer test, which
   should be written (in-tree, where `pub(super)` is reachable) before
   or alongside step 2.

## 3. Provider adapter trait plan

There is already a core trait: `Provider` in
`src/alphacode_provider_core/mod.rs`. The sprawl is not a missing trait
but the per-provider `*_runtime` modules re-implementing the same four
concerns (request building, SSE/stream parsing, model catalog/cache,
error/redaction mapping) with per-provider variations — e.g.
`alphacode_provider_openrouter_runtime` alone is `mod.rs` (4,747) +
`openrouter_provider_impl.rs` + `openrouter_sse_stream.rs` +
`openrouter_responses_fallback.rs`.

Plan (no code changes in review-28):

1. **Inventory first**: table each runtime module against the four
   concerns above; mark which parts are genuinely provider-specific
   (auth headers, endpoint shapes) vs duplicated mechanics (SSE line
   parsing, catalog TTL cache, retry classification).
2. **Extract shared mechanics behind the existing trait**, in this
   order: (a) SSE parsing helper in `alphacode_provider_core`, adopted
   by OpenRouter first (it has the fallback/responses split to prove
   the helper against); (b) catalog cache helper; (c) error-mapping
   helper. One provider adopts per PR; the trait itself does not change
   until at least two providers share a helper.
3. **Do not** introduce a new mega-trait or move providers into new
   crates as part of this: the win is deleting duplicated mechanics,
   not redrawing module boundaries.
4. Acceptance per step: the adopting provider's existing tests
   (including its live-test fixtures, kept ignored) pass unchanged, and
   the provider's public surface in `alphacode_provider_core` is
   byte-identical.

## Sequencing

gui step 1 → ui_input step 1 → provider step 1 (inventory) → the rest
in any order. Each step is one PR, verified with the repo's strict
gates (`make check-strict`, `make clippy-strict`) before merge, per
`docs/release-hygiene.md`.
