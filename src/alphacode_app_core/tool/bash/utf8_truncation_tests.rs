#[cfg(any(windows, unix))]
use super::build_shell_command;
use super::{
    ActivityTracker, DEFAULT_AUTO_BACKGROUND_IDLE_MS, DEFAULT_TIMEOUT_MS,
    MAX_CAPTURED_STREAM_BYTES, MAX_OUTPUT_LEN, MAX_TIMEOUT_MS, MIN_AUTO_BACKGROUND_IDLE_MS,
    auto_background_idle, command_is_server_lifetime, read_stream_capped_tracked, truncate_middle,
};
use super::{BashTool, Tool, ToolContext, format_command_output, read_stream_capped};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Regression: a pipeline whose *first* stage failed reported success.
///
/// `curl … | grep … | head` exits 0 whenever `head` succeeds, so a failed
/// connection or an empty grep looked identical to success and the tool
/// printed a bare "ok". A real session built a conclusion on exactly that.
#[test]
fn pipefail_wrapper_is_prepended_to_the_command() {
    let wrapped = super::with_pipefail("echo hi | grep hi");
    assert!(
        wrapped.starts_with("set -o pipefail"),
        "the wrapper must enable pipefail before the user command: {wrapped}"
    );
    assert!(
        wrapped.ends_with("echo hi | grep hi"),
        "the user command must be passed through unmodified: {wrapped}"
    );
}

/// On the cmd.exe fallback there is no `pipefail`, so an empty success from
/// a pipeline must be labelled unverified rather than reported as "ok".
#[test]
fn empty_pipeline_success_is_marked_unverified() {
    assert!(super::pipeline_success_is_unverified(
        "curl -s u | grep x | head",
        true,
        Some(0)
    ));
    // A non-pipeline command's empty success is genuine.
    assert!(!super::pipeline_success_is_unverified(
        "true",
        true,
        Some(0)
    ));
    // A nonzero status is already reported as a failure.
    assert!(!super::pipeline_success_is_unverified(
        "a | b",
        true,
        Some(1)
    ));
    // Real output needs no caveat.
    assert!(!super::pipeline_success_is_unverified(
        "a | b",
        false,
        Some(0)
    ));
}

/// A background run must resume the agent that launched it. The regression
/// was silent: the command finished, the status file said `completed`, and
/// the session stayed idle until someone pressed Alt+B.
#[test]
fn background_runs_wake_the_agent_by_default() {
    assert!(
        super::wake_for_background_run(None, Some(true)),
        "run_in_background must imply wake so completion resumes the agent"
    );
    // An explicit wake still opts in on its own.
    assert!(super::wake_for_background_run(Some(true), None));
    assert!(super::wake_for_background_run(Some(true), Some(false)));
    // Foreground runs never wake, and neither does an explicit opt-out.
    assert!(!super::wake_for_background_run(None, None));
    assert!(!super::wake_for_background_run(Some(false), Some(true)));
    assert!(super::automatic_background_wake(
        None,
        super::super::ToolExecutionMode::AgentTurn
    ));
    assert!(!super::automatic_background_wake(
        Some(false),
        super::super::ToolExecutionMode::AgentTurn
    ));
    assert!(!super::automatic_background_wake(
        None,
        super::super::ToolExecutionMode::Direct
    ));
    let limit = Duration::from_secs(30);
    assert!(!super::idle_handoff_due(limit, limit, true));
    assert!(super::idle_handoff_due(limit, limit, false));
    assert!(!super::idle_handoff_due(limit, Duration::ZERO, false));
}

#[tokio::test]
async fn timed_handoff_keeps_result_and_wakes_agent() {
    // This test drives the process-global background manager, and
    // `BackgroundTaskManager::global()` latches its task directory from
    // `ALPHACODE_RUNTIME_DIR` on first construction. Sibling tests
    // (`server::client_disconnect_cleanup`, `server::client_session_tests::reload`)
    // point that variable at a `TempDir` and drop the directory when the test
    // body ends — under the default parallel harness that drop can delete the
    // tree this test's status file lives in between the synchronous initial
    // write and a later `status()` read, so `status()` returns `None` and the
    // `.expect("task remains available")` below fires. Isolated runs never see
    // it, which is why the full-suite failure looks random. Taking the same
    // global env lock those tests hold while they swap and drop the variable
    // (and whose guard outlives their `TempDir`) removes the window entirely.
    let _guard = crate::storage::lock_test_env();
    #[cfg(windows)]
    let command = "powershell -NoProfile -Command \"Start-Sleep -Milliseconds 800; Write-Output BACKGROUND_TEST_OK\"";
    #[cfg(not(windows))]
    let command = "sleep 1; printf BACKGROUND_TEST_OK";
    let output = BashTool::new()
        .execute(
            json!({"command": command, "timeout": 50}),
            ToolContext {
                session_id: "bash-handoff-regression".into(),
                message_id: "message".into(),
                tool_call_id: "handoff".into(),
                working_dir: None,
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: super::super::ToolExecutionMode::AgentTurn,
            },
        )
        .await
        .expect("handoff succeeds");
    let task_id = output
        .metadata
        .as_ref()
        .and_then(|m| m.get("task_id"))
        .and_then(|id| id.as_str())
        .expect("background task id");
    let manager = crate::background::global();
    let status = manager.status(task_id).await.expect("registered task");
    assert!(
        status.wake,
        "automatic handoff must wake the originating agent"
    );
    // Windows CI runs this binary with --test-threads=4 on a shared runner,
    // where a cold `powershell -NoProfile` start plus the OS scheduler can
    // take well over the one-second fixture delay. The assertion is that
    // the handoff completes and keeps its result, not that it completes
    // within a fixed slice, so wait generously. The deadline still bounds
    // the test if the task genuinely never finishes.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let status = manager
            .status(task_id)
            .await
            .expect("task remains available");
        if !matches!(
            status.status,
            crate::alphacode_app_core::bus::BackgroundTaskStatus::Running
        ) {
            assert!(matches!(
                status.status,
                crate::alphacode_app_core::bus::BackgroundTaskStatus::Completed
            ));
            let path = output.metadata.as_ref().unwrap()["output_file"]
                .as_str()
                .unwrap();
            assert!(
                tokio::fs::read_to_string(path)
                    .await
                    .unwrap()
                    .contains("BACKGROUND_TEST_OK")
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "background task did not finish"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_shell_captures_python_output_as_utf8() {
    let output = build_shell_command("python -c \"print(chr(0x2192) + chr(0x2630))\"")
        .output()
        .await
        .expect("Python fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8(output.stdout).unwrap().contains("→☰"));
}

#[cfg(windows)]
#[test]
fn windows_store_bash_alias_is_not_treated_as_git_bash() {
    use std::path::Path;
    assert!(crate::alphacode_base::platform::is_wsl_bash_shim(
        Path::new(r"C:\Users\runner\AppData\Local\Microsoft\WindowsApps\bash.exe")
    ));
    assert!(crate::alphacode_base::platform::is_wsl_bash_shim(
        Path::new(r"C:\Windows\System32\bash.exe")
    ));
    assert!(!crate::alphacode_base::platform::is_wsl_bash_shim(
        Path::new(r"C:\Program Files\Git\bin\bash.exe")
    ));
}

#[tokio::test]
async fn reported_diagnostic_echo_returns_real_tool_output() {
    let output = BashTool::new()
        .execute(
            json!({"command":"echo DIAGNOSTIC_TEST_OK", "timeout":10000}),
            ToolContext {
                session_id: "bash-reported-diagnostic".into(),
                message_id: "message".into(),
                tool_call_id: "diagnostic".into(),
                working_dir: None,
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: super::super::ToolExecutionMode::Direct,
            },
        )
        .await
        .expect("diagnostic command completes");
    let rendered = format!("{output:?}");
    assert!(rendered.contains("DIAGNOSTIC_TEST_OK"), "{rendered}");
    assert!(!rendered.contains("session interrupted"));
}

#[tokio::test]
async fn empty_command_is_rejected_before_spawn() {
    let error = BashTool::new()
        .execute(
            json!({"command": "   "}),
            ToolContext {
                session_id: "bash-empty-command-test".to_string(),
                message_id: "message".to_string(),
                tool_call_id: "tool".to_string(),
                working_dir: None,
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: super::super::ToolExecutionMode::Direct,
            },
        )
        .await
        .expect_err("blank shell command should not spawn a process");
    assert!(error.to_string().contains("non-empty `command`"));
}

/// Recovering `command` from a loosely-shaped payload.
///
/// These are the shapes a model actually emits, and each one used to fail
/// with the same unhelpful "missing field `command`" even though a usable
/// command was right there.
#[test]
fn command_is_recovered_from_loosely_shaped_payloads() {
    // The aliases the schema already advertises.
    assert_eq!(
        super::super::coerce_command_field(&json!({"cmd": "ls -la"}), "bash").unwrap(),
        "ls -la"
    );
    assert_eq!(
        super::super::coerce_command_field(&json!({"shell": "ls -la"}), "bash").unwrap(),
        "ls -la"
    );
    // A capitalised key. The old alias scan was case-sensitive.
    assert_eq!(
        super::super::coerce_command_field(&json!({"Command": "ls -la"}), "bash").unwrap(),
        "ls -la"
    );
    // A bare string payload.
    assert_eq!(
        super::super::coerce_command_field(&json!("ls -la"), "bash").unwrap(),
        "ls -la"
    );
    // The documented key still wins over an alias.
    assert_eq!(
        super::super::coerce_command_field(&json!({"command": "real", "cmd": "alias"}), "bash")
            .unwrap(),
        "real"
    );
}

/// The single-string fallback that `coerce_text_arg` allows would be
/// actively dangerous here, because `BashInput` has other string fields.
///
/// Executing `intent` or `justification` as a shell line is how a
/// description of what to do turns into a command that does it.
#[test]
fn descriptive_fields_are_never_executed_as_the_command() {
    for payload in [
        json!({"intent": "clean up the tmp directory"}),
        json!({"justification": "the user asked for a cleanup"}),
        json!({"intent": "list files"}),
    ] {
        let error = super::super::coerce_command_field(&payload, "bash")
            .expect_err("a descriptive field must not become the command");
        assert!(
            error.to_string().contains("missing field `command`"),
            "unexpected error for {payload}: {error}"
        );
    }
}

/// An empty argument object is unrecoverable — but the error must still be
/// actionable and command-shaped rather than pointing at a file path.
#[test]
fn a_truly_empty_call_gets_a_command_shaped_error() {
    let error = super::super::coerce_command_field(&json!({}), "bash").unwrap_err();
    let message = error.to_string();
    assert!(message.contains("missing field `command`"), "{message}");
    assert!(
        message.contains("ls -la"),
        "the fix-it line must show a command: {message}"
    );
    assert!(
        !message.contains("/path/to/file"),
        "a file-path example is wrong for bash: {message}"
    );
}

#[test]
fn format_command_output_truncates_on_utf8_boundary() {
    let input = format!("{}é", "a".repeat(29_999));
    // `Some(0)` leaves the string free of trailing status text. With `None`
    // the signal-failure verdict is appended *after* the retained tail by
    // design, so the check for the last character uses a clean exit.
    let output = format_command_output(input.clone(), Some(0));
    // The marker must still signal that the original bytes are no longer
    // recoverable from this string. Truncation keeps both ends, so the
    // multi-byte 'é' at the very end is part of the retained tail: a cut
    // that split it would put invalid UTF-8 in the result.
    assert!(
        output.contains("[Output truncated:"),
        "expected truncation marker in: {output:?}"
    );
    assert!(output.starts_with('a'), "head lost: {output:?}");
    assert!(
        output.ends_with('é'),
        "tail (multi-byte char) must survive: {output:?}"
    );

    // A `None` exit code appends the signal verdict after the tail; the
    // multi-byte char must still be intact in front of it.
    let signalled = format_command_output(input, None);
    assert!(signalled.contains('é'), "tail mangled: {signalled:?}");
    assert!(
        signalled.ends_with("FAILED]"),
        "signal verdict missing: {signalled:?}"
    );
}

/// Truncation must keep the *end* of a long run. The verdict line lives
/// there (`test result: ok. 24 passed; 0 failed`) and a head-only cut hid
/// it, which is why a long command looked like it produced nothing
/// conclusive.
#[test]
fn truncation_preserves_the_tail_verdict() {
    let verdict = "test result: ok. 24 passed; 0 failed; 0 ignored";
    let body = "x".repeat(MAX_OUTPUT_LEN * 2);
    let output = format_command_output(format!("{body}\n{verdict}\n"), None);
    assert!(
        output.contains(verdict),
        "tail verdict was cut from truncated output"
    );
    assert!(output.contains("[Output truncated:"));
    assert!(output.contains("omitted from the middle"));
}

/// The head must survive too, and the marker must name how much vanished so
/// the caller can judge what it is missing.
#[test]
fn truncation_keeps_the_head_and_reports_the_gap() {
    let input: String = (0..4000).map(|i| format!("line {i}\n")).collect();
    let output = format_command_output(input, None);
    assert!(output.contains("[Output truncated:"), "{output}");
    assert!(output.starts_with("line 0"), "head lost: {output}");
    assert!(
        output.contains("chars (") && output.contains("lines) omitted"),
        "marker must name the removed byte and line count: {output}"
    );
}

/// Neither cut may split a multi-byte character. These cuts land mid-sequence
/// by construction; a split would produce invalid UTF-8 and mangle output.
#[test]
fn truncate_middle_never_splits_a_multibyte_char() {
    let text = "\u{2192}".repeat(4000); // 3-byte chars: cuts land mid-char
    let out = truncate_middle(&text, 1000, 1000);
    assert!(std::str::from_utf8(out.as_bytes()).is_ok());
    assert!(out.starts_with('\u{2192}'), "head corrupted");
    assert!(out.ends_with('\u{2192}'), "tail corrupted");
    assert!(out.contains("omitted from the middle"));
}

/// Auto-backgrounding exists so an autonomous session is never blocked on a
/// silent command waiting for a human to press Alt+B. The policy must be
/// individually testable: server-lifetime tooling has to stay exempt, and the
/// idle window must never be so small that it detaches ordinary work.
#[test]
fn auto_background_policy_is_conservative() {
    let default_idle = auto_background_idle();
    assert!(default_idle >= Duration::from_millis(MIN_AUTO_BACKGROUND_IDLE_MS));
    assert!(default_idle <= Duration::from_millis(DEFAULT_AUTO_BACKGROUND_IDLE_MS));

    for command in [
        "alphacode auto-poke --once",
        "tail -f /tmp/a.log",
        "docker logs -f api",
        "cargo watch -x test",
    ] {
        assert!(
            command_is_server_lifetime(command),
            "{command} should be exempt from auto-backgrounding"
        );
    }
    for command in [
        "cargo build --release",
        "npm test",
        "git status",
        "nuclei -l hosts",
    ] {
        assert!(
            !command_is_server_lifetime(command),
            "{command} should remain eligible for auto-backgrounding"
        );
    }
}

/// The tracker is shared between the reader tasks and the supervisor, so a
/// clone must observe the same clock and a record must reset the idle
/// measurement rather than only advancing it.
#[test]
fn activity_tracker_measures_silence_from_last_output() {
    let mut tracker = ActivityTracker::new();
    tracker.origin -= Duration::from_secs(1);
    let clone = tracker.clone();
    assert!(tracker.idle() >= Duration::from_secs(1));

    let earliest_record = tracker.origin.elapsed().as_millis() as u64;
    tracker.record();
    let latest_record = tracker.origin.elapsed().as_millis() as u64;
    let recorded = clone.last_activity_ms.load(Ordering::Relaxed);
    assert!((earliest_record..=latest_record).contains(&recorded));
}

/// Both streams must feed the tracker: a command that only writes to stderr
/// is still making progress and must not be detached.
#[tokio::test]
async fn tracked_reader_marks_activity_on_every_stream() {
    let mut tracker = ActivityTracker::new();
    tracker.origin -= Duration::from_secs(1);
    let mut reader = std::io::Cursor::new(b"partial progress\n".to_vec());
    let captured = read_stream_capped_tracked(&mut reader, 1024, tracker.clone(), None).await;
    assert_eq!(captured, "partial progress\n");
    assert!(
        tracker.last_activity_ms.load(Ordering::Relaxed) >= 1_000,
        "reader output must refresh activity"
    );
}

/// Heartbeat timeout only applies after an explicit progress/checkpoint marker.
/// Normal long-running commands (cargo build/test) emit output but no marker and
/// must not be killed by the heartbeat watchdog.
#[test]
fn heartbeat_timeout_requires_explicit_marker() {
    let mut tracker = ActivityTracker::new();
    tracker.origin -= Duration::from_secs(120);
    assert!(
        tracker.heartbeat_idle().is_none(),
        "no marker seen means no heartbeat enforcement"
    );

    let mut carry = String::new();
    tracker.heartbeat_lines(&mut carry, "ALPHACODE_PROGRESS {\"message\":\"step\"}\n");
    let idle = tracker
        .heartbeat_idle()
        .expect("marker seen should enable heartbeat enforcement");
    assert!(idle < Duration::from_secs(5));
}

/// A real build needs a long budget, and the cap must not sit *below* the
/// default: that made an explicit `timeout` unable to extend anything, which
/// is what killed 10-minute test runs at 600s.
#[test]
fn timeout_default_and_cap_allow_a_real_build() {
    const { assert!(DEFAULT_TIMEOUT_MS >= 1_200_000) }; // at least 20 minutes
    const { assert!(MAX_TIMEOUT_MS >= DEFAULT_TIMEOUT_MS) };
    // A request above the old 600_000 ceiling must now survive intact.
    let requested = 1_400_000u64;
    assert_eq!(requested.min(MAX_TIMEOUT_MS), requested);
}

/// The capture cap is the whole point of `read_stream_capped`: output past
/// it can never reach the model, so it must not be retained.
#[tokio::test]
async fn read_stream_capped_keeps_only_the_prefix() {
    let payload = "x".repeat(64 * 1024);
    let mut reader = std::io::Cursor::new(payload.into_bytes());
    let captured = read_stream_capped(&mut reader, 1024).await;
    assert_eq!(captured.len(), 1024);
    assert_eq!(captured, "x".repeat(1024));
}

/// Draining past the cap is what stops a chatty child from blocking forever
/// on a full pipe. If the reader stopped early, the remaining bytes would
/// still be sitting in the buffer, so assert they were consumed.
#[tokio::test]
async fn read_stream_capped_drains_past_the_cap() {
    let payload = "y".repeat(200 * 1024);
    let mut reader = std::io::Cursor::new(payload.into_bytes());
    let captured = read_stream_capped(&mut reader, 4096).await;
    assert_eq!(captured.len(), 4096);
    assert_eq!(
        reader.position(),
        200 * 1024,
        "reader must reach EOF so the child is never blocked on a full pipe"
    );
}

/// A cap that lands mid-sequence must not drop the whole captured prefix
/// (which is what an `InvalidData` error from `read_to_string` would do).
#[tokio::test]
async fn read_stream_capped_survives_a_split_multibyte_sequence() {
    // "é" is two bytes; a cap of 3 splits the second character.
    let payload = "aéé".as_bytes().to_vec();
    let mut reader = std::io::Cursor::new(payload);
    let captured = read_stream_capped(&mut reader, 3).await;
    assert!(captured.starts_with('a'));
    assert!(
        captured.chars().any(|c| c == 'é'),
        "expected the complete leading character to survive: {captured:?}"
    );
}

/// The foreground and detached paths must agree, and the cap must be above
/// the post-filter truncation point so `smart_stream` still sees enough
/// input to make the same decisions it used to.
#[test]
fn capture_cap_stays_above_the_output_truncation_point() {
    const { assert!(MAX_CAPTURED_STREAM_BYTES > MAX_OUTPUT_LEN) };
}

#[cfg(windows)]
#[tokio::test]
async fn build_shell_command_uses_cmd_and_executes_command() {
    // build_shell_command prefers Git Bash over cmd.exe on Windows
    // so POSIX commands work as documented. This test exercises the
    // cmd.exe fallback path; if Git Bash is installed the fallback
    // is intentionally never taken, and the assertion below would
    // fire on a POSIX-running shell that has no `call` builtin.
    if super::GIT_BASH_PATH.is_some() {
        eprintln!(
            "skipping: Git Bash is installed, build_shell_command uses bash instead of cmd.exe",
        );
        return;
    }
    let output = build_shell_command("echo hello-from-cmd")
        .output()
        .await
        .expect("run cmd command");
    assert!(output.status.success(), "cmd command should succeed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.to_ascii_lowercase().contains("hello-from-cmd"),
        "unexpected stdout: {}",
        stdout
    );

    let probe_path = std::env::temp_dir().join(format!(
        "alphacode-cmd-quoting-probe-{}.cmd",
        std::process::id()
    ));
    std::fs::write(
        &probe_path,
        concat!(
            "@echo off\r\n",
            "if \"%~1\"==\"text with spaces\" if \"%~2\"==\"\" (\r\n",
            "  echo quoted-argument-ok\r\n",
            "  exit /b 0\r\n",
            ")\r\n",
            "echo first=[%~1] second=[%~2]\r\n",
            "exit /b 1\r\n",
        ),
    )
    .expect("write cmd quoting probe");

    let quoted_command = format!("call \"{}\" \"text with spaces\"", probe_path.display());
    let quoted_output = build_shell_command(&quoted_command)
        .output()
        .await
        .expect("run cmd quoting probe");
    let _ = std::fs::remove_file(&probe_path);
    let quoted_stdout = String::from_utf8_lossy(&quoted_output.stdout);
    let quoted_stderr = String::from_utf8_lossy(&quoted_output.stderr);
    assert!(
        quoted_output.status.success(),
        "quoted argument should remain one child-process argument; stdout={quoted_stdout:?} stderr={quoted_stderr:?}"
    );
    assert!(
        quoted_stdout.contains("quoted-argument-ok"),
        "unexpected quoted-command stdout: {quoted_stdout}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn build_shell_command_uses_disk_backed_scratch_directory() {
    // The scratch dir is resolved from the alphacode home directory, which
    // concurrent tests repoint and tear down. Without this lock another
    // test can delete the scratch tree between creation and the assertion
    // below, which fails on a path that the shell itself just used.
    let _env_guard = crate::storage::lock_test_env();
    let expected = super::tool_scratch_dir().expect("alphacode scratch directory");
    let output = build_shell_command("printf '%s\\n%s\\n' \"$TMPDIR\" \"$ALPHACODE_SCRATCH_DIR\"")
        .output()
        .await
        .expect("run bash command");
    assert!(output.status.success(), "bash command should succeed");
    let stdout = String::from_utf8(output.stdout).expect("utf-8 scratch paths");
    let paths = stdout.lines().collect::<Vec<_>>();
    let expected = expected.to_string_lossy().into_owned();
    assert_eq!(paths, vec![expected.as_str(), expected.as_str()]);
    assert!(std::path::Path::new(&expected).is_dir());
}
