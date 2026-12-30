#![cfg_attr(test, allow(clippy::items_after_test_module))]

use super::{
    App, ContentBlock, DisplayMessage, Message, ProcessingStatus, Role, SendAction, commands,
    ctrl_bracket_fallback_to_esc, remote,
};
use crate::alphacode_tui::bus::{
    Bus, BusEvent, ClipboardPasteCompleted, ClipboardPasteContent, ClipboardPasteKind,
    InputShellCompleted,
};
use crate::alphacode_tui::tui::terminal_events::TerminalEventStream as EventStream;
use crate::alphacode_tui::util::truncate_str;
use anyhow::Result;
use base64::Engine;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::DefaultTerminal;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Streaming reasoning region, split out to keep this file under the
/// code-size budget. See the module docs for the byte-offset invariant.
mod reasoning_region;

const INPUT_SHELL_MAX_OUTPUT_LEN: usize = 30_000;
/// Hard deadline for an input-line `!cmd`. There is no cancel path for
/// these, so without a bound a hung command leaked its thread and child
/// forever and the status line never cleared; output was also buffered
/// whole (`yes` would grow memory until OOM) before truncation.
const INPUT_SHELL_TIMEOUT: Duration = Duration::from_secs(600);

// A narrow fallback for providers that cannot emit a structured user-input
// request. Do not treat every question as a blocker: reports can contain
// rhetorical questions while independent work remains.
fn explicitly_waits_for_user(text: &str) -> bool {
    let lower = text.to_lowercase().replace('’', "'");
    let direct_question = lower.lines().any(|line| {
        let line = line.trim().trim_start_matches(['#', '-', '*', ' ']);
        line.ends_with('?')
            && [
                "what's your ",
                "what is your ",
                "please provide ",
                "can you provide ",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
    });
    direct_question
        || ((lower.contains("blocked") || lower.contains("waiting"))
            && [
                "need from you",
                "need the target from you",
                "waiting for your",
                "waiting for you",
            ]
            .iter()
            .any(|phrase| lower.contains(phrase)))
}

/// Largest UTF-8 character boundary at or below `index` (clamped to the string
/// length). Equivalent to the still-unstable `str::floor_char_boundary`,
/// reimplemented so slicing/truncation can never panic on multi-byte text.
pub(super) fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// Remove reasoning-marked lines from committed transcript text. Reasoning lines
/// are wrapped in emphasis containing the invisible [`REASONING_SENTINEL`]
/// (see `crate::alphacode_tui_markdown::reasoning_line_markup`). Trailing blank lines left
/// behind are trimmed so the remaining answer renders cleanly.
pub(super) fn strip_reasoning_lines(content: &str) -> String {
    let sentinel = crate::alphacode_tui_markdown::REASONING_SENTINEL;
    let mut out_lines: Vec<&str> = Vec::new();
    for line in content.split('\n') {
        if line.contains(sentinel) {
            continue;
        }
        out_lines.push(line);
    }
    // Collapse runs of blank lines created by removed reasoning blocks, and trim
    // leading/trailing blank lines.
    let mut result = String::with_capacity(content.len());
    let mut prev_blank = true; // suppress leading blanks
    for line in out_lines {
        let is_blank = line.trim().is_empty();
        if is_blank && prev_blank {
            continue;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(line);
        prev_blank = is_blank;
    }
    result.trim_end().to_string()
}

fn mission_turn_reminder(session_id: &str) -> Option<String> {
    crate::mission::active_system_reminder(session_id)
        .map_err(|err| crate::logging::warn(&format!("failed to load active mission: {err}")))
        .ok()
        .flatten()
}

fn merge_turn_reminders(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(format!("{}\n\n{}", a, b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

pub(super) fn extract_input_shell_command(input: &str) -> Option<&str> {
    input.trim().strip_prefix('!').map(str::trim)
}

fn build_input_shell_command(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut cmd = crate::alphacode_base::platform::helper_command("cmd.exe");
        cmd.args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{command}\""));
        cmd
    }

    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("bash");
        cmd.arg("-c").arg(command);
        cmd
    }
}

fn combine_shell_output(stdout: &[u8], stderr: &[u8]) -> (String, bool) {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let mut output = String::new();

    if !stdout.is_empty() {
        output.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("[stderr]\n");
        output.push_str(&stderr);
    }

    let truncated = if output.len() > INPUT_SHELL_MAX_OUTPUT_LEN {
        output = truncate_str(&output, INPUT_SHELL_MAX_OUTPUT_LEN).to_string();
        if !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("… output truncated");
        true
    } else {
        false
    };

    (output, truncated)
}

fn spawn_input_shell_command(session_id: String, command: String, cwd: Option<String>) {
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let mut cmd = build_input_shell_command(&command);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(dir) = cwd.as_ref() {
            cmd.current_dir(dir);
        }

        let event = match crate::alphacode_base::platform::command_output_capped(
            &mut cmd,
            INPUT_SHELL_TIMEOUT,
            INPUT_SHELL_MAX_OUTPUT_LEN + 1,
        ) {
            Ok(output) => {
                let (mut combined_output, truncated) =
                    combine_shell_output(&output.stdout, &output.stderr);
                if output.timed_out {
                    if !combined_output.is_empty() && !combined_output.ends_with('\n') {
                        combined_output.push('\n');
                    }
                    combined_output.push_str(&format!(
                        "[timed out after {}s; command killed]",
                        INPUT_SHELL_TIMEOUT.as_secs()
                    ));
                }
                InputShellCompleted {
                    session_id,
                    result: crate::message::InputShellResult {
                        command,
                        cwd,
                        output: combined_output,
                        exit_code: output.status.and_then(|status| status.code()),
                        duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                        truncated,
                        failed_to_start: false,
                    },
                }
            }
            Err(error) => InputShellCompleted {
                session_id,
                result: crate::message::InputShellResult {
                    command,
                    cwd,
                    output: format!("Failed to run command: {}", error),
                    exit_code: None,
                    duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    truncated: false,
                    failed_to_start: true,
                },
            },
        };

        Bus::global().publish(BusEvent::InputShellCompleted(event));
    });
}

pub(super) struct PreparedInput {
    pub raw_input: String,
    pub expanded: String,
    pub images: Vec<(String, String)>,
    pub pastes: PasteBuffer,
}

// Roughly 500k English words at ~6 bytes/word including spaces. This is still
// low enough to avoid multi-megabyte submit-path hangs while allowing very large logs.
pub(super) const MAX_SUBMITTED_TEXT_BYTES: usize = 3 * 1024 * 1024;

fn oversized_message_notice(size: usize) -> String {
    format!(
        "Message is too large to send ({} bytes). Save it as a file or attach it instead. Your input was preserved.",
        crate::util::format_number(size)
    )
}

pub(super) fn input_exceeds_submit_limit(app: &App) -> Option<String> {
    let size = app.pasted_contents.expanded_len(&app.input);
    (size > MAX_SUBMITTED_TEXT_BYTES).then(|| oversized_message_notice(size))
}

pub(super) fn reject_oversized_input(app: &mut App) -> bool {
    let Some(notice) = input_exceeds_submit_limit(app) else {
        return false;
    };
    app.set_status_notice(notice.clone());
    app.push_display_message(DisplayMessage::system(notice));
    true
}

#[cfg(test)]
#[path = "input/tests.rs"]
mod tests;

pub(in crate::alphacode_tui::tui::app) mod newline;
mod paste_buffer;
mod paste_guard;
pub(super) use paste_buffer::PasteBuffer;
#[cfg(test)]
pub(in crate::alphacode_tui::tui::app) use paste_guard::expire_trailing_window_for_test as paste_guard_expire_trailing_window_for_test;
use paste_guard::image_media_type;

/// Compact composer token for pasted text. The original content stays in
/// `App::pasted_contents` and is restored only when the user submits the draft.
pub(super) const PASTE_PLACEHOLDER: &str = "[pasted content]";

pub(super) fn queue_message(app: &mut App) {
    if reject_oversized_input(app) {
        return;
    }
    let prepared = take_prepared_input(app);
    app.queued_messages.push(prepared.expanded);
    // Sending or queueing resumes tail-follow (mirrors App::submit_input), so
    // the scrollbar keeps tracking the newest output that follows the send.
    app.follow_chat_bottom();
}

pub(super) fn retrieve_pending_message_for_edit(app: &mut App) -> bool {
    if !app.input.is_empty() {
        return false;
    }

    let mut parts: Vec<String> = Vec::new();
    let mut had_pending = false;

    if !app.pending_soft_interrupts.is_empty() {
        parts.extend(std::mem::take(&mut app.pending_soft_interrupts));
        app.pending_soft_interrupt_requests.clear();
        had_pending = true;
    }
    if let Some(msg) = app.interleave_message.take()
        && !msg.is_empty()
    {
        app.pending_images.append(&mut app.interleave_images);
        parts.push(msg);
        had_pending = true;
    }
    if !app.queued_messages.is_empty() {
        parts.extend(std::mem::take(&mut app.queued_messages));
        if !app.has_queued_followups() {
            app.pending_queued_dispatch = false;
        }
        had_pending = true;
    }

    if !parts.is_empty() {
        app.input = parts.join("\n\n");
        app.pasted_contents.clear();
        app.cursor_pos = app.input.len();
        let count = parts.len();
        app.set_status_notice(format!(
            "Retrieved {} pending message{} for editing",
            count,
            if count == 1 { "" } else { "s" }
        ));
    }

    had_pending
}

pub(super) fn send_action(app: &App, alternate_shortcut: bool) -> SendAction {
    if !app.is_processing {
        return SendAction::Submit;
    }
    let input = app.input.trim();
    if (input.starts_with('/') && !crate::alphacode_tui::tui::composer_token::is_typing_path(input))
        || input.starts_with('!')
    {
        return SendAction::Submit;
    }
    // Queue mode is gone: a prompt sent mid-turn always interleaves into the
    // running turn instead of being parked behind it.
    let _ = alternate_shortcut;
    SendAction::Interleave
}

impl App {
    pub(super) fn has_queued_followups(&self) -> bool {
        self.interleave_message.is_some()
            || !self.queued_messages.is_empty()
            || !self.hidden_queued_system_messages.is_empty()
    }

    /// True when a startup submission is staged and ready to auto-send.
    ///
    /// Headed spawns (and reloads with a resume prompt) stage their initial
    /// prompt into `self.input` and set `submit_input_on_startup`, rather than
    /// pushing onto `queued_messages`. The post-connect dispatcher must treat
    /// this as pending work so the prompt is actually submitted once the remote
    /// session history loads. See issues #267/#268/#76.
    pub(super) fn has_pending_startup_submission(&self) -> bool {
        self.submit_input_on_startup
            && (!self.input.trim().is_empty() || !self.pending_images.is_empty())
    }

    /// Folds this turn's guardrail-stop flag into the consecutive counter.
    /// Call once per finished turn, before scheduling automatic follow-ups.
    /// Returns true when automatic continuation (auto-poke/overnight poke)
    /// must stop because the provider keeps refusing: a guardrail refusal is
    /// deterministic for the same request, so re-poking loops forever
    /// (observed live as one refused API call per auto-poke, every ~7s).
    pub(super) fn guardrail_stops_exhausted_at_turn_end(&mut self) -> bool {
        let stopped = std::mem::take(&mut self.turn_guardrail_stopped);
        if !stopped {
            self.consecutive_guardrail_stops = 0;
            return false;
        }
        self.consecutive_guardrail_stops = self.consecutive_guardrail_stops.saturating_add(1);
        self.consecutive_guardrail_stops >= Self::GUARDRAIL_STOP_MAX_CONSECUTIVE
    }

    /// Disarm auto-poke and overnight poke after repeated guardrail refusals
    /// and tell the user why, instead of silently re-sending the refused
    /// request on every turn end.
    pub(super) fn stop_auto_continuation_after_guardrail(&mut self) {
        let had_overnight = self.overnight_auto_poke.take().is_some();
        if !self.auto_poke_incomplete_todos && !had_overnight {
            return;
        }
        let cleared = super::commands::disable_auto_poke(self);
        crate::logging::warn(&format!(
            "Stopping auto-poke after {} consecutive provider guardrail stops (cleared {} queued poke message(s), overnight={})",
            self.consecutive_guardrail_stops, cleared, had_overnight
        ));
        self.push_display_message(DisplayMessage::system(format!(
            "🛑 The provider refused {} turns in a row, so we stopped poking. The same request will keep getting refused. Rephrase or narrow the task, then /poke to resume.",
            self.consecutive_guardrail_stops
        )));
        self.set_status_notice("Poke stopped: provider guardrail");
    }

    /// Turn-end entry point for automatic continuations. Applies the
    /// guardrail circuit breaker first, then tries auto-poke and overnight
    /// poke scheduling. Returns true when a follow-up was queued.
    pub(super) fn schedule_turn_end_followups(&mut self) -> bool {
        if self.guardrail_stops_exhausted_at_turn_end() {
            self.stop_auto_continuation_after_guardrail();
            return false;
        }
        self.schedule_auto_poke_followup_if_needed()
            || self.schedule_overnight_poke_followup_if_needed()
    }

    /// Show a manual recovery path when the provider stops after updating an
    /// active plan. A todo from an earlier turn is not evidence of a stall.
    pub(super) fn show_unfinished_plan_notice(&mut self) {
        if self.pending_queued_dispatch || self.pending_turn || self.has_queued_followups() {
            return;
        }
        let current_turn = self
            .display_messages
            .iter()
            .rev()
            .take_while(|message| message.role != "user");
        // The daemon's turn-end notice can precede the final text flush.
        // Only suppress our fallback for a notice in this same turn.
        if current_turn.clone().any(|message| {
            matches!(message.role.as_str(), "swarm" | "system")
                && message.content.contains("Send Continue to resume")
        }) {
            return;
        }
        let mut turn_messages =
            current_turn.filter(|message| matches!(message.role.as_str(), "assistant" | "tool"));
        if !turn_messages.next().is_some_and(|message| {
            message.role == "assistant"
                && !message.content.trim().is_empty()
                && !explicitly_waits_for_user(&message.content)
        }) || !turn_messages.any(|message| {
            message
                .tool_data
                .as_ref()
                .is_some_and(|tool| tool.name == "todo")
        }) || !commands::poke_todos(self)
            .iter()
            .any(|todo| todo.status == "in_progress" && todo.blocked_by.is_empty())
        {
            return;
        }
        self.push_display_message(DisplayMessage::system(
            "The model ended its turn with a task still in progress. Send Continue to resume.",
        ));
    }

    /// Deliver this turn's deferred quality-check reminder, if anything is
    /// still unresolved. Returns true when a continuation was queued.
    ///
    /// Delivered at most once per turn: the reminder asks the model to verify
    /// weak points, and re-asking after it has done so would loop. The
    /// observation log is cleared after the queued reminder is saved into the
    /// session, so a crash before dispatch cannot drop the review request.
    fn deliver_deferred_gate_digest_if_needed(&mut self) -> bool {
        if self.todo_gate_digest_delivered {
            return false;
        }
        let session_id = self.session_id().to_string();
        let observations = crate::todo::load_gate_observations(&session_id).unwrap_or_default();
        if observations.is_empty() {
            return false;
        }
        let plan = crate::todo::load_plan(&session_id).unwrap_or_default();
        let goals = crate::todo::load_goals(&session_id).unwrap_or_default();
        let digest = crate::todo::build_gate_digest(&observations, &plan, &goals);
        let Some(digest) = digest else {
            if let Err(error) = crate::todo::clear_gate_observations(&session_id) {
                crate::logging::warn(&format!(
                    "Unable to clear resolved TODO gate observations for {session_id}: {error:#}"
                ));
            }
            crate::logging::info(&format!(
                "TODO_GATE_DIGEST action=skip reason=nothing_to_report observations={}",
                observations.len()
            ));
            return false;
        };
        self.todo_gate_digest_delivered = true;
        crate::logging::info(&format!(
            "TODO_GATE_DIGEST action=queue observations={}",
            observations.len()
        ));
        self.push_display_message(DisplayMessage::system(
            "🔎 We asked the agent to double-check this turn's weak points.",
        ));
        self.queued_messages.push(digest);
        self.pending_queued_dispatch = true;
        true
    }

    pub(super) fn schedule_auto_poke_followup_if_needed(&mut self) -> bool {
        if !self.auto_poke_incomplete_todos
            || self.pending_queued_dispatch
            || self.pending_turn
            || self.has_queued_followups()
        {
            return false;
        }

        let todos = super::commands::poke_todos(self);
        let incomplete: Vec<_> = todos
            .iter()
            .filter(|todo| super::commands::is_incomplete_poke_todo(todo))
            .cloned()
            .collect();
        if !incomplete.is_empty()
            && self
                .display_messages
                .iter()
                .rev()
                .find(|message| message.role == "assistant" || message.role == "user")
                .is_some_and(|message| {
                    message.role == "assistant" && explicitly_waits_for_user(&message.content)
                })
        {
            // Keep poke armed for the next user turn, but never send another
            // continuation while the latest answer explicitly requests input.
            return false;
        }
        if incomplete.is_empty() {
            if todos.is_empty() {
                // No registered plan: the only continuation signal left is
                // the reply itself. A model that never calls the todo tool
                // otherwise disarms auto-poke at its first turn end and can
                // never self-resume, so when the reply reports its own work
                // as partial or deferred, poke from the text instead of
                // disarming silently.
                let last_message = self
                    .display_messages
                    .iter()
                    .rev()
                    .find(|message| message.role == "assistant" || message.role == "user");
                let defers_work = last_message.is_some_and(|message| {
                    message.role == "assistant"
                        && crate::todo::text_defers_remaining_work(&message.content)
                        && !explicitly_waits_for_user(&message.content)
                });
                if defers_work {
                    if self.auto_poke_incomplete_attempts >= Self::MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS
                    {
                        crate::logging::warn(&format!(
                            "Auto-poke stopped after {} attempts; the agent's last message still described unfinished work.",
                            self.auto_poke_incomplete_attempts,
                        ));
                        self.push_display_message(DisplayMessage::system(format!(
                            "⚠️ Stopped poking after {} attempts. The agent's last message still described unfinished work. Send Continue to resume.",
                            self.auto_poke_incomplete_attempts,
                        )));
                        self.auto_poke_incomplete_todos = false;
                        self.auto_poke_incomplete_attempts = 0;
                        self.auto_poke_last_incomplete_ids.clear();
                        return false;
                    }
                    self.auto_poke_incomplete_attempts += 1;
                    crate::logging::info(&format!(
                        "AUTO_POKE_DECISION action=queue_continuation reason=deferred_work_no_todos attempt={}",
                        self.auto_poke_incomplete_attempts,
                    ));
                    self.push_display_message(DisplayMessage::system(
                        "👉 The agent stopped with work it described as unfinished. We poked it for you. /poke off to stop."
                            .to_string(),
                    ));
                    self.queued_messages
                        .push(crate::todo::DEFERRED_WORK_CONTINUATION_MESSAGE.to_string());
                    self.pending_queued_dispatch = true;
                    return true;
                }
                crate::logging::info(
                    "AUTO_POKE_DECISION action=disarm reason=no_todos incomplete=0",
                );
                self.auto_poke_incomplete_todos = false;
                self.auto_poke_last_incomplete_ids.clear();
                return false;
            }
            // Deferred quality checks land here, once, instead of interrupting
            // every todo write during the turn. Every point recorded during the
            // turn is raised, including ones whose score later climbed: work
            // done while the score was low never benefited from the assessment
            // that arrived after it.
            if self.deliver_deferred_gate_digest_if_needed() {
                return true;
            }
            let confidence_summary = super::commands::todo_confidence_summary(&todos);
            let confidence_label =
                super::commands::format_todo_completion_confidence(confidence_summary);
            let needs_spike_challenge = confidence_summary.confidence_spike_detected
                && !self.todo_confidence_spike_challenged;
            let gate_budget_left =
                self.todo_completion_gate_attempts < Self::TODO_COMPLETION_GATE_MAX_ATTEMPTS;
            if (confidence_summary.completion_confidence_needs_validation || needs_spike_challenge)
                && gate_budget_left
            {
                self.todo_completion_gate_attempts =
                    self.todo_completion_gate_attempts.saturating_add(1);
                // First emission carries the full continuation (reasoning +
                // named todos); back-to-back repeats use the short one-liner
                // variant so the model acts instead of re-reading coaching.
                let repeat = self.todo_completion_gate_attempts > 1;
                let notice = if confidence_summary.completion_confidence_needs_validation {
                    crate::telemetry::record_todo_gate(crate::telemetry::TodoGateKind::Completion);
                    if repeat {
                        "🔍 Still double-checking confidence for you..."
                    } else {
                        "🔍 Double-checking confidence for you..."
                    }
                } else {
                    self.todo_confidence_spike_challenged = true;
                    crate::telemetry::record_todo_gate(
                        crate::telemetry::TodoGateKind::ConfidenceSpike,
                    );
                    if repeat {
                        "🔍 Still double-checking a confidence jump for you..."
                    } else {
                        "🔍 Double-checking a confidence jump for you..."
                    }
                };
                self.push_display_message(DisplayMessage::system(notice));
                // User-role content: reminder-only turns read as empty user
                // messages and models answer instead of re-validating.
                let summary = super::commands::build_todo_confidence_summary_message_with_repeat(
                    &todos, repeat,
                );
                self.queued_messages.push(summary);
                self.pending_queued_dispatch = true;
                return true;
            }
            if (confidence_summary.completion_confidence_needs_validation || needs_spike_challenge)
                && !gate_budget_left
            {
                // The gate keeps failing but the model is no longer making
                // progress on it. Nudging again would loop forever, burning an
                // API call per turn (observed live: an unattended session
                // resent the same continuation every ~5s). Stop the cycle and
                // surface the stall instead.
                crate::logging::warn(&format!(
                    "Todo completion gate exhausted after {} attempts; stopping auto-poke to avoid an infinite continuation loop",
                    self.todo_completion_gate_attempts
                ));
                self.push_display_message(DisplayMessage::system(
                    "⚠️ We nudged the agent several times but its validation still isn't holding up. We stopped poking; review the remaining todos yourself.",
                ));
                self.auto_poke_incomplete_todos = false;
                self.todo_confidence_spike_challenged = false;
                self.todo_completion_gate_attempts = 0;
                self.todo_gate_digest_delivered = false;
                self.auto_poke_last_incomplete_ids.clear();
                self.pending_queued_dispatch = false;
                return false;
            }
            self.auto_poke_incomplete_todos = false;
            self.auto_poke_incomplete_attempts = 0;
            self.auto_poke_last_incomplete_ids.clear();
            self.todo_confidence_spike_challenged = false;
            // A finished cycle re-arms the review for whatever work comes next;
            // without this a session could only ever deliver one digest.
            self.todo_gate_digest_delivered = false;
            self.todo_completion_gate_attempts = 0;
            self.push_display_message(DisplayMessage::system(format!(
                "✅ All todos done. Completion confidence: {}.",
                confidence_label
            )));
            self.pending_queued_dispatch = false;
            return false;
        }

        // The budget counts consecutive pokes with no todo progress, not every
        // poke the cycle used: an open todo from the last poke that is gone now
        // (completed or dropped) means the agent is working through the plan,
        // so the count restarts. Without this, a long plan that completes fewer
        // than all its todos per turn was abandoned mid-flight after
        // MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS pokes even while the count kept
        // dropping each turn.
        let current_ids: Vec<String> = incomplete.iter().map(|todo| todo.id.clone()).collect();
        let made_progress = self
            .auto_poke_last_incomplete_ids
            .iter()
            .any(|id| !current_ids.contains(id));
        if made_progress {
            crate::logging::info(&format!(
                "AUTO_POKE_DECISION action=budget_reset reason=progress open_before={} open_now={}",
                self.auto_poke_last_incomplete_ids.len(),
                current_ids.len(),
            ));
            self.auto_poke_incomplete_attempts = 0;
        }

        // Stop after consecutive no-progress pokes to avoid infinite loops
        // when the agent says "done" without actually completing anything.
        if self.auto_poke_incomplete_attempts >= Self::MAX_AUTO_POKE_INCOMPLETE_ATTEMPTS {
            crate::logging::warn(&format!(
                "Auto-poke stopped after {} pokes with no todo progress; {} incomplete todos remain. Send /poke to resume.",
                self.auto_poke_incomplete_attempts,
                incomplete.len(),
            ));
            self.push_display_message(DisplayMessage::system(format!(
                "⚠️ Stopped poking after {} attempts with no todo progress. {} incomplete todo{} remain{}. Send /poke to resume.",
                self.auto_poke_incomplete_attempts,
                incomplete.len(),
                if incomplete.len() == 1 { "" } else { "s" },
                if incomplete.len() == 1 { "s" } else { "" },
            )));
            self.auto_poke_incomplete_todos = false;
            self.auto_poke_incomplete_attempts = 0;
            self.auto_poke_last_incomplete_ids.clear();
            return false;
        }

        self.auto_poke_incomplete_attempts += 1;
        self.auto_poke_last_incomplete_ids = current_ids;
        self.push_display_message(DisplayMessage::system(format!(
            "👉 {} incomplete todo{}. We poked it for you. /poke off to stop.",
            incomplete.len(),
            if incomplete.len() == 1 { "" } else { "s" },
        )));
        // Auto-poke previously had no log trail, so a continuation that was
        // queued but never dispatched looked identical in the logs to a silent
        // model. Emit a decision line on every arm so the queue -> send handoff
        // can be correlated with "Sending queued continuation message".
        crate::logging::info(&format!(
            "AUTO_POKE_DECISION action=queue_continuation incomplete={} queued_before={} is_processing={} pending_turn={}",
            incomplete.len(),
            self.queued_messages.len(),
            self.is_processing,
            self.pending_turn,
        ));
        // Open todos mean the model is still iterating; completion-gate
        // exhaustion should only trip when the gate itself stops moving.
        self.todo_completion_gate_attempts = 0;
        self.queued_messages
            .push(super::commands::build_poke_message(&incomplete));
        self.pending_queued_dispatch = true;
        true
    }

    pub(super) fn schedule_queued_dispatch_after_interrupt(&mut self) {
        if self.has_queued_followups() {
            self.pending_queued_dispatch = true;
        }
    }

    pub(crate) fn toggle_next_prompt_new_session_routing(&mut self) {
        self.route_next_prompt_to_new_session = !self.route_next_prompt_to_new_session;
        if self.route_next_prompt_to_new_session {
            self.set_status_notice("Next prompt → new session");
        } else {
            self.set_status_notice("Next-prompt new session canceled");
        }
    }

    /// Whether the configured `keybindings.new_terminal` chord matches this key.
    pub(crate) fn new_terminal_key_matches(&self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        self.new_terminal_key
            .binding
            .as_ref()
            .map(|binding| binding.matches(code, modifiers))
            .unwrap_or(false)
    }

    /// Whether the configured `keybindings.open_resume` chord matches this key.
    pub(crate) fn open_resume_key_matches(&self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        self.open_resume_key
            .binding
            .as_ref()
            .map(|binding| binding.matches(code, modifiers))
            .unwrap_or(false)
    }

    /// Whether the configured `keybindings.fallback_switch` chord matches this key.
    pub(crate) fn fallback_switch_key_matches(
        &self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        self.fallback_switch_key
            .binding
            .as_ref()
            .map(|binding| binding.matches(code, modifiers))
            .unwrap_or(false)
    }

    /// Spawn a brand-new alphacode session in a new terminal window.
    pub(crate) fn handle_new_terminal_hotkey(&mut self) {
        let cwd = commands::active_working_dir(self)
            .filter(|path| path.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        match super::spawn_fresh_session_in_new_terminal(&cwd) {
            Ok(true) => self.set_status_notice("↗ New terminal opened"),
            Ok(false) => {
                self.set_status_notice("No supported terminal found; run `alphacode` manually")
            }
            Err(error) => self.set_status_notice(format!("New terminal failed: {}", error)),
        }
    }
}

pub(super) fn is_next_prompt_new_session_hotkey(code: KeyCode, modifiers: KeyModifiers) -> bool {
    if code != KeyCode::Char(' ') {
        return false;
    }
    // Accept either Command/Super+Space (macOS Cmd, often eaten by Spotlight) or
    // Option/Alt+Space (macOS Option) so the fork-to-new-session arming hotkey is
    // reachable across terminals. Reject Ctrl/Hyper combos so other chords still
    // route to their own handlers.
    let has_super = modifiers.contains(KeyModifiers::SUPER);
    let has_alt = modifiers.contains(KeyModifiers::ALT);
    (has_super || has_alt) && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::HYPER)
}

fn input_routes_to_new_session(app: &App) -> bool {
    if !app.route_next_prompt_to_new_session || app.input.is_empty() {
        return false;
    }
    let trimmed = app.input.trim_start();
    !trimmed.starts_with('/') && extract_input_shell_command(trimmed).is_none()
}

fn route_prompt_to_new_session_local(app: &mut App) -> bool {
    if !input_routes_to_new_session(app) {
        return false;
    }

    app.route_next_prompt_to_new_session = false;
    let prepared = take_prepared_input(app);
    let restored_raw = prepared.raw_input.clone();
    let restored_images = prepared.images.clone();
    match commands::launch_prompt_in_new_session_local(app, prepared.expanded, prepared.images) {
        Ok(_) => true,
        Err(error) => {
            app.input = restored_raw;
            app.pasted_contents = prepared.pastes;
            app.cursor_pos = app.input.len();
            app.pending_images = restored_images;
            app.set_status_notice("Prompt launch failed");
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to launch prompt in a new session: {}",
                error
            )));
            true
        }
    }
}

pub(super) fn handle_alternate_enter(app: &mut App) {
    if app.activate_picker_from_preview() {
        return;
    }

    if app.input.is_empty() {
        return;
    }

    if reject_oversized_input(app) {
        return;
    }

    if route_prompt_to_new_session_local(app) {
        return;
    }

    match send_action(app, true) {
        SendAction::Submit => app.submit_input(),
        SendAction::Interleave => {
            let prepared = take_prepared_input(app);
            stage_local_interleave(app, prepared.expanded, prepared.images);
        }
    }
}

pub(super) fn take_prepared_input(app: &mut App) -> PreparedInput {
    let raw_input = std::mem::take(&mut app.input);
    app.clear_suggestion_dismissal();
    let expanded = expand_paste_placeholders(app, &raw_input);
    app.record_prompt_history(&raw_input);
    let pastes = std::mem::take(&mut app.pasted_contents);
    let images = std::mem::take(&mut app.pending_images);
    app.cursor_pos = 0;
    app.clear_input_undo_history();
    app.clear_input_selection();
    PreparedInput {
        raw_input,
        expanded,
        images,
        pastes,
    }
}

pub(super) fn stage_local_interleave(
    app: &mut App,
    content: String,
    images: Vec<(String, String)>,
) {
    app.interleave_message = Some(content);
    app.interleave_images = images;
    app.set_status_notice("⏭ Sending now (interleave)");
}

fn attach_image(app: &mut App, media_type: String, base64_data: String) {
    let size_kb = base64_data.len() / 1024;
    app.pending_images.push((media_type.clone(), base64_data));
    let placeholder = format!("[image {}]", app.pending_images.len());
    app.remember_input_undo_state();
    app.replace_input_range(app.cursor_pos..app.cursor_pos, &placeholder);
    app.cursor_pos += placeholder.len();
    app.sync_model_picker_preview_from_input();
    app.set_status_notice(format!("Pasted {} ({} KB)", media_type, size_kb));
}

impl App {
    const RESIZE_REDRAW_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(33);

    /// Try to paste whatever is in the clipboard.
    /// Prefers text when available, otherwise falls back to image data.
    /// Used by Ctrl+V handlers in both local and remote mode.
    pub(super) fn paste_from_clipboard(&mut self) {
        paste_from_clipboard(self);
    }

    /// Queue a message to be sent later
    /// Handle bracketed paste: store text content (image URLs are still detected inline)
    pub(super) fn handle_paste(&mut self, text: String) {
        handle_paste(self, text);
    }

    /// Expand paste placeholders in input with actual content
    pub(super) fn expand_paste_placeholders(&mut self, input: &str) -> String {
        expand_paste_placeholders(self, input)
    }

    /// Send an interleave message immediately to the server as a soft interrupt.
    /// Skips the intermediate buffer stage - goes directly to pending_soft_interrupts.
    pub(super) async fn send_interleave_now(
        &mut self,
        content: String,
        images: Vec<(String, String)>,
        remote: &mut crate::alphacode_tui::tui::backend::RemoteConnection,
    ) {
        remote::send_interleave_now(self, content, images, remote).await;
    }

    /// Retrieve all pending unsent messages into the input for editing.
    /// Priority: pending soft interrupts first, then interleave, then queued.
    /// Returns true if pending soft interrupts were retrieved (caller should cancel on server).
    pub(super) fn retrieve_pending_message_for_edit(&mut self) -> bool {
        retrieve_pending_message_for_edit(self)
    }

    pub(super) fn send_action(&self, shift: bool) -> SendAction {
        send_action(self, shift)
    }
}

#[cfg(test)]
#[path = "input/terminal_control_sequence_tests.rs"]
mod terminal_control_sequence_tests;

#[path = "input/clipboard.rs"]
mod clipboard;
pub(super) use clipboard::ClipboardPasteEcho;
use clipboard::active_clipboard_session_id;
pub(super) use clipboard::cut_input_line_to_clipboard;
use clipboard::download_image_url_content;
pub(super) use clipboard::is_clipboard_paste_shortcut;
pub(super) use clipboard::paste_from_clipboard;
pub(super) use clipboard::paste_from_clipboard_shortcut;
#[cfg(test)]
use clipboard::preferred_wayland_text_type;
use clipboard::publish_clipboard_result;
use clipboard::spawn_blocking_or_thread;

#[path = "input/paste.rs"]
mod paste;
pub(super) use paste::consume_paste_trailing_enter;
pub(super) use paste::expand_paste_placeholders;
pub(super) use paste::handle_paste;
pub(super) use paste::handle_text_input;
pub(super) use paste::insert_input_text;
pub(super) use paste::parse_dropped_paths;
pub(super) use paste::promote_dropped_images;
pub(super) use paste::strip_terminal_control_sequences;

#[path = "input/keybindings.rs"]
mod keybindings;
pub(super) use keybindings::delete_input_to_end;
pub(super) use keybindings::delete_input_to_start;
pub(super) use keybindings::delete_input_word_back;
pub(super) use keybindings::handle_alt_key;
pub(super) use keybindings::handle_basic_key;
pub(super) use keybindings::handle_control_key;
pub(super) use keybindings::handle_enter;
pub(super) use keybindings::handle_global_control_shortcuts;
pub(super) use keybindings::handle_input_selection_key;
pub(super) use keybindings::handle_modal_key;
pub(super) use keybindings::handle_navigation_shortcuts;
pub(super) use keybindings::handle_pre_control_shortcuts;
pub(super) use keybindings::handle_visible_copy_shortcut;
pub(super) use keybindings::handle_workspace_widget_shortcut;
pub(super) use keybindings::is_scroll_only_key;

#[path = "input/submission.rs"]
mod submission;

#[path = "input/history_navigation.rs"]
mod history_navigation;
pub(super) use history_navigation::clear_input_for_escape;
pub(super) use history_navigation::handle_multiline_input_navigation;
pub(super) use history_navigation::handle_prompt_history_navigation;
pub(super) use history_navigation::is_prompt_recall_modifier;
pub(super) use history_navigation::text_input_for_key;
pub(super) use history_navigation::text_input_for_key_event;

#[path = "input/event_routing.rs"]
mod event_routing;

#[path = "input/vim_composer.rs"]
mod vim_composer;
pub(super) use vim_composer::handle_vim_composer_key;

#[cfg(test)]
pub(crate) use clipboard::cut_input_line_to_clipboard_with;

#[cfg(test)]
pub(crate) use paste::handle_text_paste;
