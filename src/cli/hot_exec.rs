use anyhow::Result;
use std::process::Command as ProcessCommand;

pub use crate::alphacode_app_core::session_rebuild::{
    hot_rebuild, spawn_background_session_rebuild,
};

use crate::{build, tui::RunResult, update};

pub fn has_requested_action(run_result: &RunResult) -> bool {
    run_result.reload_session.is_some()
        || run_result.rebuild_session.is_some()
        || run_result.update_session.is_some()
        || run_result.restart_session.is_some()
}

/// Restore terminal modes if an older Alphacode process left them active.
fn restore_terminal_after_cli_update() {
    use std::io::IsTerminal;

    if !std::io::stdout().is_terminal() {
        return;
    }
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = crossterm::execute!(
        std::io::stdout(),
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableFocusChange,
        crossterm::event::DisableMouseCapture,
        crossterm::terminal::LeaveAlternateScreen,
        crossterm::cursor::Show,
        crossterm::style::ResetColor
    );
}

/// Outcome of sweeping the session registry before a handoff.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct OtherSessionsSweep {
    /// Orphaned leftover processes (or, under explicit force, other
    /// sessions) that were terminated.
    pub terminated: usize,
    /// Other live sessions deliberately left running.
    pub left_running: usize,
}

/// Decide what to do with one other registered session process.
///
/// A live session belonging to another terminal is NOT ours to kill:
/// `/reload`, `/restart` and `update` replace *this* process, and the
/// original unconditional sweep force-killed every other live client
/// (reported misleadingly as "leftover processes"). Only a provable
/// leftover is terminated: its parent is gone (orphaned handoff helper)
/// AND it runs the same binary image as us. Anything unverifiable —
/// unknown parent, unknown image, a different binary — is left running.
/// Registered servers and the console supervisor are never targets.
/// `force` is the explicit opt-in
/// (`ALPHACODE_FORCE_CLOSE_OTHER_SESSIONS=1`) for closing other sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OtherSessionAction {
    Terminate,
    LeaveRunning,
}

fn classify_other_session(
    is_server: bool,
    is_supervisor: bool,
    parent: Option<u32>,
    parent_running: bool,
    same_binary: Option<bool>,
    force: bool,
) -> OtherSessionAction {
    if is_server || is_supervisor {
        return OtherSessionAction::LeaveRunning;
    }
    if force {
        return OtherSessionAction::Terminate;
    }
    let orphaned = matches!(parent, Some(ppid) if ppid != 0 && !parent_running);
    if orphaned && same_binary == Some(true) {
        OtherSessionAction::Terminate
    } else {
        OtherSessionAction::LeaveRunning
    }
}

fn same_binary_image(pid: u32) -> Option<bool> {
    let image = crate::platform::process_image_path(pid)?;
    let own = std::env::current_exe().ok()?;
    let canon =
        |path: &std::path::Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let (image, own) = (canon(&image), canon(&own));
    #[cfg(windows)]
    {
        Some(
            image
                .to_string_lossy()
                .eq_ignore_ascii_case(&own.to_string_lossy()),
        )
    }
    #[cfg(not(windows))]
    {
        Some(image == own)
    }
}

/// Sweep other registered alphacode processes before handing the console
/// to a replacement instance. Stale registrations (dead or recycled pids)
/// are pruned by `session_presence` itself. Live sessions in other
/// terminals are left running; only orphaned leftovers running this same
/// binary are terminated (see [`classify_other_session`]), unless the
/// user explicitly forced closing other sessions.
fn sweep_other_alphacode_sessions() -> OtherSessionsSweep {
    let self_pid = std::process::id();
    // Never signal a registered server: sessions are registered against
    // the server's pid in the shared-server architecture, so sweeping it
    // kills the daemon hosting every attached session. Servers exit on
    // their own idle timer / explicit reload.
    let server_pids = crate::registry::registered_server_pids_sync();
    #[cfg(windows)]
    let supervisor = crate::platform::console_supervisor_pid();
    #[cfg(not(windows))]
    let supervisor: Option<u32> = None;
    let force = std::env::var("ALPHACODE_FORCE_CLOSE_OTHER_SESSIONS")
        .is_ok_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));

    let mut targets: Vec<u32> = crate::storage::session_presence()
        .into_iter()
        .map(|presence| presence.pid)
        .filter(|pid| *pid != self_pid && *pid != 0)
        .collect();
    targets.sort_unstable();
    targets.dedup();

    let mut sweep = OtherSessionsSweep::default();
    for pid in targets {
        if !crate::platform::process_looks_like_alphacode(pid) {
            crate::logging::warn(&format!(
                "update: not terminating pid {pid}; it is not an alphacode process"
            ));
            continue;
        }
        let parent = crate::platform::process_parent_id(pid);
        // On Unix an orphan is re-parented to init (pid 1), which is
        // "running" but is not an owner keeping the session alive.
        let parent_running = match parent {
            #[cfg(unix)]
            Some(1) => false,
            Some(ppid) => crate::platform::is_process_running(ppid),
            None => false,
        };
        let action = classify_other_session(
            server_pids.contains(&pid),
            supervisor == Some(pid),
            parent,
            parent_running,
            same_binary_image(pid),
            force,
        );
        match action {
            OtherSessionAction::LeaveRunning => {
                sweep.left_running += 1;
                crate::logging::info(&format!(
                    "update: leaving other live alphacode session pid {pid} running"
                ));
            }
            OtherSessionAction::Terminate => {
                // 15 = SIGTERM; on Windows this is a graceful exit
                // request with a grace period, then a force-kill.
                match crate::platform::signal_detached_process_group(pid, 15) {
                    Ok(()) => {
                        sweep.terminated += 1;
                        crate::logging::info(&format!(
                            "update: terminated {} alphacode pid {pid}",
                            if force {
                                "other-session"
                            } else {
                                "orphaned leftover"
                            }
                        ));
                    }
                    Err(error) => {
                        crate::logging::warn(&format!(
                            "update: failed to terminate alphacode pid {pid}: {error}"
                        ));
                    }
                }
            }
        }
    }

    if sweep.terminated > 0 {
        // Give the console a moment to be released before the replacement
        // attaches to it.
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    sweep
}

pub fn execute_requested_action(run_result: &RunResult) -> Result<()> {
    if let Some(ref reload_session_id) = run_result.reload_session {
        hot_reload(reload_session_id)?;
    }

    if let Some(ref rebuild_session_id) = run_result.rebuild_session {
        hot_rebuild(rebuild_session_id)?;
    }

    if let Some(ref update_session_id) = run_result.update_session {
        hot_update(update_session_id)?;
    }

    if let Some(ref restart_session_id) = run_result.restart_session {
        hot_restart(restart_session_id)?;
    }

    Ok(())
}

pub fn hot_restart(session_id: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let exe = std::env::current_exe()?;
    let is_selfdev = crate::cli::selfdev::client_selfdev_requested();

    crate::logging::info(&format!("Restarting with current binary: {:?}", exe));

    crate::alphacode_core::env::set_var("ALPHACODE_RESUMING", "1");

    let mut cmd = ProcessCommand::new(&exe);
    if is_selfdev {
        cmd.arg("self-dev");
    }
    cmd.arg("--resume").arg(session_id).current_dir(&cwd);
    sweep_other_alphacode_sessions();
    let err = crate::platform::replace_process_wait(&mut cmd);

    Err(anyhow::anyhow!("Failed to exec {:?}: {}", exe, err))
}

pub fn hot_reload(session_id: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;

    crate::alphacode_core::env::set_var("ALPHACODE_RESUMING", "1");

    if let Ok(migrate_binary) = std::env::var("ALPHACODE_MIGRATE_BINARY") {
        let binary_path = std::path::PathBuf::from(&migrate_binary);
        if binary_path.exists() {
            crate::logging::info("Migrating to stable binary...");
            let mut cmd = ProcessCommand::new(&binary_path);
            cmd.arg("--resume")
                .arg(session_id)
                .arg("--no-update")
                .env_remove("ALPHACODE_MIGRATE_BINARY")
                .current_dir(cwd);
            let err = crate::platform::replace_process_wait(&mut cmd);
            return Err(anyhow::anyhow!("Failed to exec {:?}: {}", binary_path, err));
        } else {
            crate::logging::warn(&format!(
                "Migration binary not found at {:?}, falling back to local binary",
                binary_path
            ));
        }
    }

    let is_selfdev = crate::cli::selfdev::client_selfdev_requested();
    // If an `/update` install just finished in this session, prefer the
    // freshly installed release binary (the `current` channel) over any
    // local repo build. Otherwise a self-dev user who runs `cargo build`
    // after the install but before the reload would end up reloading into
    // the old repo binary even though the new release is sitting in
    // `versions/<new>/` waiting to be used. See
    // `build::update_reload_candidate` for the rationale.
    let recently_updated = update::UpdateMetadata::load()
        .ok()
        .and_then(|metadata| metadata.installed_version)
        .is_some();
    let (exe, _label) = if recently_updated {
        build::update_reload_candidate(is_selfdev)
    } else {
        build::preferred_reload_candidate(is_selfdev)
    }
    .ok_or_else(|| anyhow::anyhow!("No reloadable binary found"))?;

    if let Ok(metadata) = std::fs::metadata(&exe) {
        let age = metadata
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .map(|d| {
                let secs = d.as_secs();
                if secs < 60 {
                    format!("{} seconds ago", secs)
                } else if secs < 3600 {
                    format!("{} minutes ago", secs / 60)
                } else {
                    format!("{} hours ago", secs / 3600)
                }
            })
            .unwrap_or_else(|| "unknown".to_string());
        crate::logging::info(&format!("Reloading with binary built {}...", age));
    }

    // Transfer the console to the replacement while keeping the shell blocked
    // on the original launcher. The installer publishes whole binaries by rename.
    sweep_other_alphacode_sessions();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            if !exe.exists() {
                continue;
            }
        }
        let mut cmd = ProcessCommand::new(&exe);
        if is_selfdev {
            cmd.arg("self-dev");
        }
        cmd.arg("--resume")
            .arg(session_id)
            .arg("--no-update")
            .current_dir(&cwd);
        let err = crate::platform::replace_process_wait(&mut cmd);

        if err.kind() == std::io::ErrorKind::NotFound && attempt < 2 {
            crate::logging::warn(&format!(
                "exec attempt {} failed (ENOENT) for {:?}, retrying...",
                attempt + 1,
                exe
            ));
            continue;
        }
        return Err(anyhow::anyhow!("Failed to exec {:?}: {}", exe, err));
    }
    Err(anyhow::anyhow!(
        "Failed to exec {:?}: binary not found after retries",
        exe
    ))
}

pub fn hot_update(session_id: &str) -> Result<()> {
    let cwd = std::env::current_dir()?;

    update::print_centered("Checking for updates...");

    match update::check_for_update_blocking() {
        Ok(Some(release)) => {
            let current = crate::alphacode_build_meta::version();
            update::print_centered(&format!(
                "Update available: {} -> {}",
                current, release.tag_name
            ));
            update::print_centered(&format!("Downloading {}...", release.tag_name));

            match update::download_and_install_blocking_with_progress(&release, |progress| {
                update::print_centered(&format!(
                    "{} {}",
                    release.tag_name,
                    update::format_download_progress_bar(progress)
                ));
            }) {
                Ok(path) => {
                    update::print_centered(&format!("✓ Installed {}", release.tag_name));
                    reload_server_after_update("installed update");

                    let is_selfdev = crate::cli::selfdev::client_selfdev_requested();
                    let exe = build::client_update_candidate(is_selfdev)
                        .map(|(p, _)| p)
                        .unwrap_or(path);

                    update::print_centered(&format!("Restarting with session {}...", session_id));

                    crate::alphacode_core::env::set_var("ALPHACODE_RESUMING", "1");

                    let mut cmd = ProcessCommand::new(&exe);
                    if is_selfdev {
                        cmd.arg("self-dev");
                    }
                    cmd.arg("--resume")
                        .arg(session_id)
                        .arg("--no-update")
                        .current_dir(&cwd);
                    let err = crate::platform::replace_process_wait(&mut cmd);
                    return Err(anyhow::anyhow!("Failed to exec {:?}: {}", exe, err));
                }
                Err(e) => {
                    update::print_centered(&format!(
                        "✗ Download failed: {}",
                        update::summarize_update_error(&format!("{:#}", e))
                    ));
                }
            }
        }
        Ok(None) => {
            if repair_stale_shared_server_after_update_check() {
                reload_server_after_update("repaired stale server target");
            }
            update::print_centered(&format!(
                "Already up to date ({})",
                crate::alphacode_build_meta::version()
            ));
        }
        Err(e) => {
            update::print_centered(&format!(
                "✗ Update check failed: {}",
                update::summarize_update_error(&format!("{:#}", e))
            ));
        }
    }

    crate::alphacode_core::env::set_var("ALPHACODE_RESUMING", "1");
    let exe = std::env::current_exe()?;
    let is_selfdev = crate::cli::selfdev::client_selfdev_requested();
    let mut cmd = ProcessCommand::new(&exe);
    if is_selfdev {
        cmd.arg("self-dev");
    }
    cmd.arg("--resume")
        .arg(session_id)
        .arg("--no-update")
        .current_dir(&cwd);
    let err = crate::platform::replace_process_wait(&mut cmd);
    Err(anyhow::anyhow!("Failed to exec {:?}: {}", exe, err))
}

pub fn get_repo_dir() -> Option<std::path::PathBuf> {
    build::get_repo_dir()
}

/// Minimum interval between `git fetch` update probes across all alphacode
/// processes. Every source-build client spawn used to fetch unconditionally,
/// so spawning N clients at once ran N concurrent `git fetch` + ssh sessions
/// against the remote. One probe per interval per machine is plenty; a marker
/// file's mtime coordinates it (same pattern as the session-backup pruner).
const UPDATE_FETCH_INTERVAL_SECS: u64 = 15 * 60;

fn claim_update_fetch_slot() -> bool {
    let Ok(base) = crate::storage::alphacode_dir() else {
        // Cannot coordinate without a home dir; fall back to probing.
        return true;
    };
    let marker = base.join("update-fetch.stamp");
    if let Ok(metadata) = std::fs::metadata(&marker)
        && let Ok(modified) = metadata.modified()
        && let Ok(age) = std::time::SystemTime::now().duration_since(modified)
        && age.as_secs() < UPDATE_FETCH_INTERVAL_SECS
    {
        return false;
    }
    // Touch before fetching so a spawn burst collapses to ~one fetch.
    std::fs::write(&marker, b"").is_ok()
}

pub fn check_for_updates() -> Option<bool> {
    let repo_dir = get_repo_dir()?;

    if claim_update_fetch_slot() {
        let fetch = crate::alphacode_base::platform::helper_command("git")
            .args(["fetch", "-q"])
            .current_dir(&repo_dir)
            .output()
            .ok()?;

        if !fetch.status.success() {
            return None;
        }
    }
    // When the fetch slot was claimed by another recent process, still answer
    // from the (fresh enough) local refs instead of skipping the check.

    let behind = crate::alphacode_base::platform::helper_command("git")
        .args(["rev-list", "--count", "HEAD..@{u}"])
        .current_dir(&repo_dir)
        .output()
        .ok()?;

    if behind.status.success() {
        let count: u32 = String::from_utf8_lossy(&behind.stdout)
            .trim()
            .parse()
            .unwrap_or(0);
        Some(count > 0)
    } else {
        None
    }
}

/// True when the source checkout has local commits that upstream lacks, so a
/// fast-forward pull (and therefore auto-update) can never succeed. Returns
/// `None` when the repo or upstream cannot be inspected.
pub fn local_commits_ahead_of_upstream() -> Option<bool> {
    let repo_dir = get_repo_dir()?;
    let ahead = crate::alphacode_base::platform::helper_command("git")
        .args(["rev-list", "--count", "@{u}..HEAD"])
        .current_dir(&repo_dir)
        .output()
        .ok()?;
    if !ahead.status.success() {
        return None;
    }
    let count: u32 = String::from_utf8_lossy(&ahead.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    Some(count > 0)
}

pub fn run_auto_update() -> Result<()> {
    use crate::alphacode_base::bus::{Bus, BusEvent, UpdateStatus};

    let repo_dir =
        get_repo_dir().ok_or_else(|| anyhow::anyhow!("Could not find alphacode repository"))?;

    update::run_git_pull_ff_only(&repo_dir, true)?;

    crate::logging::info("Building updated source version...");
    let build_output = crate::alphacode_base::platform::helper_command("cargo")
        .args(["build", "--release"])
        .current_dir(&repo_dir)
        .output()?;

    if !build_output.status.success() {
        let stderr = String::from_utf8_lossy(&build_output.stderr);
        let stdout = String::from_utf8_lossy(&build_output.stdout);
        if !stderr.trim().is_empty() {
            crate::logging::error(&format!("auto-update cargo stderr:\n{}", stderr.trim()));
        }
        if !stdout.trim().is_empty() {
            crate::logging::info(&format!("auto-update cargo stdout:\n{}", stdout.trim()));
        }
        anyhow::bail!("cargo build failed");
    }

    if let Err(e) = build::install_local_release(&repo_dir) {
        crate::logging::warn(&format!("auto-update install failed: {}", e));
    }

    let hash = crate::alphacode_base::platform::helper_command("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&repo_dir)
        .output()?;
    let hash = String::from_utf8_lossy(&hash.stdout);
    let version = format!("main-{}", hash.trim());
    Bus::global().publish(BusEvent::UpdateStatus(UpdateStatus::Installed {
        version: version.clone(),
    }));

    // With a live TUI session, let the app reload gracefully (input line
    // saved, current turn finished, session resumed) instead of exec-ing over
    // the running interface, which visibly resets the screen.
    if let Some(session_id) = crate::get_current_session() {
        use crate::alphacode_base::bus::{ClientMaintenanceAction, SessionUpdateStatus};
        crate::logging::info(&format!(
            "Updated to {}. Requesting graceful session reload...",
            version
        ));
        Bus::global().publish(BusEvent::SessionUpdateStatus(
            SessionUpdateStatus::ReadyToReload {
                session_id,
                action: ClientMaintenanceAction::Update,
                version,
            },
        ));
        return Ok(());
    }

    // No TUI session is registered yet. Exec-ing from this background thread
    // would call exit(0) while the main thread is mid-terminal-init,
    // corrupting the console and breaking input in the replacement process.
    // The update is already installed on disk; the next startup's
    // binary-freshness check (maybe_reexec_to_fresher_binary) will re-exec
    // into the new binary.
    crate::logging::info(&format!(
        "Updated to {}. Binary installed; will take effect on next startup.",
        version
    ));
    Ok(())
}

pub fn run_update() -> Result<()> {
    if update::is_release_build() {
        update::print_centered("Checking GitHub for latest release...");
        match update::check_for_update_blocking() {
            Ok(Some(release)) => {
                update::print_centered(&format!(
                    "Downloading {} \u{2192} {}...",
                    crate::alphacode_build_meta::version(),
                    release.tag_name
                ));
                let _path =
                    update::download_and_install_blocking_with_progress(&release, |progress| {
                        update::print_centered(&format!(
                            "{} {}",
                            release.tag_name,
                            update::format_download_progress_bar(progress)
                        ));
                    })?;
                update::print_centered(&format!("✅ Updated to {}", release.tag_name));
                reload_server_after_update("installed update");
                update::print_centered("Restart alphacode to use the new version.");
                // `alphacode update` is usually run from a second terminal while
                // the TUI is still alive. That live session is the user's and
                // must NOT be killed; only orphaned handoff helpers left
                // behind by a dead parent are cleared.
                let sweep = sweep_other_alphacode_sessions();
                restore_terminal_after_cli_update();
                if sweep.terminated > 0 {
                    update::print_centered(&format!(
                        "Closed {} orphaned leftover alphacode process(es) and reset the terminal.",
                        sweep.terminated
                    ));
                }
                if sweep.left_running > 0 {
                    update::print_centered(&format!(
                        "{} other live alphacode session(s) left running. Restart them to pick up the update, or set ALPHACODE_FORCE_CLOSE_OTHER_SESSIONS=1 to close them.",
                        sweep.left_running
                    ));
                }
            }
            Ok(None) => {
                if repair_stale_shared_server_after_update_check() {
                    reload_server_after_update("repaired stale server target");
                }
                update::print_centered(&format!(
                    "Already up to date ({})",
                    crate::alphacode_build_meta::version()
                ));
            }
            Err(e) => {
                anyhow::bail!(
                    "Update check failed: {}",
                    update::summarize_update_error(&format!("{:#}", e))
                );
            }
        }
        return Ok(());
    }

    let repo_dir =
        get_repo_dir().ok_or_else(|| anyhow::anyhow!("Could not find alphacode repository"))?;

    update::print_centered(&format!(
        "Updating alphacode from {}...",
        repo_dir.display()
    ));

    update::print_centered("Pulling latest changes (fast-forward only)...");
    update::run_git_pull_ff_only(&repo_dir, true)?;

    update::print_centered("Building...");
    let build_status = crate::alphacode_base::platform::helper_command("cargo")
        .args(["build", "--release"])
        .current_dir(&repo_dir)
        .status()?;

    if !build_status.success() {
        anyhow::bail!("cargo build failed");
    }

    if let Err(e) = build::install_local_release(&repo_dir) {
        update::print_centered(&format!("Warning: install failed: {}", e));
    }

    let hash = ProcessCommand::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(&repo_dir)
        .output()?;

    let hash = String::from_utf8_lossy(&hash.stdout);
    update::print_centered(&format!("Successfully updated to {}", hash.trim()));

    Ok(())
}

fn repair_stale_shared_server_after_update_check() -> bool {
    match build::repair_stale_shared_server_channel() {
        Ok(build::SharedServerRepair::Repaired {
            previous,
            repaired_to,
        }) => {
            crate::logging::info(&format!(
                "update: repaired stale shared-server channel {:?} -> {}",
                previous, repaired_to
            ));
            update::print_centered(&format!(
                "Repaired stale server reload target: {}",
                repaired_to
            ));
            true
        }
        Ok(build::SharedServerRepair::AlreadyCurrent) => false,
        Err(error) => {
            crate::logging::warn(&format!(
                "update: failed to repair stale shared-server channel: {}",
                error
            ));
            false
        }
    }
}

fn reload_server_after_update(reason: &str) {
    let exe = build::client_update_candidate(false)
        .map(|(path, _)| path)
        .or_else(|| std::env::current_exe().ok());
    let Some(exe) = exe else {
        crate::logging::warn("update: could not find alphacode binary to reload stale server");
        return;
    };

    let output = crate::alphacode_base::platform::helper_command(&exe)
        .args(["--no-update", "server", "reload", "--force"])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            crate::logging::info(&format!(
                "update: requested server reload after {} via {:?}",
                reason, exe
            ));
        }
        Ok(output) => {
            crate::logging::warn(&format!(
                "update: server reload after {} failed with status {:?}: {}",
                reason,
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "update: failed to request server reload after {} via {:?}: {}",
                reason, exe, error
            ));
        }
    }
}

#[cfg(test)]
mod other_session_tests {
    use super::{OtherSessionAction, classify_other_session};

    #[test]
    fn live_other_session_is_left_running() {
        // Parent (its terminal/shell) alive, same binary: still not ours.
        assert_eq!(
            classify_other_session(false, false, Some(100), true, Some(true), false),
            OtherSessionAction::LeaveRunning
        );
    }

    #[test]
    fn orphaned_same_binary_leftover_is_terminated() {
        assert_eq!(
            classify_other_session(false, false, Some(100), false, Some(true), false),
            OtherSessionAction::Terminate
        );
    }

    #[test]
    fn unverifiable_or_different_binary_is_left_running() {
        // Unknown parent, unknown image, different image: fail safe.
        assert_eq!(
            classify_other_session(false, false, None, false, Some(true), false),
            OtherSessionAction::LeaveRunning
        );
        assert_eq!(
            classify_other_session(false, false, Some(100), false, None, false),
            OtherSessionAction::LeaveRunning
        );
        assert_eq!(
            classify_other_session(false, false, Some(100), false, Some(false), false),
            OtherSessionAction::LeaveRunning
        );
    }

    #[test]
    fn server_and_supervisor_are_never_targets_even_forced() {
        assert_eq!(
            classify_other_session(true, false, Some(100), false, Some(true), true),
            OtherSessionAction::LeaveRunning
        );
        assert_eq!(
            classify_other_session(false, true, Some(100), false, Some(true), true),
            OtherSessionAction::LeaveRunning
        );
    }

    #[test]
    fn explicit_force_closes_other_sessions() {
        assert_eq!(
            classify_other_session(false, false, Some(100), true, Some(true), true),
            OtherSessionAction::Terminate
        );
    }
}
