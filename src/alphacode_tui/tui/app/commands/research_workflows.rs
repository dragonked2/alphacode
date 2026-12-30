//! Research workflows.
use super::*;

pub(super) fn handle_selfdev_command(app: &mut App, trimmed: &str) -> bool {
    if !trimmed.starts_with("/selfdev") {
        return false;
    }

    let rest = trimmed.strip_prefix("/selfdev").unwrap_or_default().trim();
    if rest == "status" {
        match crate::tool::selfdev::selfdev_status_output() {
            Ok(output) => {
                app.push_display_message(DisplayMessage::system(output.output));
                app.set_status_notice("Self-dev status");
            }
            Err(e) => app.push_display_message(DisplayMessage::error(format!(
                "Failed to read self-dev status: {}",
                e
            ))),
        }
        return true;
    }

    if rest == "help" {
        app.push_display_message(DisplayMessage::system(
            "/selfdev\nSpawn a new self-dev alphacode session in a separate terminal.\n\n/selfdev <prompt>\nSpawn a new self-dev session and auto-deliver the prompt to it.\n\n/selfdev status\nShow current self-dev/build status."
                .to_string(),
        ));
        return true;
    }

    let prompt = if rest.is_empty() || rest == "enter" {
        None
    } else if let Some(prompt) = rest.strip_prefix("enter ") {
        let prompt = prompt.trim();
        (!prompt.is_empty()).then(|| prompt.to_string())
    } else {
        Some(rest.to_string())
    };

    match crate::tool::selfdev::enter_selfdev_session(
        Some(&active_session_id(app)),
        active_working_dir(app).as_deref(),
    ) {
        Ok(launch) => {
            let mut message = if launch.test_mode {
                format!(
                    "Created self-dev session {} in {}.\n\nTest mode skipped launching a new terminal.",
                    launch.session_id,
                    launch.repo_dir.display()
                )
            } else if launch.launched {
                format!(
                    "Spawned self-dev session {} in a new terminal.\n\nRepo: {}",
                    launch.session_id,
                    launch.repo_dir.display()
                )
            } else {
                format!(
                    "Created self-dev session {} but could not auto-open a supported terminal.\n\nRun manually:\n{}",
                    launch.session_id,
                    launch.command_preview().unwrap_or_else(|| format!(
                        "alphacode --resume {} self-dev",
                        launch.session_id
                    ))
                )
            };

            if launch.inherited_context {
                message.push_str("\n\nContext was cloned from the current session.");
            }

            if let Some(prompt_text) = prompt {
                if launch.launched && !launch.test_mode {
                    crate::tool::selfdev::schedule_selfdev_prompt_delivery(
                        launch.session_id.clone(),
                        prompt_text,
                    );
                    message.push_str("\n\nPrompt delivery queued to the spawned self-dev session.");
                } else if launch.test_mode {
                    message.push_str("\n\nPrompt captured but not delivered in test mode.");
                } else {
                    message.push_str("\n\nPrompt was not auto-delivered because the self-dev terminal did not launch.");
                }
            }

            app.push_display_message(DisplayMessage::system(message));
            app.set_status_notice("Self-dev");
        }
        Err(e) => app.push_display_message(DisplayMessage::error(format!(
            "Failed to enter self-dev mode: {}",
            e
        ))),
    }

    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_goals_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    let Some(trimmed) = trimmed
        .strip_prefix("/initiatives")
        .or_else(|| trimmed.strip_prefix("/goals"))
    else {
        return false;
    };
    let trimmed = format!("/initiatives{}", trimmed);

    if trimmed == "/initiatives" {
        match crate::goal::open_goals_overview_for_session(
            active_session_id(app).as_str(),
            active_working_dir(app).as_deref(),
            true,
        ) {
            Ok(snapshot) => {
                app.set_side_panel_snapshot(snapshot);
                let count = crate::goal::list_relevant_goals(active_working_dir(app).as_deref())
                    .map(|goals| goals.len())
                    .unwrap_or(0);
                app.push_display_message(DisplayMessage::system(format!(
                    "Opened initiatives overview in the side panel ({} initiative{}).",
                    count,
                    if count == 1 { "" } else { "s" }
                )));
                app.set_status_notice("Initiatives");
            }
            Err(e) => app.push_display_message(DisplayMessage::error(format!(
                "Failed to open initiatives overview: {}",
                e
            ))),
        }
        return true;
    }

    if trimmed == "/initiatives resume" {
        match crate::goal::resume_goal_for_session(
            active_session_id(app).as_str(),
            active_working_dir(app).as_deref(),
            true,
        ) {
            Ok(Some(result)) => {
                app.set_side_panel_snapshot(result.snapshot);
                let mut msg = format!("Resumed initiative {}.", result.goal.title);
                if let Some(next_step) = result.goal.next_steps.first() {
                    msg.push_str(&format!(" Next step: {}", next_step));
                }
                app.push_display_message(DisplayMessage::system(msg));
                app.set_status_notice(format!("Initiative: {}", result.goal.title));
            }
            Ok(None) => app.push_display_message(DisplayMessage::system(
                "No resumable initiatives found for this session.".to_string(),
            )),
            Err(e) => app.push_display_message(DisplayMessage::error(format!(
                "Failed to resume initiative: {}",
                e
            ))),
        }
        return true;
    }

    if let Some(id) = trimmed.strip_prefix("/initiatives show ") {
        let id = id.trim();
        if id.is_empty() {
            app.push_display_message(DisplayMessage::error(
                "Usage: /initiatives show <id>".to_string(),
            ));
            return true;
        }
        match crate::goal::open_goal_for_session(
            active_session_id(app).as_str(),
            active_working_dir(app).as_deref(),
            id,
            true,
        ) {
            Ok(Some(result)) => {
                app.set_side_panel_snapshot(result.snapshot);
                app.push_display_message(DisplayMessage::system(format!(
                    "Opened initiative {} in the side panel.",
                    result.goal.title
                )));
                app.set_status_notice(format!("Initiative: {}", result.goal.title));
            }
            Ok(None) => app.push_display_message(DisplayMessage::error(format!(
                "Initiative not found: {}",
                id
            ))),
            Err(e) => app.push_display_message(DisplayMessage::error(format!(
                "Failed to open initiative: {}",
                e
            ))),
        }
        return true;
    }

    if trimmed.starts_with("/initiatives ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /initiatives, /initiatives resume, or /initiatives show <id>".to_string(),
        ));
        return true;
    }

    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_disabled_mission_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if slash_command_rest(trimmed, "/mission").is_none()
        && slash_command_rest(trimmed, "/goal").is_none()
    {
        return false;
    }

    app.push_display_message(DisplayMessage::system(
        "The /mission and /goal commands are disabled in this build.".to_string(),
    ));
    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_test_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    let Some(rest) = slash_command_rest(trimmed, "/test") else {
        return false;
    };
    let claim = rest.trim();
    if matches!(claim, "help" | "--help" | "-h") {
        app.push_display_message(DisplayMessage::system(test_usage()));
        return true;
    }

    let prompt = build_test_verification_prompt(claim);
    app.queued_messages.push(prompt);
    if app.is_processing {
        app.push_display_message(DisplayMessage::system(
            "Queued /test; verification will run after the current turn.".to_string(),
        ));
        app.set_status_notice("Queued /test");
    } else {
        app.pending_queued_dispatch = true;
        app.push_display_message(DisplayMessage::system(
            "Running /test verification orchestrator.".to_string(),
        ));
        app.set_status_notice("Running /test");
    }
    true
}

/// Strip the leading `/cmd` from a slash-command line and return the rest.
///
/// Returns `Some("")` for `/cmd` with no argument, `Some(rest)` for
/// `/cmd rest...`, and `None` when the line is not the command. Accepts a
/// single space, tab, or no separator so users can type `/model gpt-5`
/// or `/model gpt-5` interchangeably.
pub(super) fn slash_command_rest<'a>(trimmed: &'a str, command: &str) -> Option<&'a str> {
    if trimmed == command {
        return Some("");
    }
    if let Some(rest) = trimmed.strip_prefix(command) {
        // Only consume one leading separator (space or tab) so the caller can
        // distinguish "/cmd" (no args) from "/cmd rest" (with args).
        let mut chars = rest.chars();
        match chars.next() {
            Some(' ') | Some('\t') => return Some(&rest[1..]),
            Some(c) if c.is_whitespace() => return Some(chars.as_str()),
            _ => return None,
        }
    }
    None
}

pub(super) fn test_usage() -> String {
    "Usage: /test [claim|feature|current changes]\n\nRuns a layered verification pass and returns evidence, confidence, and gaps."
        .to_string()
}

pub(super) fn build_test_verification_prompt(claim: &str) -> String {
    let target = if claim.trim().is_empty() {
        "the current changes and the likely user-facing behavior they affect"
    } else {
        claim.trim()
    };
    format!(
        "Run Alphacode's /test verification orchestrator for: {target}\n\n\
Goal: become as sure as reasonably possible before the user checks manually. Do not stop at compile success. Build and execute a verification plan, update todos as needed, and finish with an evidence-backed proof packet.\n\n\
Required verification layers to consider and run when applicable:\n\
1. Reproduction-first: if this is a bug, create or identify the exact failing repro and prove it now passes.\n\
2. Focused unit tests plus integration tests for real module boundaries.\n\
3. End-to-end/user-flow smoke tests that mirror what the user would manually try.\n\
4. Property-based tests, state-machine/model-based tests, fuzzing, and exhaustive enumeration for small state spaces.\n\
5. Static analysis: formatting, type/check build, clippy/lints, dead code, schema/contract compatibility, secret/security scans, dependency/audit checks when available.\n\
6. Regression strategy: adjacent feature sweep, old-vs-new differential checks, oracle/golden/snapshot comparisons, and metamorphic tests.\n\
7. Robustness: fault injection/chaos for timeouts, network errors, corrupt storage, permission errors, restarts/resume, cancellation, and invalid inputs.\n\
8. Concurrency/race/interrupt/multi-session stress plus soak/flakiness loops where risk exists.\n\
9. Nonfunctional checks: performance/resource regressions, observability logs/events/telemetry, UX/accessibility, and security/safety boundaries.\n\n\
Final proof packet required:\n\
- Claim verified or not verified.\n\
- Commands/tests/checks actually run and their results.\n\
- E2E/manual-equivalent flows covered.\n\
- Adjacent regressions considered.\n\
- Remaining gaps or untested environments.\n\
- Confidence level and why the user should or should not expect to hit another obvious error."
    )
}
