//! Terminal launch.
use super::*;

/// Spawn a new terminal window that resumes a alphacode session.
/// Returns Ok(true) if a terminal was successfully launched, Ok(false) if no terminal found.
pub(super) fn resume_invocation_args(session_id: &str, socket: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--fresh-spawn".to_string(),
        "--resume".to_string(),
        session_id.to_string(),
    ];
    if let Some(socket) = socket.filter(|s| !s.trim().is_empty()) {
        args.push("--socket".to_string());
        args.push(socket.to_string());
    }
    args
}

pub(super) fn command_display(program: &Path, args: &[String]) -> String {
    std::iter::once(program.to_string_lossy().to_string())
        .chain(args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(in crate::alphacode_tui::tui::app) fn build_resume_command(
    target: &ResumeTarget,
    socket: Option<&str>,
) -> (PathBuf, Vec<String>, String) {
    match target {
        ResumeTarget::AlphacodeSession { session_id } => {
            let exe = launch_client_executable();
            let args = resume_invocation_args(session_id, socket);
            let title = resumed_window_title(session_id);
            (exe, args, title)
        }
        ResumeTarget::ClaudeCodeSession { session_id, .. } => {
            let exe = launch_client_executable();
            let imported_id = crate::import::imported_claude_code_session_id(session_id);
            let args = resume_invocation_args(&imported_id, socket);
            let title = format!(
                "🧵 Claude Code {}",
                crate::alphacode_core::util::truncate_str(session_id, 8)
            );
            (exe, args, title)
        }
        ResumeTarget::CodexSession { session_id, .. } => {
            let exe = launch_client_executable();
            let imported_id = crate::import::imported_codex_session_id(session_id);
            let args = resume_invocation_args(&imported_id, socket);
            let title = format!(
                "🧠 Codex {}",
                crate::alphacode_core::util::truncate_str(session_id, 8)
            );
            (exe, args, title)
        }
        ResumeTarget::PiSession { session_path } => {
            let exe = launch_client_executable();
            let imported_id = crate::import::imported_pi_session_id(session_path);
            let args = resume_invocation_args(&imported_id, socket);
            let title = format!(
                "π Pi {}",
                Path::new(session_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("session")
            );
            (exe, args, title)
        }
        ResumeTarget::OpenCodeSession { session_id, .. } => {
            let exe = launch_client_executable();
            let imported_id = crate::import::imported_opencode_session_id(session_id);
            let args = resume_invocation_args(&imported_id, socket);
            let title = format!(
                "◌ OpenCode {}",
                crate::alphacode_core::util::truncate_str(session_id, 8)
            );
            (exe, args, title)
        }
        ResumeTarget::CursorSession { session_id, .. } => {
            let exe = launch_client_executable();
            let imported_id = crate::import::imported_cursor_session_id(session_id);
            let args = resume_invocation_args(&imported_id, socket);
            let title = format!(
                "▮ Cursor {}",
                crate::alphacode_core::util::truncate_str(session_id, 8)
            );
            (exe, args, title)
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn resume_target_manual_command(
    target: &ResumeTarget,
    socket: Option<&str>,
) -> String {
    let (exe, args, _) = build_resume_command(target, socket);
    command_display(&exe, &args)
}

pub(super) fn spawn_command_in_new_terminal(
    program: &Path,
    args: &[String],
    title: &str,
    cwd: &Path,
) -> anyhow::Result<bool> {
    if cfg!(test) {
        // Never launch real terminal windows from unit tests. Server-event
        // handlers (e.g. SplitResponse) call this with current_exe(), which in
        // tests is the libtest harness and would pop up a broken window.
        return Ok(false);
    }
    let command = crate::terminal_launch::TerminalCommand::new(program, args.to_vec())
        .title(title.to_string());
    crate::terminal_launch::spawn_command_in_new_terminal(&command, cwd)
}

pub(in crate::alphacode_tui::tui::app) fn spawn_resume_target_in_new_terminal(
    target: &ResumeTarget,
    cwd: &Path,
    socket: Option<&str>,
) -> anyhow::Result<bool> {
    let (program, args, title) = build_resume_command(target, socket);
    spawn_command_in_new_terminal(&program, &args, &title, cwd)
}

/// Build the terminal command used to spawn a brand-new alphacode session.
/// Split from `spawn_fresh_session_in_new_terminal` so tests can verify the
/// invocation without launching a window.
pub(super) fn build_fresh_session_command(
    socket: Option<&str>,
) -> crate::terminal_launch::TerminalCommand {
    let exe = launch_client_executable();
    let mut args = vec!["--fresh-spawn".to_string()];
    if let Some(socket) = socket.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--socket".to_string());
        args.push(socket.to_string());
    }
    crate::terminal_launch::TerminalCommand::new(&exe, args)
        .title(format!(
            "{} \u{00b7} new session",
            crate::alphacode_brand::DISPLAY_NAME
        ))
        .kind("new-terminal")
        .fresh_spawn()
}

/// Spawn a brand-new alphacode session in a new terminal window, staying on the
/// same server socket when one is configured. Returns Ok(true) when a terminal
/// was launched, Ok(false) when no supported terminal was found.
pub(in crate::alphacode_tui::tui::app) fn spawn_fresh_session_in_new_terminal(
    cwd: &Path,
) -> anyhow::Result<bool> {
    if cfg!(test) {
        // Never launch real terminal windows from unit tests.
        return Ok(false);
    }
    let socket = std::env::var("ALPHACODE_SOCKET").ok();
    let command = build_fresh_session_command(socket.as_deref());
    crate::terminal_launch::spawn_command_in_new_terminal(&command, cwd)
}

#[cfg(unix)]
pub(in crate::alphacode_tui::tui::app) fn spawn_in_new_terminal(
    exe: &Path,
    session_id: &str,
    cwd: &Path,
    socket: Option<&str>,
) -> anyhow::Result<bool> {
    let title = resumed_window_title(session_id);
    let args = resume_invocation_args(session_id, socket);
    spawn_command_in_new_terminal(exe, &args, &title, cwd)
}

#[cfg(not(unix))]
pub(in crate::alphacode_tui::tui::app) fn spawn_in_new_terminal(
    _exe: &Path,
    _session_id: &str,
    _cwd: &Path,
    _socket: Option<&str>,
) -> anyhow::Result<bool> {
    Ok(false)
}
