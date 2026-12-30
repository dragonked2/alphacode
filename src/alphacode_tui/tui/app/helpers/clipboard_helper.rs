//! Spawning external clipboard helpers (`wl-copy`, `xclip`, `xsel`).
//!
//! Kept out of `helpers.rs` so the clipboard-ownership contract has one home
//! and its tests live next to it.

/// Pipe `text` into an external clipboard helper (`wl-copy`, `xclip`, `xsel`)
/// and report whether it took ownership of the selection.
///
/// These helpers fork and stay alive to serve paste requests, so the caller
/// must not block on `wait()`: that would hang for as long as the clipboard is
/// owned, and this runs on the UI thread from copy keybindings where a stall is
/// felt directly as input lag. Instead poll briefly for an early failure (e.g.
/// no display server) so the remaining fallbacks still run, then treat a live
/// child as success and reap it in the background.
///
/// The stdin write gets the same treatment: it used to run inline, so a
/// helper that never read its stdin froze the UI thread forever once `text`
/// exceeded the pipe buffer. The write now runs on a detached thread and
/// only its outcome within the poll window is consulted; a write still in
/// flight at the deadline belongs to a live (or forked-owner) helper that
/// is consuming it, which is the success case, and the thread finishes it
/// in the background.
#[cfg(not(any(windows, target_os = "macos")))]
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn copy_via_clipboard_helper(program: &str, args: &[&str], text: &str) -> bool {
    use std::io::Write;

    let Ok(mut child) = crate::alphacode_base::platform::helper_command(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let payload = text.as_bytes().to_vec();
    let (write_tx, write_rx) = std::sync::mpsc::channel::<bool>();
    std::thread::spawn(move || {
        let wrote = stdin.write_all(&payload).is_ok();
        drop(stdin);
        let _ = write_tx.send(wrote);
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
    let mut write_outcome: Option<bool> = None;
    loop {
        if write_outcome.is_none() {
            match write_rx.try_recv() {
                Ok(wrote) => write_outcome = Some(wrote),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => write_outcome = Some(false),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if write_outcome == Some(false) {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                // Parent exited 0. Give the writer the rest of the poll
                // window to report: a helper that exited without reading
                // surfaces as a failed write (EPIPE) and must fall
                // through, while a write still draining at the deadline
                // belongs to a forked owner and counts as success.
                if write_outcome == Some(true) || std::time::Instant::now() >= deadline {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            // Exited nonzero (e.g. xclip with no DISPLAY): let the next
            // fallback try. The writer thread gets EPIPE and exits.
            Ok(Some(_)) => return false,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    // Still running: the helper became the selection owner,
                    // which is the success case.
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => return false,
        }
    }
}

/// Tests for the external clipboard-helper spawn path (issue #684). They use
/// ordinary coreutils instead of real clipboard tools so they pass on headless
/// CI: what matters is the contract (writes stdin, does not block on a
/// long-lived owner, reports failure for a nonzero exit or a missing binary).
#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod tests {
    use super::copy_via_clipboard_helper;

    #[test]
    fn helper_that_exits_successfully_counts_as_a_copy() {
        assert!(copy_via_clipboard_helper(
            "sh",
            &["-c", "cat >/dev/null; exit 0"],
            "hello"
        ));
    }

    #[test]
    fn helper_that_exits_nonzero_falls_through() {
        assert!(!copy_via_clipboard_helper("false", &[], "hello"));
    }

    #[test]
    fn missing_helper_binary_falls_through() {
        assert!(!copy_via_clipboard_helper(
            "alphacode-nonexistent-clipboard-helper",
            &[],
            "hello"
        ));
    }

    /// A helper that keeps running is the success case (it owns the selection),
    /// and must not block the UI thread for its whole lifetime.
    /// A helper that never reads stdin must not freeze the caller once
    /// the payload exceeds the pipe buffer (the write used to run inline
    /// on the UI thread).
    #[test]
    fn non_reading_helper_with_large_payload_does_not_block() {
        let payload = "x".repeat(1024 * 1024);
        let start = std::time::Instant::now();
        assert!(copy_via_clipboard_helper(
            "sh",
            &["-c", "sleep 30"],
            &payload
        ));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "spawn path blocked for {:?}",
            start.elapsed()
        );
    }

    /// A helper that exits nonzero immediately still falls through even
    /// with a payload too large for the pipe buffer.
    #[test]
    fn failing_helper_with_large_payload_falls_through() {
        let payload = "x".repeat(1024 * 1024);
        let start = std::time::Instant::now();
        assert!(!copy_via_clipboard_helper(
            "sh",
            &["-c", "exit 1"],
            &payload
        ));
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn long_lived_helper_counts_as_a_copy_without_blocking() {
        let start = std::time::Instant::now();
        assert!(copy_via_clipboard_helper(
            "sh",
            &["-c", "sleep 30"],
            "hello"
        ));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "spawn path blocked for {:?}",
            start.elapsed()
        );
    }
}

/// Runtime ordering tests for issue #684. `copy_to_clipboard` itself is
/// short-circuited under `cfg(test)` (it must never touch the developer's real
/// clipboard), so these exercise the same fallback chain it runs, using stub
/// helpers in a temporary directory. That pins the property that actually matters:
/// the first helper that takes ownership wins, and one that fails fast hands
/// off to the next instead of reporting a false success.
#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod ordering_tests {
    use super::copy_via_clipboard_helper;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    /// Same chain as the Linux arm of `copy_to_clipboard`, reporting which
    /// helper claimed the clipboard.
    fn first_helper_that_wins(stubs: &StubPath) -> Option<&'static str> {
        for (program, args) in [
            ("wl-copy", &[][..]),
            ("xclip", &["-selection", "clipboard"][..]),
            ("xsel", &["--clipboard", "--input"][..]),
        ] {
            let path = stubs.dir.path().join(program);
            if copy_via_clipboard_helper(&path.to_string_lossy(), args, "payload") {
                return Some(program);
            }
        }
        None
    }

    /// Only named stubs exist in this directory; missing helpers fail to spawn.
    struct StubPath {
        dir: tempfile::TempDir,
    }

    impl StubPath {
        fn with(stubs: &[(&str, &str)]) -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            for (name, body) in stubs {
                let path = dir.path().join(name);
                let mut file = std::fs::File::create(&path).expect("create stub");
                writeln!(file, "#!/bin/sh").expect("write stub");
                writeln!(file, "{body}").expect("write stub");
                drop(file);
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                    .expect("chmod stub");
            }
            Self { dir }
        }
    }

    /// Regression guard: adding the X11 helpers must not steal the Wayland path
    /// that already worked.
    #[test]
    fn wayland_still_wins_when_wl_copy_works() {
        let stubs = StubPath::with(&[("wl-copy", "cat > /dev/null; exit 0"), ("xclip", "exit 0")]);
        assert_eq!(first_helper_that_wins(&stubs), Some("wl-copy"));
    }

    /// The actual #684 scenario: no Wayland display, so wl-copy fails fast and
    /// xclip must take over instead of falling through to arboard.
    #[test]
    fn xclip_takes_over_when_wl_copy_fails() {
        let stubs = StubPath::with(&[
            ("wl-copy", "exit 1"),
            ("xclip", "cat > /dev/null; exit 0"),
            ("xsel", "exit 0"),
        ]);
        assert_eq!(first_helper_that_wins(&stubs), Some("xclip"));
    }

    #[test]
    fn xsel_takes_over_when_wl_copy_and_xclip_are_missing() {
        let stubs = StubPath::with(&[("xsel", "cat > /dev/null; exit 0")]);
        assert_eq!(first_helper_that_wins(&stubs), Some("xsel"));
    }

    /// With no working helper the chain must report failure, so the real
    /// `copy_to_clipboard` continues to arboard and then OSC 52 rather than
    /// showing a false "Copied" toast.
    #[test]
    fn no_working_helper_reports_failure_so_later_fallbacks_run() {
        let stubs = StubPath::with(&[
            ("wl-copy", "exit 1"),
            ("xclip", "exit 1"),
            ("xsel", "exit 1"),
        ]);
        assert_eq!(first_helper_that_wins(&stubs), None);
    }
}
