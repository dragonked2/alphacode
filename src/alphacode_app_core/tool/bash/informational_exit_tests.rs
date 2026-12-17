use super::{CommandFailure, command_output_is_informational, format_command_output};

#[test]
fn bounded_search_pipeline_handles_only_the_expected_sigpipe() {
    let command = r#"grep -rn "1.1.41\|1.1.40" Cargo.toml src 2>/dev/null | head -20"#;
    let wrapped = super::bounded_read_pipeline(command).expect("bounded reader");
    assert!(wrapped.contains("-eq 141"));
    assert!(wrapped.ends_with("| head -20"));
    assert!(wrapped.contains(r#""1.1.41\|1.1.40""#));
    for command in [
        "exit 141",
        "cargo build | head -20",
        "cat a | grep b | head -20",
        "grep a file && cat file | head -20",
        "cat file | head -20 another-file",
        "cat file | head --invalid",
        "cat $(command) | head -20",
        r#"echo "a | head -20""#,
    ] {
        assert!(super::bounded_read_pipeline(command).is_none(), "{command}");
    }
}

#[test]
fn curl_previews_drain_without_suppressing_write_failures() {
    let wrapped =
        super::bounded_read_pipeline("curl -sS --max-time 5 file:///sample.txt | head -n 1")
            .unwrap();
    assert!(wrapped.contains("cat >/dev/null"));
    assert!(!wrapped.contains("-eq 23"));
    assert!(!wrapped.contains("|| true"));
    for command in [
        "curl file:///sample.txt | head -n 1 other.txt",
        "curl file:///sample.txt | head --invalid",
        "curl file:///sample.txt | grep match | head -n 1",
        "curl file:///sample.txt && cat other.txt | head -n 1",
    ] {
        assert!(super::bounded_read_pipeline(command).is_none(), "{command}");
    }
}

#[cfg(unix)]
#[test]
fn curl_url_parentheses_remain_valid_in_bounded_preview_pipeline() {
    let command = "curl -sS 'https://example.test/api/(v1)?q=1' | head -30";
    let wrapped = super::with_pipefail(command);
    let status = std::process::Command::new("bash")
        .args(["-n", "-c", &wrapped])
        .status()
        .expect("bash parser");
    assert!(
        status.success(),
        "wrapped command was not valid bash: {wrapped}"
    );
}

#[test]
fn bash_parenthesis_parse_error_suggests_a_quoted_url_and_smaller_step() {
    let output = format_command_output(
        "/usr/bin/bash: -c: line 1: syntax error near unexpected token `('\n".into(),
        Some(2),
    );
    assert!(output.contains("Bash rejected the command before it ran"));
    assert!(output.contains("keep a URL containing shell characters inside one quoted argument"));
    assert!(output.contains("split it into a simple curl request"));
}

#[tokio::test]
async fn curl_file_previews_preserve_success_and_real_write_errors() {
    #[cfg(windows)]
    if super::GIT_BASH_PATH.is_none() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("large.txt");
    std::fs::write(&input, "preview\n".repeat(100_000)).unwrap();
    let url = url::Url::from_file_path(&input).unwrap();
    let command = format!("curl -sS --max-time 5 '{url}' | head -n 1");
    let output = super::build_shell_command(&command).output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace('\r', ""),
        "preview\n"
    );

    let missing = directory
        .path()
        .join("missing")
        .join("body.txt")
        .to_string_lossy()
        .replace('\\', "/");
    let command = format!("curl -sS --max-time 5 '{url}' -o '{missing}' | head -n 1");
    let output = super::build_shell_command(&command).output().await.unwrap();
    assert_eq!(output.status.code(), Some(23));
    assert!(!output.stderr.is_empty());
}

#[test]
fn curl_write_failures_remain_errors_with_actionable_diagnostics() {
    let output = format_command_output("curl: (23) Failed writing received data".into(), Some(23));
    assert!(output.contains("output/header paths"));
    assert!(output.contains("early-closing"));
    assert!(CommandFailure::check(with_code(23, &output)).is_err());
}

#[test]
fn unsupported_curl_metrics_are_explained_even_when_curl_exits_zero() {
    let output = format_command_output(
        "curl: unknown --write-out variable: 'not_a_metric'".into(),
        Some(0),
    );
    assert!(output.contains("curl --version"));
    assert!(output.contains("metric is unavailable"));
}

#[cfg(unix)]
#[test]
fn bounded_reader_succeeds_without_masking_real_producer_failures() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("large.txt"),
        "match\n".repeat(100_000),
    )
    .unwrap();
    let run = |command: &str| {
        std::process::Command::new("bash")
            .arg("-c")
            .arg(super::with_pipefail(command))
            .current_dir(directory.path())
            .output()
            .unwrap()
    };
    let bounded = run("cat large.txt | head -n 1");
    assert!(bounded.status.success());
    assert_eq!(bounded.stdout, b"match\n");
    assert_eq!(
        run("grep --not-a-real-option large.txt | head -20")
            .status
            .code(),
        Some(2)
    );
    assert!(!run("cat missing-file | head -20").status.success());
    assert_eq!(run("exit 141").status.code(), Some(141));
}
use crate::alphacode_tool_types::ToolOutput;
use serde_json::json;

fn with_code(code: i64, output: &str) -> ToolOutput {
    ToolOutput::new(output).with_metadata(json!({"process_exit_code": code}))
}

/// `grep` with no match exits 1 and prints nothing. That is an answer, not a
/// failure, so it must neither raise nor render as an error.
#[test]
fn a_no_match_exit_status_is_informational() {
    let no_match = with_code(1, "");
    assert!(command_output_is_informational(&no_match));
    assert!(CommandFailure::check(no_match).is_ok());
}

/// A real failure (compiler error, missing program) keeps status 1 *and* an
/// error message, so it must still raise.
#[test]
fn a_status_one_with_an_error_message_still_raises() {
    for text in [
        "error: could not compile `x`",
        "bash: nope: command not found",
        "cat: /root/x: Permission denied",
    ] {
        let failed = with_code(1, text);
        assert!(
            !command_output_is_informational(&failed),
            "must stay an error: {text}"
        );
        assert!(CommandFailure::check(failed).is_err(), "{text}");
    }
}

/// Distinct failure statuses remain errors; SIGPIPE is informational when the
/// pipeline produced an answer and the output contains no failure marker.
#[test]
fn non_one_failure_statuses_still_raise() {
    for code in [2, 127, 130, 137, 141] {
        let failed = with_code(code, "");
        assert!(!command_output_is_informational(&failed), "code {code}");
        assert!(CommandFailure::check(failed).is_err(), "code {code}");
    }
    assert!(command_output_is_informational(&with_code(
        141,
        "some lines"
    )));
    assert!(CommandFailure::check(with_code(141, "some lines")).is_ok());
}

/// A successful command is always allowed through.
#[test]
fn zero_exit_is_always_ok() {
    assert!(CommandFailure::check(with_code(0, "hi")).is_ok());
}

/// The rendered text distinguishes informational status 1 from a real
/// failure, so the transcript does not paint a red ✖ over a correct result.
#[test]
fn format_marks_informational_status_one_without_the_failure_marker() {
    let informational = format_command_output(String::new(), Some(1));
    assert!(
        !informational.contains("Exit code:"),
        "informational exit must not use the failure marker: {informational}"
    );
    assert!(informational.contains("informational"));

    let failure = format_command_output("error: boom".to_string(), Some(1));
    assert!(
        failure.contains("Exit code: 1"),
        "a real failure keeps the exit marker: {failure}"
    );
}

/// SIGPIPE from a truncated pipeline gets an informational status and hint.
#[test]
fn sigpipe_gets_an_expected_outcome_hint() {
    let output = format_command_output("some lines".to_string(), Some(141));
    assert!(output.contains("SIGPIPE"), "{output}");
    assert!(!output.contains("Exit code: 141"), "{output}");
    assert!(output.contains("informational, not an error"), "{output}");
}
