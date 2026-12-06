//! The destructive-command gate for the `bash` tool.
//!
//! Keeps the destructive-command policy and bash parameter schema together so
//! bash.rs only needs to delegate to this module.
//!
//! # Policy
//!
//! Three tiers, decided by `alphacode_command_risk::gate`:
//!
//! * Catastrophic commands — destroying a protected path (home directory,
//!   credential store, or system root) — are refused permanently. No
//!   justification and no environment opt-in unlocks them.
//! * `Confirm` commands that name a concrete destructive target outside
//!   the working directory are *held for justification*: the first attempt
//!   returns the prompt text below instead of running, and re-issuing the
//!   same command with a substantive `justification` runs it. In a
//!   headless/unattended run nobody can answer the prompt, so that tier
//!   may instead be pre-authorized explicitly with
//!   `ALPHACODE_ALLOW_DESTRUCTIVE_CONFIRM=1`; without a justification or
//!   that opt-in, a held command does not run.
//! * Everything else runs, including target-less `Confirm` verdicts
//!   (commands that merely mention a destructive verb in an argument) and
//!   routine authorized security testing (`nmap`, `subfinder`, `nuclei`,
//!   `httpx`, `ffuf`, `curl` against an in-scope target), which the old
//!   hold-everything reflection gate used to block.

/// Apply the destructive-command gate, returning refusal/hold text when
/// the command must not run as-issued. The catastrophic tier is refused;
/// the targeted `Confirm` tier is held for justification.
pub(super) fn destructive_command_refusal(
    command: &str,
    justification: Option<&str>,
    working_dir: Option<std::path::PathBuf>,
) -> Option<String> {
    let risk_ctx = crate::alphacode_command_risk::RiskContext::from_env(working_dir);

    let assessment = crate::alphacode_command_risk::assess(command, &risk_ctx);

    if assessment.level.runs_immediately() {
        return None;
    }

    let justification = crate::alphacode_command_risk::Justification {
        text: justification.map(str::to_owned),
    };

    match crate::alphacode_command_risk::gate(&assessment, &justification) {
        crate::alphacode_command_risk::GateOutcome::Allow => None,

        // Held, not refused: returning the prompt text as this attempt's
        // result is what surfaces it. The command runs when the call is
        // re-issued with a substantive justification (or when the
        // headless opt-in is set); it never runs on this attempt.
        //
        // The held command itself is named at the end of the message: the
        // gate's reason names the targets and the findings, but a hold the
        // reader cannot tie to the exact command line they issued reads as
        // an unexplained refusal — and on a long pipeline the *which
        // command* question is the first one asked.
        crate::alphacode_command_risk::GateOutcome::Prompt { reason } => {
            crate::logging::warn(&format!(
                "[bash] destructive command held for justification: {}",
                summarize_command(command)
            ));

            Some(format!(
                "{reason}\n\nHeld command: `{}`",
                summarize_command(command)
            ))
        }

        crate::alphacode_command_risk::GateOutcome::Deny { reason } => {
            crate::logging::warn(&format!(
                "[bash] destructive command denied: {}",
                summarize_command(command)
            ));

            Some(format!(
                "{reason}\n\nDenied command: `{}`",
                summarize_command(command)
            ))
        }
    }
}

/// Keep command logging bounded so an unusually large shell command does not
/// flood the logs.
fn summarize_command(command: &str) -> String {
    const MAX_LOG_LEN: usize = 512;

    let command = command.trim();

    if command.len() <= MAX_LOG_LEN {
        command.to_owned()
    } else {
        format!("{}…", crate::util::truncate_str(command, MAX_LOG_LEN))
    }
}

/// The `bash` tool's JSON schema.
///
/// The `justification` field is not required on a first attempt, but it is
/// what releases a held command: when the destructive gate holds a
/// `Confirm`-tier command for justification, the same command must be
/// re-issued with a substantive `justification` to run.
pub(super) fn bash_parameters_schema() -> serde_json::Value {
    let cmd_desc = if cfg!(windows) {
        "The command to execute in Git Bash (POSIX-compatible). \
Use POSIX syntax: ls, mv, rm, cp, grep, cat. \
Forward slashes for paths (C:/Users not C:\\Users). \
For PowerShell-specific operations, prefix with: \
powershell -Command '...'. \
For cmd.exe operations, prefix with: \
cmd.exe /C '...'. \
Never mix shell syntaxes. \
If the command will delete or overwrite a concrete target outside the working directory, \
include a substantive `justification` on this first attempt (at least 25 characters naming \
the user request it serves); without one, the destructive-command gate holds the attempt \
and the same command must be re-issued with the justification added."
    } else {
        "The bash command to execute. Put large temporary files under \
`$ALPHACODE_SCRATCH_DIR`, not `/tmp`. \
If the command will delete or overwrite a concrete target outside the working directory, \
include a substantive `justification` on this first attempt (at least 25 characters naming \
the user request it serves); without one, the destructive-command gate holds the attempt \
and the same command must be re-issued with the justification added."
    };

    serde_json::json!({
        "type": "object",
        "required": ["command"],
        "properties": {
            "intent": crate::tool::intent_schema_property(),

            "command": {
                "type": "string",
                "description": cmd_desc
            },

            "timeout": {
                "type": ["integer", "null"],
                "description": "Foreground wait in milliseconds. If exceeded, the command continues in the background; check its final status and output."
            },

            "run_in_background": {
                "type": ["boolean", "null"],
                "description": "Run in background. Emit `ALPHACODE_PROGRESS {json}` lines for progress reporting. Completion wakes the agent (same as `wake: true`) unless `wake` is explicitly false."
            },

            "auto_background": {
                "type": ["boolean", "null"],
                "description": "Move silent foreground commands to the background; agent turns wake on completion unless wake is false. Defaults true; set false for interactive commands."
            },

            "notify": {
                "type": ["boolean", "null"],
                "description": "Notify on completion. Defaults true when omitted or null; explicit false disables notifications."
            },

            "wake": {
                "type": ["boolean", "null"],
                "description": "Wake on completion. Defaults to true when `run_in_background` is set, so a finished background task resumes the agent instead of waiting to be noticed."
            },

            "justification": {
                "type": ["string", "null"],
                "description": "Optional on a first attempt. If the destructive gate holds the command for justification, re-issue the same command with a substantive justification (at least 25 characters, naming the user request it serves) to run it. It never unlocks a command refused as catastrophic."
            }
        }
    })
}

#[cfg(test)]
mod log_tests {
    #[test]
    fn command_log_clipping_preserves_utf8_boundaries() {
        let command = format!("{}{}", "a".repeat(511), "界".repeat(20));
        let summary = super::summarize_command(&command);
        assert!(summary.ends_with('…'));
        assert!(summary.len() <= 515);
    }
}
