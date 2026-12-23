use crate::alphacode_app_core::session::GitState;
use std::path::Path;

pub(super) fn trace_enabled() -> bool {
    match std::env::var("ALPHACODE_TRACE") {
        Ok(value) => {
            let value = value.trim();
            !value.is_empty() && value != "0" && value.to_lowercase() != "false"
        }
        Err(_) => false,
    }
}

pub(super) fn git_state_for_dir(dir: &Path) -> Option<GitState> {
    let root = git_output(dir, &["rev-parse", "--show-toplevel"])?;
    let head = git_output(dir, &["rev-parse", "HEAD"]);
    let branch = git_output(dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let dirty = git_output(dir, &["status", "--porcelain"]).map(|out| !out.is_empty());

    Some(GitState {
        root,
        head,
        branch,
        dirty,
    })
}

fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = crate::alphacode_base::platform::helper_command("git");
    command.args(args).current_dir(dir);
    let output = crate::alphacode_base::platform::command_output_capped(
        &mut command,
        std::time::Duration::from_secs(5),
        256 * 1024,
    )
    .ok()?;
    if !output.status.is_some_and(|status| status.success()) {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}
