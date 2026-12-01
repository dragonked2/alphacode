//! Review-28 test scaffolds (items 26).
//!
//! These are SCAFFOLDS, not passing coverage. Both tests are `#[ignore]`d:
//! they document the exact scenario that still needs a real harness, and
//! they were NOT verified in the review-28 pass (no cargo run was performed
//! for that pass, and no Chrome was available in the review environment).
//! Whoever un-ignores one of these owns wiring the real driver and making
//! the assertions below actually execute.
//!
//! 1. GUI screenshot: the desktop GUI (`src/cli/gui.rs`) is served to a
//!    browser/webview host. A screenshot regression test needs a headless
//!    Chrome/Chromium to render the GUI page and capture pixels; there is
//!    currently no such harness in `tests/`.
//!
//! 2. TUI input-border overwrite: after a streamed assistant reply, the
//!    composer (input) border in `src/alphacode_tui/tui/ui_input.rs` was
//!    reported overwritten by transcript output. Inspection in review-28
//!    found the frame draw order in `src/alphacode_tui/tui/ui.rs` is:
//!    messages first, then `draw_pending` / `draw_status` /
//!    `draw_notification`, then `draw_input` — i.e. the composer is drawn
//!    AFTER the transcript within a single frame, so a same-frame overwrite
//!    by the transcript renderer does not explain the report. The remaining
//!    suspect is the inline/scrollback path (streamed lines printed into
//!    terminal scrollback can repaint over the composer's border rows when
//!    the reserved inline height is under-counted). That path was NOT
//!    locatable/fixable safely without a live terminal repro, so no fix is
//!    claimed here — only this scaffold plus the render-buffer test plan:
//!
//!    Render-buffer test plan (when a harness exists):
//!    - Build the app state used by `ui.rs` draw with a transcript whose
//!      last message is a long streamed reply, render one frame into a
//!      ratatui `TestBackend` buffer, and assert every border cell of the
//!      composer chunk (`CHUNK_INPUT`) still contains the frame's border
//!      glyphs (not reply text) on the top and bottom border rows.
//!    - Repeat with the reply still streaming (busy state) and with a
//!      pending-feedback row present, since those change chunk heights.
//!
//!    `draw_input` is currently `pub(super)` inside the TUI module, so an
//!    integration test cannot call it directly; the test should either
//!    live in the TUI module's own test tree or drive the public draw
//!    entry point used by the app loop.

use std::path::PathBuf;

/// Locate a Chrome/Chromium binary the way a future harness would.
/// Returns `None` when no browser is installed (the scaffold case).
fn find_headless_chrome() -> Option<PathBuf> {
    let candidates = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
    ];
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in candidates {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Scaffold: GUI screenshot via headless Chrome.
///
/// Could-not-verify (review-28): no Chrome in the review environment and
/// no cargo/browser run was performed. To finish this test:
/// 1. Start the GUI host the same way `alphacode gui` does (or serve the
///    GUI page from the debug build) on a loopback port.
/// 2. Run `<chrome> --headless --disable-gpu --screenshot=<tmp>.png
///    --window-size=1280,800 http://127.0.0.1:<port>/`.
/// 3. Assert the PNG exists, is non-trivially sized, and (once a golden
///    image is committed) differs from the golden by less than a set
///    pixel threshold.
#[test]
#[ignore = "scaffold: requires headless Chrome and a running GUI host; not verified in review-28"]
fn gui_screenshot_with_headless_chrome_scaffold() {
    let chrome = find_headless_chrome()
        .expect("no Chrome/Chromium binary on PATH; install one before un-ignoring this scaffold");
    // The real harness starts the GUI host here and screenshots it.
    // Until then, reaching this line only proves a browser exists.
    assert!(chrome.is_file(), "chrome candidate should be a file");
    panic!(
        "scaffold only: GUI host startup + screenshot capture are not wired yet \
         (chrome found at {})",
        chrome.display()
    );
}

/// Scaffold: TUI composer border must survive a streamed reply.
///
/// Could-not-verify (review-28): see the module docs for the draw-order
/// findings and why the inline/scrollback path is the remaining suspect.
/// This scaffold is intentionally ignored; the render-buffer assertions
/// described in the module docs are the acceptance criteria for the real
/// test, which should live beside the TUI's own render tests so it can
/// reach the `pub(super)` draw functions.
#[test]
#[ignore = "scaffold: needs a TUI render-buffer harness reaching pub(super) draw_input; not verified in review-28"]
fn tui_input_border_survives_streamed_reply_scaffold() {
    panic!(
        "scaffold only: render a frame with a long streamed reply into a \
         ratatui TestBackend and assert the composer chunk's border rows \
         contain border glyphs, not reply text (see module docs)"
    );
}
