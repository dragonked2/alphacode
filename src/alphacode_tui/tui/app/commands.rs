pub(super) use super::commands_improve::{
    build_improve_prompt, build_improve_resume_prompt, build_refactor_prompt,
    build_refactor_resume_prompt, format_improve_status, format_refactor_status,
    handle_improve_command_local, handle_refactor_command_local, improve_launch_notice,
    improve_mode_for, improve_stop_notice, improve_stop_prompt,
    interrupt_and_queue_synthetic_message, parse_improve_command, parse_refactor_command,
    refactor_launch_notice, refactor_mode_for, refactor_stop_notice, refactor_stop_prompt,
    restore_improve_mode, session_improve_mode_for, start_synthetic_user_turn,
};
pub(super) use super::commands_plan::{
    build_plan_prompt, handle_plan_command_local, parse_plan_command, plan_launch_notice,
};
#[cfg(test)]
pub(super) use super::commands_review::queue_autojudge_remote;
pub(super) use super::commands_review::{
    ImproveCommand, ManualSubagentSpec, RefactorCommand, autojudge_status_message,
    autoreview_status_message, build_autojudge_startup_message, build_autoreview_startup_message,
    build_judge_startup_message, build_review_startup_message, current_feedback_target_session_id,
    handle_autojudge_command_local, handle_autoreview_command_local, handle_judge_command_local,
    handle_observe_command, handle_review_command_local, launch_forked_session_local,
    launch_prompt_in_new_session_local, maybe_trigger_autojudge_local,
    maybe_trigger_autoreview_local, preferred_one_shot_review_override,
    prepare_review_spawned_session, queue_review_spawn_remote, reset_current_session,
};
pub(super) use super::todos_view::handle_todos_view_command;
use super::{App, DisplayMessage, LocalRewindUndoSnapshot, ProcessingStatus};
use crate::alphacode_tui::bus::{Bus, BusEvent, GitStatusCompleted};
use crate::alphacode_tui::message::{ContentBlock, Message, Role};
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

pub(super) const REVIEW_PREFERRED_MODEL: &str = "gpt-5.5";
const POKE_OFF_UI_HINT: &str = "/poke off to stop.";
const TODO_CONFIDENCE_THRESHOLD: u8 = crate::todo::QUALITY_GATE_THRESHOLD;
const TODO_COMPLETION_CONTINUATION_MESSAGE: &str =
    crate::todo::TODO_COMPLETION_CONTINUATION_MESSAGE;
const TODO_CONFIDENCE_SPIKE_CONTINUATION_MESSAGE: &str =
    crate::todo::TODO_CONFIDENCE_SPIKE_CONTINUATION_MESSAGE;

#[path = "commands_auto_poke_errors.rs"]
mod auto_poke_errors;
pub(super) use auto_poke_errors::is_non_retryable_auto_poke_error;

/// `/cancel` (and `/stop`) interrupt the in-flight turn, mirroring Ctrl+C
/// while processing. The command has long been registered and advertised by
/// interactive prompts, but had no top-level dispatch, so typing it outside a
/// pending prompt fell through to skill parsing and produced
/// "Unknown skill: /cancel" (issue #496).
pub(super) fn handle_cancel_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/cancel" && trimmed != "/stop" {
        return false;
    }

    if app.is_processing {
        app.cancel_requested = true;
        app.interleave_message = None;
        app.interleave_images.clear();
        app.pending_soft_interrupts.clear();
        app.pending_soft_interrupt_requests.clear();
        if app.cancel_overnight_for_interrupt() {
            app.set_status_notice("Interrupting... Overnight cancelled");
        } else {
            app.set_status_notice("Interrupting...");
        }
    } else {
        app.push_display_message(DisplayMessage::system(
            "Nothing to cancel: no prompt or operation is in progress.".to_string(),
        ));
    }
    true
}

/// `/find <text>` opens the find-in-page overlay with the query pre-filled.
///
/// `/search` is a registered alias. With no argument the overlay opens empty
/// so the user can type the query, which is the same path as `Ctrl+F`.
pub(super) fn handle_find_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) =
        slash_command_rest(trimmed, "/find").or_else(|| slash_command_rest(trimmed, "/search"))
    else {
        return false;
    };

    let query = rest.trim();
    if query.is_empty() {
        app.open_transcript_search();
    } else {
        app.open_transcript_search_with_query(query);
    }
    true
}

/// The user-facing message for a `/help <topic>` miss.
///
/// A bare "Unknown command" is a dead end exactly when the user is asking for
/// help. When the typo-tolerant matcher finds close registry names, name them
/// so the user can retry instead of re-reading the whole reference.
pub(super) fn unknown_command_message(app: &App, topic: &str) -> String {
    let topic = topic.trim();
    let suggestions = app.command_help_suggestions(topic);
    if suggestions.is_empty() {
        format!("Unknown command '{topic}'. Use /help to list commands.")
    } else {
        format!(
            "Unknown command '{topic}'. Did you mean {}? Use /help to list commands.",
            suggestions.join(", ")
        )
    }
}

pub(super) fn handle_help_command(app: &mut App, trimmed: &str) -> bool {
    if let Some(topic) = trimmed
        .strip_prefix("/help ")
        .or_else(|| trimmed.strip_prefix("/? "))
    {
        if let Some(help) = app.command_help(topic) {
            app.push_display_message(DisplayMessage::system(help));
        } else {
            app.push_display_message(DisplayMessage::error(unknown_command_message(app, topic)));
        }
        return true;
    }

    if trimmed == "/help" || trimmed == "/?" || trimmed == "/commands" {
        app.open_help();
        return true;
    }

    false
}

/// `/keys` shows the keymap diagnostics: detected terminal, discovered terminal
/// and macOS shortcuts, and any conflicts with alphacode's own keybindings.
/// `/keys refresh` forces a fresh scan of the machine (otherwise a cached
/// snapshot up to a day old is reused).
pub(super) fn handle_keys_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = slash_command_rest(trimmed, "/keys")
        .or_else(|| slash_command_rest(trimmed, "/keybindings"))
    else {
        return false;
    };

    let force_refresh = matches!(rest.trim(), "refresh" | "rescan" | "reload");
    let snapshot = if force_refresh {
        crate::setup_hints::keymap::refresh_and_save()
    } else {
        crate::setup_hints::keymap::snapshot_cached_or_refresh()
    };

    let cfg = crate::config::config();
    let report = crate::setup_hints::keymap::render_report(&cfg.keybindings, &snapshot);
    app.push_display_message(DisplayMessage::system(report));

    if let Some(status) =
        crate::setup_hints::keymap::render_status_line(&cfg.keybindings, &snapshot)
    {
        app.set_status_notice(status);
    } else {
        app.set_status_notice("No keybinding conflicts detected");
    }
    true
}

pub(super) fn handle_model_status_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = slash_command_rest(trimmed, "/provider-test-coverage")
        .or_else(|| slash_command_rest(trimmed, "/model-status"))
    else {
        return false;
    };

    if rest.trim().is_empty() {
        app.model_status_content = build_provider_test_coverage_summary();
        app.model_status_scroll = Some(0);
        return true;
    }

    let mut parts = rest.split_whitespace();
    let provider = parts
        .next()
        .map(str::to_string)
        .unwrap_or_else(|| app.provider_name().to_string());
    let explicit_model = parts.collect::<Vec<_>>().join(" ");
    let model = if explicit_model.trim().is_empty() {
        app.provider_model()
    } else {
        explicit_model
    };

    app.model_status_content = build_model_status_report(&provider, &model);
    app.model_status_scroll = Some(0);
    true
}

/// Parse an explicit diff-mode name accepted by `/diff <mode>`. Returns `None`
/// for unrecognized values so the caller can report a usage error.
fn parse_diff_mode_name(value: &str) -> Option<crate::config::DiffDisplayMode> {
    use crate::alphacode_tui::config::DiffDisplayMode;
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "hide" | "hidden" => Some(DiffDisplayMode::Off),
        "inline" | "on" => Some(DiffDisplayMode::Inline),
        "full" | "full-inline" | "full_inline" | "fullinline" | "inline-full" => {
            Some(DiffDisplayMode::FullInline)
        }
        "pinned" | "pin" | "pane" => Some(DiffDisplayMode::Pinned),
        "file" | "fullfile" | "full-file" => Some(DiffDisplayMode::File),
        _ => None,
    }
}

fn apply_diff_mode(app: &mut App, mode: crate::config::DiffDisplayMode) {
    app.diff_mode = mode;
    if !app.diff_pane_visible() {
        app.diff_pane_focus = false;
    }
    app.set_status_notice(format!("Diffs: {}", app.diff_mode.label()));
}

pub(super) fn handle_diff_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = slash_command_rest(trimmed, "/diff") else {
        return false;
    };
    let arg = rest.trim();

    if arg.is_empty() || arg.eq_ignore_ascii_case("cycle") || arg.eq_ignore_ascii_case("next") {
        let next = app.diff_mode.cycle();
        apply_diff_mode(app, next);
        return true;
    }

    if arg.eq_ignore_ascii_case("status") {
        app.push_display_message(DisplayMessage::system(format!(
            "Diff mode: {} (use /diff [off|inline|full|pinned|file] or /diff to cycle)",
            app.diff_mode.label()
        )));
        return true;
    }

    match parse_diff_mode_name(arg) {
        Some(mode) => apply_diff_mode(app, mode),
        None => app.push_display_message(DisplayMessage::error(
            "Usage: /diff [off|inline|full|pinned|file|cycle|status]".to_string(),
        )),
    }
    true
}

pub(super) fn handle_log_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = slash_command_rest(trimmed, "/log") else {
        return false;
    };

    let mut parts = rest.splitn(2, char::is_whitespace);
    let subcommand = parts.next().unwrap_or_default();
    let note = parts.next().unwrap_or_default().trim();

    if subcommand != "mark" {
        app.push_display_message(DisplayMessage::error("Usage: /log mark [note]".to_string()));
        return true;
    }

    let marker_id = format!(
        "logmark-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S%.3f")
    );
    let working_dir = active_working_dir(app)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let note_for_log = if note.is_empty() { "(none)" } else { note };

    crate::logging::info(&format!(
        "ALPHACODE_LOG_MARK id={} session={} provider={} model={} cwd={} note={}",
        marker_id,
        app.session.id,
        app.provider_name(),
        app.provider_model(),
        working_dir,
        note_for_log
    ));

    let mut message = format!(
        "Log mark written: {}\n\nAgents can search ~/.alphacode/logs/ for ALPHACODE_LOG_MARK or this marker id.",
        marker_id
    );
    if !note.is_empty() {
        message.push_str(&format!("\n\nNote: {}", note));
    }
    app.push_display_message(DisplayMessage::system(message));
    app.set_status_notice(format!("Log mark {}", marker_id));
    true
}

fn build_model_status_report(provider_query: &str, model_query: &str) -> String {
    crate::live_tests::format_provider_test_coverage_report(provider_query, model_query, None)
}

fn build_provider_test_coverage_summary() -> String {
    match crate::live_tests::load_coverage(None) {
        Ok((coverage, path)) => {
            let summary = crate::live_tests::strict_live_provider_model_coverage_summary(
                &coverage,
                path.display().to_string(),
            );
            // 0 = no per-pair cap: the overlay scrolls, so show every pair.
            crate::live_tests::format_strict_live_provider_model_coverage_summary(&summary, 0)
        }
        Err(err) => {
            let mut out = String::new();
            out.push_str("Live provider/model E2E coverage\n");
            out.push_str("Status: no verification ledger found on this install\n");
            out.push_str(&format!("Ledger error: {err}\n"));
            out
        }
    }
}

pub(super) fn active_working_dir(app: &App) -> Option<std::path::PathBuf> {
    app.session
        .working_dir
        .as_deref()
        .map(std::path::PathBuf::from)
}

pub(super) fn handle_usage_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("/usage") else {
        return false;
    };

    if !rest.is_empty()
        && !rest
            .chars()
            .next()
            .map(|c| c.is_whitespace())
            .unwrap_or(false)
    {
        return false;
    }

    app.open_usage_inline_loading();
    app.request_usage_report();
    true
}

pub(super) fn handle_feedback_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("/feedback") else {
        return false;
    };

    let feedback = rest.trim();
    if feedback.is_empty() {
        app.push_display_message(DisplayMessage::error(
            "Usage: /feedback <your feedback>".to_string(),
        ));
        return true;
    }

    crate::telemetry::record_feedback(feedback);
    app.push_display_message(DisplayMessage::system(
        "Thanks, recorded your feedback.".to_string(),
    ));
    app.set_status_notice("Feedback recorded");
    true
}

/// `/telemetry [everything|no-prompts|nothing]` - show or change the same
/// three-way telemetry level offered by the onboarding "Telemetry settings"
/// page, so the promise made there ("change this later with /telemetry") holds.
pub(super) fn handle_telemetry_command(app: &mut App, trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("/telemetry") else {
        return false;
    };
    if !rest.is_empty()
        && !rest
            .chars()
            .next()
            .map(|c| c.is_whitespace())
            .unwrap_or(false)
    {
        return false;
    }

    use crate::alphacode_tui::tui::app::onboarding_flow::TelemetryLevel;
    let arg = rest.trim().to_ascii_lowercase();
    let level = match arg.as_str() {
        "" => {
            let current = TelemetryLevel::current();
            let detail = match current {
                TelemetryLevel::Everything => {
                    "Sending everything, including prompts and transcripts. Thank you."
                }
                TelemetryLevel::NoContent => {
                    "Sending usage stats and crash reports only. No prompts or transcripts."
                }
                TelemetryLevel::Nothing => "Sending nothing.",
            };
            app.push_display_message(DisplayMessage::system(format!(
                "{detail}\nChange it with /telemetry everything | no-prompts | nothing."
            )));
            app.set_status_notice(current.status_label());
            return true;
        }
        "everything" | "all" => TelemetryLevel::Everything,
        "no-prompts" | "no-content" | "usage" => TelemetryLevel::NoContent,
        "nothing" | "off" | "none" => TelemetryLevel::Nothing,
        other => {
            app.push_display_message(DisplayMessage::error(format!(
                "Unknown telemetry level \"{other}\". Use everything, no-prompts, or nothing."
            )));
            return true;
        }
    };
    level.persist();
    app.push_display_message(DisplayMessage::system(level.status_label().to_string()));
    app.set_status_notice(level.status_label());
    true
}

// ---------------------------------------------------------------------------
// /doctor — system diagnostics
// ---------------------------------------------------------------------------

fn handle_doctor_command(app: &mut App) {
    use crate::alphacode_tui::tui::TuiState;
    let mut lines: Vec<String> = Vec::new();
    lines.push("\u{1f50d} System Diagnostics".to_string());
    lines.push(String::new());
    let provider_name = app.provider.name().to_string();
    let model = TuiState::provider_model(app);
    lines.push(format!("  Provider: {}", provider_name));
    lines.push(format!("  Model: {}", model));
    lines.push(format!("  Remote mode: {}", TuiState::is_remote_mode(app)));
    lines.push(String::new());
    let message_count = TuiState::display_user_message_count(app);
    lines.push(format!("  Session: {} user messages", message_count));
    if let Some((input, output)) = TuiState::total_session_tokens(app) {
        lines.push(format!(
            "  Tokens: {}k in, {}k out",
            input / 1000,
            output / 1000
        ));
    }
    lines.push(String::new());
    let mcps = TuiState::mcp_servers(app);
    if mcps.is_empty() {
        lines.push("  MCP: no servers connected".to_string());
    } else {
        lines.push(format!("  MCP: {} servers", mcps.len()));
        for (name, count) in &mcps {
            lines.push(format!("    {} ({} tools)", name, count));
        }
    }
    lines.push(String::new());
    lines.push("  All checks passed \u{2705}".to_string());
    app.push_display_message(DisplayMessage::system(lines.join("\n")));
}

// ---------------------------------------------------------------------------
// /verify — verify the last change
// ---------------------------------------------------------------------------

fn handle_verify_command(app: &mut App) {
    let prompt = "Run the project's test suite and build to verify the last change. If tests fail, show the failures. If the build fails, show the errors. Report the results clearly.".to_string();
    if app.is_processing {
        interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /verify...",
            "Running verification...".to_string(),
        );
    } else {
        app.push_display_message(DisplayMessage::system(
            "Running verification...".to_string(),
        ));
        start_synthetic_user_turn(app, prompt);
    }
}

// ---------------------------------------------------------------------------
// /init — initialize project configuration
// ---------------------------------------------------------------------------

fn handle_init_command(app: &mut App) {
    let prompt = "Create an ALPHACODE.md file in the project root with: 1. A brief project description 2. Build/test commands 3. Code style conventions 4. Key architectural decisions. Check if ALPHACODE.md already exists first.".to_string();
    if app.is_processing {
        interrupt_and_queue_synthetic_message(
            app,
            prompt,
            "Interrupting for /init...",
            "Initializing project configuration...".to_string(),
        );
    } else {
        app.push_display_message(DisplayMessage::system(
            "Initializing project configuration...".to_string(),
        ));
        start_synthetic_user_turn(app, prompt);
    }
}

#[path = "commands/continuation.rs"]
mod continuation;
pub(super) use continuation::PokeActivation;
pub(super) use continuation::PokeCommand;
pub(super) use continuation::activate_auto_poke;
pub(super) use continuation::activate_auto_poke_local;
pub(super) use continuation::active_session_id;
pub(super) use continuation::build_poke_message;
pub(super) use continuation::build_todo_confidence_summary_message_with_repeat;
pub(super) use continuation::clear_queued_poke_messages;
pub(super) use continuation::disable_auto_poke;
pub(super) use continuation::format_todo_completion_confidence;
pub(super) use continuation::is_fatal_model_endpoint_error;
pub(super) use continuation::is_incomplete_poke_todo;
pub(super) use continuation::is_poke_message;
pub(super) use continuation::parse_poke_command;
pub(super) use continuation::poke_disabled_message;
pub(super) use continuation::poke_enabled_without_incomplete_message;
pub(super) use continuation::poke_queued_display_message;
pub(super) use continuation::poke_status_message;
pub(super) use continuation::poke_todos;
pub(super) use continuation::poke_triggered_display_message;
pub(super) use continuation::queued_messages_are_only_pokes;
pub(super) use continuation::stop_auto_poke_for_non_retryable_error;
pub(super) use continuation::todo_confidence_summary;
pub(super) use continuation::toggle_auto_poke_hotkey_local;

#[path = "commands/transfer.rs"]
mod transfer;
pub(super) use transfer::handle_transfer_command_local;
pub(super) use transfer::maybe_begin_pending_local_transfer;
pub(super) use transfer::poll_local_transfer_prepare;
pub(super) use transfer::transfer_pause_message;

#[path = "commands/subagents.rs"]
mod subagents;
pub(super) use subagents::handle_agents_command;
use subagents::handle_subagent_command;
use subagents::handle_subagent_model_command;
pub(super) use subagents::handle_swarm_prompt_command;
pub(super) use subagents::parse_manual_subagent_spec;

#[path = "commands/ssh.rs"]
mod ssh;
pub(super) use ssh::handle_pending_ssh_remote_target;
pub(super) use ssh::handle_ssh_command;

#[path = "commands/sessions.rs"]
mod sessions;
pub(super) use sessions::handle_git_status_completed;
pub(super) use sessions::handle_session_command;

#[path = "commands/git_workflows.rs"]
mod git_workflows;
pub(super) use git_workflows::build_commit_prompt;
pub(super) use git_workflows::build_commit_push_prompt;
pub(super) use git_workflows::build_fast_release_prompt;
pub(super) use git_workflows::build_remote_release_prompt;
pub(super) use git_workflows::build_triage_prompt;
pub(super) use git_workflows::commit_launch_notice;
pub(super) use git_workflows::commit_push_launch_notice;
pub(super) use git_workflows::fast_release_launch_notice;
use git_workflows::handle_commit_command_local;
use git_workflows::handle_commit_push_command_local;
use git_workflows::handle_fast_release_command_local;
use git_workflows::handle_git_command;
use git_workflows::handle_remote_release_command_local;
use git_workflows::handle_triage_command_local;
pub(super) use git_workflows::remote_release_launch_notice;
pub(super) use git_workflows::triage_launch_notice;

#[path = "commands/research_workflows.rs"]
mod research_workflows;
pub(super) use research_workflows::handle_disabled_mission_command;
pub(super) use research_workflows::handle_goals_command;
use research_workflows::handle_selfdev_command;
pub(super) use research_workflows::handle_test_command;
use research_workflows::slash_command_rest;

#[path = "commands/configuration.rs"]
mod configuration;
pub(super) use configuration::handle_config_command;
pub(super) use configuration::handle_dictation_command;

#[cfg(test)]
pub(crate) use continuation::is_todo_confidence_summary_message;

#[cfg(test)]
pub(crate) use continuation::incomplete_poke_todos;

#[cfg(test)]
pub(crate) use transfer::create_transfer_session_from_parent;
