//! Reload helper.
use super::*;

/// Last-resort predecessor wait used when the fast Windows wait primitive is
/// unavailable.
///
/// `WaitForSingleObject` needs `SYNCHRONIZE` on the process handle, and some
/// handles cannot be opened with it (protected processes, restricted tokens,
/// policy-filtered access). None of those conditions prove the predecessor is
/// still running, so treating them as fatal aborted the reload and left the
/// client waiting on a handoff that would never come. Polling liveness with the
/// same bounded budget as the blocking wait preserves the guarantee the helper
/// exists for: the replacement is never started while the predecessor may still
/// own the named-pipe endpoint.
#[cfg(windows)]
pub(super) fn wait_for_predecessor_exit_by_polling(
    pid: u32,
    mark_spoken: &impl Fn(),
    trace: &impl Fn(&str),
    mark_failed: &impl Fn(String),
) -> Result<()> {
    // Same 30-second ceiling as the blocking wait, in 50ms steps.
    const BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
    const STEP: std::time::Duration = std::time::Duration::from_millis(50);
    let started = std::time::Instant::now();
    while started.elapsed() < BUDGET {
        if !crate::platform::is_process_running(pid) {
            mark_spoken();
            trace("Parent process exited (polled).");
            return Ok(());
        }
        std::thread::sleep(STEP);
    }
    let detail = format!("reload helper timed out waiting for predecessor pid {pid} to exit");
    mark_spoken();
    trace(&detail);
    mark_failed(detail.clone());
    Err(anyhow::anyhow!(detail))
}

/// Detached reload helper: waits for the parent process to exit, then execs
/// into the target binary. This solves the Windows problem where the running
/// executable cannot be replaced in-place.
pub(super) fn run_reload_helper(args: &Args) -> Result<()> {
    let target = args
        .reload_target
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("--reload-target is required for reload helper"))?;
    let target_path = std::path::PathBuf::from(target);
    let server_mode = matches!(&args.command, Some(Command::Serve { .. }));
    let session_id = args.resume.as_deref().unwrap_or("");
    let parent_pid = args.parent_pid;

    // In client mode this helper shares the console with the TUI that spawned
    // it, and the spawn happens *before* that TUI tears its terminal down. Any
    // output printed while we wait therefore lands on top of a live alternate
    // screen and corrupts it. Stay silent until the predecessor is gone; after
    // that the console is ours and diagnostics are worth showing. Server mode
    // has no console to scribble on, so it logs freely throughout.
    let speaking = std::sync::atomic::AtomicBool::new(server_mode);
    let trace = |message: &str| {
        if speaking.load(std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[reload-helper] {message}");
        }
    };
    let mark_spoken = || speaking.store(true, std::sync::atomic::Ordering::Relaxed);

    trace(&format!(
        "Waiting for parent pid={} to exit before launching {:?}...",
        parent_pid.unwrap_or(0),
        target_path
    ));

    let mark_failed = |detail: String| {
        if let Some(state) = crate::alphacode_app_core::server::recent_reload_state(
            std::time::Duration::from_secs(60),
        ) {
            crate::alphacode_app_core::server::write_reload_state(
                &state.request_id,
                &state.hash,
                crate::alphacode_app_core::server::ReloadPhase::Failed,
                Some(detail),
            );
        }
    };

    // Wait for the parent process to exit by polling.
    if let Some(pid) = parent_pid {
        #[cfg(windows)]
        {
            use std::ffi::c_void;
            type Handle = *mut c_void;
            type Dword = u32;
            const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
            // `WaitForSingleObject` is a *synchronization* call: it requires
            // SYNCHRONIZE on the handle. Opening with query rights alone makes
            // every wait fail with ERROR_ACCESS_DENIED, which used to abort the
            // whole handoff and strand the client on "waiting for reload".
            const SYNCHRONIZE: Dword = 0x0010_0000;
            const WAIT_OBJECT_0: Dword = 0;
            const WAIT_FAILED: Dword = 0xFFFF_FFFF;
            const ERROR_INVALID_PARAMETER: i32 = 87;

            unsafe extern "system" {
                fn OpenProcess(access: Dword, inherit: i32, pid: Dword) -> Handle;
                fn WaitForSingleObject(handle: Handle, ms: Dword) -> Dword;
                fn CloseHandle(handle: Handle) -> i32;
            }

            unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid);
                if !handle.is_null() {
                    // Wait up to 30 seconds; never launch the replacement while
                    // the predecessor may still own the named-pipe endpoint.
                    let wait_result = WaitForSingleObject(handle, 30_000);
                    CloseHandle(handle);
                    if wait_result == WAIT_OBJECT_0 {
                        mark_spoken();
                        trace("Parent process exited.");
                    } else if wait_result == WAIT_FAILED {
                        // A wait primitive that cannot be used is a limitation
                        // of this handle, not proof the predecessor is still
                        // alive. Falling back to bounded liveness polling keeps
                        // the handoff working instead of aborting it.
                        let error = std::io::Error::last_os_error();
                        trace(&format!(
                            "WaitForSingleObject unavailable for pid {pid} ({error}); falling back to liveness polling"
                        ));
                        wait_for_predecessor_exit_by_polling(
                            pid,
                            &mark_spoken,
                            &trace,
                            &mark_failed,
                        )?;
                    } else {
                        let detail = format!(
                            "reload helper timed out waiting for predecessor pid {pid} to exit"
                        );
                        mark_spoken();
                        trace(&detail);
                        mark_failed(detail.clone());
                        return Err(anyhow::anyhow!(detail));
                    }
                } else {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER) {
                        // Process not found — already exited.
                        mark_spoken();
                        trace("Parent process not found (already exited).");
                    } else {
                        // Access denied and other failures do not prove that the
                        // predecessor exited. Starting now would reintroduce the
                        // split-brain named-pipe race this helper prevents, so
                        // fall back to bounded liveness polling rather than
                        // abandoning the reload.
                        trace(&format!(
                            "OpenProcess could not synchronize on predecessor pid {pid} ({error}); falling back to liveness polling"
                        ));
                        wait_for_predecessor_exit_by_polling(
                            pid,
                            &mark_spoken,
                            &trace,
                            &mark_failed,
                        )?;
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            // On Unix, use kill(pid, 0) to check if the process is alive.
            for _ in 0..300 {
                if !crate::platform::is_process_running(pid) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if crate::platform::is_process_running(pid) {
                let detail =
                    format!("reload helper timed out waiting for predecessor pid {pid} to exit");
                mark_spoken();
                trace(&detail);
                mark_failed(detail.clone());
                return Err(anyhow::anyhow!(detail));
            }
        }
    } else {
        // No parent PID provided; wait a fixed duration as fallback.
        mark_spoken();
        trace("No parent PID, waiting 2 seconds...");
        std::thread::sleep(std::time::Duration::from_secs(2));
    }

    // The predecessor is gone and the console is ours again, so from here on it
    // is safe to report what we are launching.
    mark_spoken();
    let mut cmd = ProcessCommand::new(&target_path);
    cmd.arg("--no-update");
    if server_mode {
        let socket = args.socket.as_deref().ok_or_else(|| {
            let detail = "server reload helper requires --socket".to_string();
            mark_failed(detail.clone());
            anyhow::anyhow!(detail)
        })?;
        trace(&format!(
            "Launching replacement server {:?} on socket {}",
            target_path, socket
        ));
        cmd.args(
            super::super::server_spawn::ServerSpawnArgs {
                socket: Some(std::path::Path::new(socket)),
                ..Default::default()
            }
            .argv()?,
        );
    } else {
        trace(&format!(
            "Launching {:?} with --resume {} --no-update",
            target_path, session_id
        ));
        cmd.arg("--resume").arg(session_id);
    }
    cmd.env_remove("ALPHACODE_READY_FD")
        .current_dir(std::env::current_dir().unwrap_or_else(|_| {
            target_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf()
        }));

    // Only the server replacement is a background process that must not hold
    // the console. The client replacement is the interactive TUI and has to
    // inherit the real stdio handles: launched with nulled stdin it comes up
    // with no input source at all, so the restarted session renders but every
    // keystroke goes nowhere. That is the "update finished, now I cannot type"
    // report, and it only ever shows up on the Windows auto-update restart
    // path because that is the only path routed through this helper.
    //
    // Inheriting the handles is necessary but not sufficient: the process must
    // also be *attached to a console*, or its input buffer is unreachable even
    // though stdout still points at one. That attachment is inherited from this
    // helper, which is why the client helper is spawned console-preserving
    // rather than detached.
    let err = if server_mode {
        // This helper was itself spawned detached (CREATE_NO_WINDOW |
        // DETACHED_PROCESS), so it owns no console. The replacement server is a
        // console-subsystem binary, and Windows allocates a *new visible
        // console window* for a console program started without one. That is
        // the burst of flashing windows seen during a reload: one per spawn.
        // CREATE_NO_WINDOW gives the daemon no console at all, which is what a
        // background server needs — it logs to a file, never to a terminal.
        crate::platform::hide_helper_console(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The server replacement is a detached daemon; nothing waits on this
        // helper, so it must not linger as the new daemon's parent.
        crate::platform::replace_process(&mut cmd)
    } else {
        // The client replacement is the interactive TUI. Wait for it so the
        // shell keeps waiting for the whole session instead of printing its
        // prompt next to a TUI that is also reading the console
        // ("update finished, now I cannot type").
        crate::platform::replace_process_wait(&mut cmd)
    };
    let detail = format!("failed to launch reload target {:?}: {}", target_path, err);
    mark_failed(detail.clone());
    Err(anyhow::anyhow!(detail))
}
