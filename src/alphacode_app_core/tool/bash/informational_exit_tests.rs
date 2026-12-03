use super::{CommandFailure, command_output_is_informational, format_command_output};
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

/// Distinct failure statuses are never informational regardless of output.
#[test]
fn non_one_failure_statuses_still_raise() {
    for code in [2, 127, 130, 137, 141] {
        let failed = with_code(code, "");
        assert!(!command_output_is_informational(&failed), "code {code}");
        assert!(CommandFailure::check(failed).is_err(), "code {code}");
    }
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

/// SIGPIPE from a truncated pipeline gets an accurate, non-alarming hint.
#[test]
fn sigpipe_gets_an_expected_outcome_hint() {
    let output = format_command_output("some lines".to_string(), Some(141));
    assert!(output.contains("SIGPIPE"), "{output}");
    assert!(output.contains("Exit code: 141"), "{output}");
}
