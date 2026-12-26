use super::*;

#[test]
fn detached_output_file_is_created_owner_only_and_never_appended() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let mode_of = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };

    // Fresh file: created 0600, not the umask default.
    let fresh = dir.path().join("fresh.out");
    let _file = open_detached_output(&fresh).expect("open fresh");
    assert_eq!(mode_of(&fresh), 0o600);

    // Pre-existing file (a task-id collision): opening must fail with
    // AlreadyExists so the caller reserves a fresh id, instead of
    // appending to another task's output.
    let existing = dir.path().join("existing.out");
    std::fs::write(&existing, "old").expect("seed file");
    let error = open_detached_output(&existing).expect_err("collision must fail");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(&existing).expect("read"), "old");
}

/// Run the detached wrapper with a small content cap, stdout/stderr
/// redirected to a fresh output file exactly as the reload-persist
/// path does, and return (exit code, file contents).
fn run_detached_wrapper(command: &str, content_cap: u64) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let output_path = dir.path().join("task.output");
    let stdout = open_detached_output(&output_path).expect("create output");
    let stderr = stdout.try_clone().expect("clone output");
    let mut cmd = build_detached_shell_wrapper_with_cap(command, None, content_cap);
    cmd.stdin(Stdio::null()).stdout(stdout).stderr(stderr);
    let status = cmd.status().expect("run wrapper");
    let contents = std::fs::read_to_string(&output_path).expect("read output");
    (status.code(), contents)
}

#[test]
fn detached_wrapper_preserves_output_and_exit_code_under_cap() {
    let (code, contents) = run_detached_wrapper("printf 'hello\\n'; printf 'warn\\n' >&2", 100);
    assert_eq!(code, Some(0));
    assert!(contents.contains("hello\n"), "{contents}");
    assert!(contents.contains("warn\n"), "{contents}");
    assert!(
        contents.contains("--- Command finished with exit code: 0 ---"),
        "{contents}"
    );
    assert!(!contents.contains("truncated"), "{contents}");

    let (code, contents) = run_detached_wrapper("echo oops >&2; exit 7", 100);
    assert_eq!(code, Some(7));
    assert!(contents.contains("oops"), "{contents}");
    assert!(
        contents.contains("--- Command finished with exit code: 7 ---"),
        "{contents}"
    );
}

#[test]
fn detached_wrapper_caps_output_drains_rest_and_still_completes() {
    // 100k of output against a 100-byte cap: the file keeps the head,
    // gains the truncation marker, and the command runs to completion
    // (no SIGPIPE death) with its real exit code recorded.
    let (code, contents) =
        run_detached_wrapper("yes ABCDEFGH | head -c 100000; printf 'after-cap\\n'", 100);
    assert_eq!(code, Some(0));
    assert!(
        contents.len() <= 100 + DETACHED_OUTPUT_TRUNCATION_MARKER.len() + 64,
        "capped file too large: {} bytes",
        contents.len()
    );
    assert!(contents.starts_with("ABCDEFGH\n"), "{contents}");
    assert!(contents.contains("detached output truncated"), "{contents}");
    assert!(
        contents.contains("--- Command finished with exit code: 0 ---"),
        "{contents}"
    );
    // Output past the cap is discarded, not retained.
    assert!(!contents.contains("after-cap"), "{contents}");
}

#[test]
fn detached_wrapper_exact_cap_output_is_not_marked_truncated() {
    let (code, contents) = run_detached_wrapper("printf 'x%.0s' $(seq 1 100)", 100);
    assert_eq!(code, Some(0));
    assert!(!contents.contains("truncated"), "{contents}");
    // The status line has an 'x' of its own ("exit code"), so count the head.
    let output_len = contents.chars().take_while(|c| *c == 'x').count();
    assert_eq!(output_len, 100, "{contents}");
}

#[test]
fn detached_wrapper_write_failure_reports_failure_not_completion() {
    // /dev/full makes every write fail with ENOSPC, standing in for a
    // full output filesystem: a command that itself succeeds must not
    // be reported as a clean completion when its output could not be
    // written.
    let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
        return;
    };
    let mut cmd = build_detached_shell_wrapper_with_cap("printf 'hello\\n'", None, 100);
    cmd.stdin(Stdio::null()).stdout(full).stderr(Stdio::null());
    let status = cmd.status().expect("run wrapper");
    assert_eq!(status.code(), Some(1));
}
