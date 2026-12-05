//! `alphacode quickstart` — the headless first-run guide (v1.1.36 P-3).
//!
//! The TUI has its own first-run flow; this is the text fallback for
//! headless installs and SSH sessions: the same content, printed plainly,
//! ending at the guided example prompt whose reply confirms the
//! connection end to end. Running it marks the quickstart completed so
//! the first-launch TUI pointer does not repeat it.

use anyhow::Result;

pub fn run_quickstart() -> Result<()> {
    println!("{}", crate::setup_hints::quickstart::render_quickstart());
    crate::setup_hints::mark_quickstart_completed();
    Ok(())
}
