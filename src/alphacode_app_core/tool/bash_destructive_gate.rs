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
//! * In hunt/engagement mode (a session scope policy is installed or
//!   an engagement is active) the H1-H6 hardening rules in
//!   `alphacode_command_risk::hardening` also apply: download-to-file
//!   and clone are held for justification like the targeted `Confirm`
//!   tier; package install, key access and decoy-artifact execution
//!   are operator-only (a model-authored justification does not
//!   unlock them; `ALPHACODE_ALLOW_HUNT_HARDENING=1` set by the
//!   operator before launch does); pipe-to-shell of remote/decoded
//!   code is refused outright (catastrophic tier). Outside hunt mode
//!   those rules are inert, so normal development workflows are
//!   untouched.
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
    hunt_mode: bool,
) -> Option<String> {
    let mut risk_ctx = crate::alphacode_command_risk::RiskContext::from_env(working_dir);
    risk_ctx.hunt_mode = hunt_mode;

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
                "[bash] destructive command held for justification{}: {}",
                rule_id_suffix(&assessment),
                summarize_command(command)
            ));

            Some(format!(
                "{reason}\n\nHeld command: `{}`",
                summarize_command(command)
            ))
        }

        crate::alphacode_command_risk::GateOutcome::Deny { reason } => {
            crate::logging::warn(&format!(
                "[bash] destructive command denied{}: {}",
                rule_id_suffix(&assessment),
                summarize_command(command)
            ));

            Some(format!(
                "{reason}\n\nDenied command: `{}`",
                summarize_command(command)
            ))
        }
    }
}

/// The hunt-mode hardening rule ids (`[H1 third-party-download]`, …)
/// present in an assessment, formatted for the log line so a held or
/// denied command can be tied to the rule that stopped it. Empty when
/// no hardening rule fired.
fn rule_id_suffix(assessment: &crate::alphacode_command_risk::RiskAssessment) -> String {
    let mut ids: Vec<&str> = Vec::new();
    for finding in &assessment.findings {
        if let Some(rest) = finding.reason.strip_prefix('[')
            && let Some((id, _)) = rest.split_once(']')
            && id.starts_with('H')
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        String::new()
    } else {
        format!(" [{}]", ids.join(", "))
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
        // Kept under the repo's 100-token per-parameter cap (the `bash`
        // schema is always-on prompt cost). The full wording of a held
        // command lives in the runtime refusal message, which can afford
        // to be verbose because it is only paid when a command is held.
        "Git Bash command using POSIX syntax and forward slashes. Prefix PowerShell or cmd \
with its executable and -Command or /C. Never mix shell syntaxes. Destructive paths outside \
the working directory require a substantive justification; prefer explicit relative output paths."
    } else {
        "The bash command to execute. Put large temporary files under \
`$ALPHACODE_SCRATCH_DIR`, not `/tmp`. \
Deleting or overwriting a target outside the working directory needs a \
substantive `justification` (25+ chars). For routine outputs inside the working \
directory, prefer an explicit relative path over a variable-built path."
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
