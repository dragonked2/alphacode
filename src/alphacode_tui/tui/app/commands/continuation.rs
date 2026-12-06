//! Continuation.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::alphacode_tui::tui::app) struct TodoConfidenceSummary {
    pub completion_average: Option<u8>,
    pub completion_confidence_needs_validation: bool,
    pub confidence_spike_detected: bool,
    pub needs_more_work: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::alphacode_tui::tui::app) enum PokeCommand {
    Trigger,
    On,
    Off,
    Status,
}

pub(in crate::alphacode_tui::tui::app) enum PokeActivation {
    EnabledNoIncomplete,
    Queued,
    SendNow {
        incomplete_count: usize,
        poke_msg: String,
    },
}

pub(in crate::alphacode_tui::tui::app) fn parse_poke_command(
    trimmed: &str,
) -> Option<Result<PokeCommand, String>> {
    match trimmed {
        "/poke" => Some(Ok(PokeCommand::Trigger)),
        "/poke on" => Some(Ok(PokeCommand::On)),
        "/poke off" => Some(Ok(PokeCommand::Off)),
        "/poke status" => Some(Ok(PokeCommand::Status)),
        _ if trimmed.starts_with("/poke ") => Some(Err("Usage: /poke [on|off|status]".to_string())),
        _ => None,
    }
}

pub(in crate::alphacode_tui::tui::app) fn is_poke_message(message: &str) -> bool {
    crate::todo::is_auto_poke_message(message)
}

pub(crate) fn is_todo_confidence_summary_message(message: &str) -> bool {
    message.starts_with(TODO_COMPLETION_CONTINUATION_MESSAGE)
        || message.starts_with(TODO_CONFIDENCE_SPIKE_CONTINUATION_MESSAGE)
        || message.starts_with("All todos are done. Todo confidence summary:")
}

pub(in crate::alphacode_tui::tui::app) fn queued_messages_are_only_pokes(
    messages: &[String],
) -> bool {
    !messages.is_empty() && messages.iter().all(|message| is_poke_message(message))
}

pub(in crate::alphacode_tui::tui::app) fn clear_queued_poke_messages(app: &mut App) -> usize {
    let before_queued = app.queued_messages.len();
    app.queued_messages
        .retain(|message| !is_poke_message(message));
    let before_hidden = app.hidden_queued_system_messages.len();
    app.hidden_queued_system_messages
        .retain(|message| !is_todo_confidence_summary_message(message));
    let removed = before_queued.saturating_sub(app.queued_messages.len())
        + before_hidden.saturating_sub(app.hidden_queued_system_messages.len());
    if removed > 0 && !app.has_queued_followups() {
        app.pending_queued_dispatch = false;
    }
    removed
}

pub(in crate::alphacode_tui::tui::app) fn disable_auto_poke(app: &mut App) -> usize {
    let cleared = clear_queued_poke_messages(app);
    app.auto_poke_incomplete_todos = false;
    app.auto_poke_incomplete_attempts = 0;
    app.auto_poke_last_incomplete_ids.clear();
    app.todo_confidence_spike_challenged = false;
    app.todo_completion_gate_attempts = 0;
    app.todo_gate_digest_delivered = false;
    cleared
}

/// Whether `error` is a deterministic model/endpoint-capability failure that can
/// never succeed by resending the identical request: the configured model is not
/// valid for the configured endpoint (e.g. Volcengine Ark's coding-plan endpoint
/// returning `404 UnsupportedModel` for a model that lacks the coding plan
/// feature, or a plain model-not-found). Unlike the broader
/// [`is_non_retryable_auto_poke_error`] set (which also covers billing, payload
/// size, auth, etc.), this is narrow enough that we can fail fast *regardless of
/// auto-poke* during reconnect/recovery continuation instead of burning the
/// retry budget on a request that is structurally guaranteed to 4xx. See #387.
pub(in crate::alphacode_tui::tui::app) fn is_fatal_model_endpoint_error(error: &str) -> bool {
    crate::alphacode_provider_core::error_classification::is_model_endpoint_rejection(error)
}

pub(in crate::alphacode_tui::tui::app) fn stop_auto_poke_for_non_retryable_error(
    app: &mut App,
    error: &str,
) -> bool {
    if !app.auto_poke_incomplete_todos || !is_non_retryable_auto_poke_error(error) {
        return false;
    }

    let cleared = disable_auto_poke(app);
    app.rate_limit_pending_message = None;
    app.rate_limit_reset = None;
    app.push_display_message(DisplayMessage::system(format!(
        "🛑 The last request failed in a way that retrying won't fix, so we stopped poking.{} Fix the request or session, then /poke to resume.",
        if cleared == 0 {
            String::new()
        } else {
            format!(
                " Cleared {} queued poke follow-up{}.",
                cleared,
                if cleared == 1 { "" } else { "s" }
            )
        }
    )));
    app.set_status_notice("Poke stopped: this error won't fix itself");
    true
}

pub(in crate::alphacode_tui::tui::app) fn poke_disabled_message(cleared: usize) -> String {
    format!(
        "Auto-poke disabled.{}",
        if cleared == 0 {
            String::new()
        } else {
            format!(
                " Cleared {} queued poke follow-up{}.",
                cleared,
                if cleared == 1 { "" } else { "s" }
            )
        }
    )
}

pub(in crate::alphacode_tui::tui::app) fn poke_enabled_without_incomplete_message() -> String {
    "Auto-poke enabled. Nothing unfinished right now; we'll poke the agent if it stops with todos left.".to_string()
}

pub(in crate::alphacode_tui::tui::app) fn poke_queued_display_message() -> String {
    format!(
        "👉 Poke queued. We'll re-check for unfinished todos after this turn. {}",
        POKE_OFF_UI_HINT
    )
}

pub(in crate::alphacode_tui::tui::app) fn poke_triggered_display_message(
    incomplete_count: usize,
) -> String {
    format!(
        "👉 {} incomplete todo{}. We poked the agent. {}",
        incomplete_count,
        if incomplete_count == 1 { "" } else { "s" },
        POKE_OFF_UI_HINT,
    )
}

pub(in crate::alphacode_tui::tui::app) fn activate_auto_poke(app: &mut App) -> PokeActivation {
    let incomplete = incomplete_poke_todos(app);
    app.auto_poke_incomplete_todos = true;
    app.auto_poke_incomplete_attempts = 0;
    app.auto_poke_last_incomplete_ids.clear();
    app.todo_confidence_spike_challenged = false;
    app.todo_completion_gate_attempts = 0;
    // Re-arming starts a fresh review cycle, so the deferred quality digest is
    // eligible to be delivered again for the upcoming work.
    app.todo_gate_digest_delivered = false;
    // Re-arming is an explicit user action: give the guardrail circuit
    // breaker its full budget again (the user likely rephrased the task).
    app.consecutive_guardrail_stops = 0;
    app.turn_guardrail_stopped = false;
    app.set_status_notice("Poke: ON");

    if incomplete.is_empty() {
        return PokeActivation::EnabledNoIncomplete;
    }

    if app.is_processing {
        app.set_status_notice("Poke queued after current turn");
        PokeActivation::Queued
    } else {
        let incomplete_count = incomplete.len();
        let poke_msg = build_poke_message(&incomplete);
        PokeActivation::SendNow {
            incomplete_count,
            poke_msg,
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn activate_auto_poke_local(app: &mut App) {
    match activate_auto_poke(app) {
        PokeActivation::EnabledNoIncomplete => {
            app.push_display_message(DisplayMessage::system(
                poke_enabled_without_incomplete_message(),
            ));
        }
        PokeActivation::Queued => {
            app.push_display_message(DisplayMessage::system(poke_queued_display_message()));
        }
        PokeActivation::SendNow {
            incomplete_count,
            poke_msg,
        } => {
            app.push_display_message(DisplayMessage::system(poke_triggered_display_message(
                incomplete_count,
            )));

            app.add_provider_message(Message::user(&poke_msg));
            app.session.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: poke_msg,
                    cache_control: None,
                }],
            );
            let _ = app.session.save();

            app.is_processing = true;
            app.status = ProcessingStatus::Sending;
            app.clear_streaming_render_state();
            app.stream_buffer.clear();
            app.thought_line_inserted = false;
            app.thinking_prefix_emitted = false;
            app.thinking_buffer.clear();
            app.streaming_tool_calls.clear();
            app.batch_progress = None;
            app.streaming.streaming_input_tokens = 0;
            app.streaming.streaming_output_tokens = 0;
            app.streaming.streaming_cache_read_tokens = None;
            app.streaming.streaming_cache_creation_tokens = None;
            app.kv_cache.current_api_usage_recorded = false;
            app.upstream_provider = None;
            app.status_detail = None;
            app.reset_streaming_tps();
            app.processing_started = Some(Instant::now());
            app.visible_turn_started = Some(Instant::now());
            app.pending_turn = true;
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn toggle_auto_poke_hotkey_local(app: &mut App) {
    if app.auto_poke_incomplete_todos {
        let cleared = disable_auto_poke(app);
        app.set_status_notice("Poke: OFF");
        app.push_display_message(DisplayMessage::system(poke_disabled_message(cleared)));
    } else {
        activate_auto_poke_local(app);
    }
}

pub(in crate::alphacode_tui::tui::app) fn poke_status_message(app: &App) -> String {
    let incomplete = incomplete_poke_todos(app);
    let queued_followup = app
        .queued_messages
        .iter()
        .any(|message| is_poke_message(message))
        || app
            .hidden_queued_system_messages
            .iter()
            .any(|message| is_todo_confidence_summary_message(message));
    let mut message = format!(
        "Auto-poke: {}. {} incomplete todo{}.",
        if app.auto_poke_incomplete_todos {
            "ON"
        } else {
            "OFF"
        },
        incomplete.len(),
        if incomplete.len() == 1 { "" } else { "s" }
    );
    if queued_followup {
        message.push_str(" A follow-up poke is queued.");
    }
    if app.is_processing {
        message.push_str(" A turn is currently running.");
    }
    message
}

pub(in crate::alphacode_tui::tui::app) fn active_session_id(app: &App) -> String {
    if app.is_remote {
        app.remote_session_id
            .clone()
            .unwrap_or_else(|| app.session.id.clone())
    } else {
        app.session.id.clone()
    }
}

pub(in crate::alphacode_tui::tui::app) fn poke_todos(app: &App) -> Vec<crate::todo::TodoItem> {
    crate::todo::load_todos(&active_session_id(app)).unwrap_or_default()
}

pub(in crate::alphacode_tui::tui::app) fn is_incomplete_poke_todo(
    todo: &crate::todo::TodoItem,
) -> bool {
    todo.status != "completed" && todo.status != "cancelled"
}

pub(crate) fn incomplete_poke_todos(app: &App) -> Vec<crate::todo::TodoItem> {
    poke_todos(app)
        .into_iter()
        .filter(is_incomplete_poke_todo)
        .collect()
}

pub(in crate::alphacode_tui::tui::app) fn build_poke_message(
    incomplete: &[crate::todo::TodoItem],
) -> String {
    crate::todo::build_auto_poke_message(incomplete.len())
}

pub(super) fn todo_confidence_weight(priority: &str) -> u32 {
    match priority {
        "high" => 3,
        "medium" => 2,
        _ => 1,
    }
}

pub(super) fn weighted_confidence_average(
    scores: impl IntoIterator<Item = (u8, u32)>,
) -> Option<u8> {
    let mut weighted_sum = 0u32;
    let mut total_weight = 0u32;
    for (score, weight) in scores {
        weighted_sum += u32::from(score) * weight;
        total_weight += weight;
    }
    if total_weight == 0 {
        None
    } else {
        Some(((weighted_sum + total_weight / 2) / total_weight) as u8)
    }
}

/// Build the model-facing confidence-gate continuation. `repeat` selects the
/// short one-line variant: the first gate emission gets the full continuation
/// (reasoning + named todos); back-to-back repeats get a one-liner so small
/// models act instead of re-reading their own coaching every attempt.
pub(in crate::alphacode_tui::tui::app) fn build_todo_confidence_summary_message_with_repeat(
    todos: &[crate::todo::TodoItem],
    repeat: bool,
) -> String {
    let summary = todo_confidence_summary(todos);
    if summary.confidence_spike_detected && !summary.completion_confidence_needs_validation {
        if repeat {
            crate::todo::build_todo_confidence_spike_repeat_message(todos)
        } else {
            crate::todo::build_todo_confidence_spike_continuation_message(todos)
        }
    } else if repeat {
        crate::todo::build_todo_completion_repeat_message(todos)
    } else {
        crate::todo::build_todo_completion_continuation_message(todos)
    }
}

pub(in crate::alphacode_tui::tui::app) fn todo_confidence_summary(
    todos: &[crate::todo::TodoItem],
) -> TodoConfidenceSummary {
    let completed: Vec<&crate::todo::TodoItem> = todos
        .iter()
        .filter(|todo| todo.status == "completed")
        .collect();
    let completion_scores: Vec<(&crate::todo::TodoItem, u8, u32)> = completed
        .iter()
        .filter_map(|todo| {
            todo.completion_confidence
                .map(|score| (*todo, score, todo_confidence_weight(&todo.priority)))
        })
        .collect();
    let completion_average = weighted_confidence_average(
        completion_scores
            .iter()
            .map(|(_, score, weight)| (*score, *weight)),
    );
    let missing_completion_confidence = completed
        .iter()
        .filter(|todo| todo.completion_confidence.is_none())
        .count();
    // Only flag below-threshold if the model hasn't recorded a confidence at all.
    // If completion_confidence IS set (even below threshold), the model has made
    // an honest assessment; we shouldn't keep nudging it to inflate the number.
    let below_threshold_count = 0;
    let completion_confidence_needs_validation = completion_average
        .map(|avg| avg < TODO_CONFIDENCE_THRESHOLD)
        .unwrap_or(true)
        || missing_completion_confidence > 0
        || below_threshold_count > 0;
    let confidence_spike_detected = !crate::todo::spike_completed_todos(todos).is_empty();
    let needs_more_work = completion_confidence_needs_validation || confidence_spike_detected;

    TodoConfidenceSummary {
        completion_average,
        completion_confidence_needs_validation,
        confidence_spike_detected,
        needs_more_work,
    }
}

pub(in crate::alphacode_tui::tui::app) fn format_todo_completion_confidence(
    summary: TodoConfidenceSummary,
) -> String {
    match summary.completion_average {
        Some(avg) => format!("{}%", avg),
        None => "unknown".to_string(),
    }
}
