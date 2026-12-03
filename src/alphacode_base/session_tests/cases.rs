use super::*;
use anyhow::{Result, anyhow};

/// Restore the process working directory when the test ends, however it ends.
///
/// The cwd is process-global. These tests `chdir` into a `TempDir`, and the old
/// restore-the-cwd line sat *after* the assertions, so a single failed
/// assertion unwound straight past it and left the process inside a directory
/// that was then deleted. Every later test calling `std::env::current_dir()`
/// then failed with ENOENT, turning one real failure into a cascade of
/// unrelated-looking ones. A guard makes the restore unconditional.
struct CwdGuard {
    original: std::path::PathBuf,
}

impl CwdGuard {
    fn enter() -> Self {
        let original =
            std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir().to_path_buf());
        Self { original }
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.original);
    }
}

/// The path `std::env::current_dir()` reports for the process right now.
///
/// Read it back after `chdir` instead of canonicalizing the temp path. The
/// two spellings differ per platform: macOS resolves `/var` to `/private/var`,
/// and on Windows `std::fs::canonicalize` returns a `\\?\` verbatim prefix that
/// `current_dir()` never produces. The production code stores whatever
/// `current_dir()` returns, so the expectation has to come from the same source.
fn current_dir_display() -> Result<String> {
    Ok(std::env::current_dir()
        .map_err(|e| anyhow!(e))?
        .display()
        .to_string())
}

#[path = "cases/session_lifecycle.rs"]
mod session_lifecycle;

#[path = "cases/model_selection.rs"]
mod model_selection;

#[path = "cases/input_and_commands.rs"]
mod input_and_commands;

#[path = "cases/rendering_and_navigation.rs"]
mod rendering_and_navigation;

#[path = "cases/task_coordination.rs"]
mod task_coordination;
