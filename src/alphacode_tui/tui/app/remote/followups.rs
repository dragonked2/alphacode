//! Followups.
use super::*;

/// Watchdog for the "stuck on loading session…" bug.
///
/// Every remote prompt path is gated behind `RemoteConnection::has_loaded_history()`:
/// `submit_prepared_remote_input` parks prompts in `pending_prompt_before_history`,
/// and `process_remote_followups` returns early at the `!has_loaded_history()`
/// gate. That gate only clears when the server delivers a `History` event. If
/// that event never arrives after a (re)connect or reload handoff (dropped
/// event, momentarily busy agent, or a path that returned without history), the
/// client is stuck forever showing "loading session…" and the only escape is a
/// manual `/restart`.
///
/// This watchdog detects a connection that has been waiting too long for the
/// bootstrap history and re-requests it a bounded number of times. If history
/// still never loads, it surfaces an actionable message instead of leaving the
/// user staring at a frozen header.
pub(super) async fn recover_stuck_remote_history(
    app: &mut App,
    remote: &mut RemoteConnection,
) -> bool {
    // Once history has loaded the watchdog has nothing to do; make sure its
    // budget is cleared so a later rewind-triggered reload starts fresh.
    if remote.has_loaded_history() {
        if app.remote_history_wait_started.is_some() {
            app.clear_remote_history_wait();
        }
        return false;
    }

    // A pending server reload intentionally leaves history unloaded until the
    // reload fires (see `process_remote_followups`); don't fight that path.
    if app.pending_server_reload {
        return false;
    }

    // Only meaningful for an established remote client connection. During the
    // initial connect/reconnect handshake the run loop drives history loading
    // directly, and there is no point re-requesting before we've attached.
    if !app.is_remote {
        return false;
    }

    let now = Instant::now();
    let waited = match app.remote_history_wait_started {
        Some(started) => now.saturating_duration_since(started),
        None => {
            // Begin tracking from the first tick that observes unloaded history
            // on a live connection.
            app.remote_history_wait_started = Some(now);
            return false;
        }
    };

    if waited < REMOTE_HISTORY_RECOVERY_FIRST_DELAY {
        return false;
    }

    // A large newline-delimited History event may take longer than the
    // watchdog delay to arrive. Once any part of a frame is buffered, the
    // response was not dropped: it is actively being assembled by the reader.
    // Re-requesting here queues another complete (potentially tens-of-MB)
    // History payload behind the first and can keep the connection saturated
    // for minutes. Let the in-flight frame finish instead.
    if remote.has_buffered_inbound_frame() {
        return false;
    }

    if app.remote_history_recovery_attempts >= REMOTE_HISTORY_RECOVERY_MAX_ATTEMPTS {
        // We've exhausted re-requests. Surface a one-time actionable hint so the
        // user isn't stuck on a silent "loading session…" forever.
        if app.remote_history_recovery_last_attempt.is_some() {
            crate::logging::warn(
                "Remote history never loaded after repeated re-requests; session is stuck on \
                 'loading session…'. Advising /restart.",
            );
            app.push_display_message(DisplayMessage::system(
                "⚠ Still loading session… the server hasn't sent the conversation history. \
                 This usually clears on its own; if it persists, run /restart to reconnect."
                    .to_string(),
            ));
            app.set_status_notice("Session history not loading - try /restart");
            // Clear last_attempt so we don't repeat the message every tick, but
            // keep attempts at max so we don't re-enter the retry path.
            app.remote_history_recovery_last_attempt = None;
            return true;
        }
        return false;
    }

    // Rate-limit re-requests so we don't flood the server.
    if let Some(last) = app.remote_history_recovery_last_attempt
        && now.saturating_duration_since(last) < REMOTE_HISTORY_RECOVERY_RETRY_INTERVAL
    {
        return false;
    }

    app.remote_history_recovery_attempts += 1;
    app.remote_history_recovery_last_attempt = Some(now);
    crate::logging::warn(&format!(
        "Remote history still not loaded after {}s; re-requesting session history (attempt {}/{}, session={:?})",
        waited.as_secs(),
        app.remote_history_recovery_attempts,
        REMOTE_HISTORY_RECOVERY_MAX_ATTEMPTS,
        app.remote_session_id,
    ));
    match remote.request_history().await {
        Ok(_) => {
            app.set_status_notice("Loading session… re-requesting history");
        }
        Err(err) => {
            crate::logging::error(&format!(
                "History recovery re-request failed: {err}; will retry on next watchdog tick"
            ));
        }
    }
    true
}

/// Record (once per distinct reason) why the restored startup auto-submit is
/// being deferred. This makes "headed-spawn prompt seen but never sent" cases
/// debuggable without spamming a log line on every event-loop tick.
pub(super) fn note_startup_submit_deferred(app: &mut App, reason: &'static str) {
    if !app.submit_input_on_startup {
        // Nothing pending; clear any stale reason so the next deferral logs.
        app.startup_submit_deferred_reason = None;
        return;
    }
    if app.startup_submit_deferred_reason == Some(reason) {
        return;
    }
    app.startup_submit_deferred_reason = Some(reason);
    crate::logging::info(&format!(
        "Startup auto-submit deferred: {reason} (input_chars={}, pending_images={})",
        app.input.chars().count(),
        app.pending_images.len(),
    ));
}

/// Fire a pending server reload (newer binary on disk, or a server/client
/// runtime-identity mismatch that the History handler intentionally deferred).
///
/// Extracted so it can run BEFORE the `has_loaded_history` gate in
/// `process_remote_followups`: the runtime-identity defer path never marks
/// history as loaded, so the reload must be allowed to fire while history is
/// still pending, otherwise the connection stalls indefinitely on
/// "Loading session...".
pub(super) async fn dispatch_pending_server_reload(app: &mut App, remote: &mut RemoteConnection) {
    app.pending_server_reload = false;
    if app.auto_server_reload {
        // Defense-in-depth for issue #277: a correct reload only needs to
        // happen once. If we keep being told a newer binary is available
        // after several auto-reloads, treat it as a false-positive loop and
        // stop hammering the server (which would otherwise flicker the UI).
        const MAX_AUTO_SERVER_RELOADS: u32 = 3;
        if app.server_auto_reload_attempts >= MAX_AUTO_SERVER_RELOADS {
            crate::logging::warn(&format!(
                "Suppressing server auto-reload after {} attempts; server keeps reporting an update (possible reload loop, issue #277)",
                app.server_auto_reload_attempts
            ));
            app.push_display_message(DisplayMessage::system(
                "ℹ Server keeps reporting a newer binary after repeated reloads; auto-reload paused to avoid a loop. Use `/reload` manually if needed.".to_string(),
            ));
            app.set_status_notice("Server auto-reload paused (possible loop)");
        } else {
            app.server_auto_reload_attempts += 1;
            app.append_reload_message("Reloading server with newer binary...");
            if let Err(err) = remote.reload().await {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to auto-reload server: {}. Use `/reload` to retry.",
                    err
                )));
                app.set_status_notice("Server update available - auto reload failed");
            }
        }
    } else {
        app.push_display_message(DisplayMessage::system(
            "ℹ Newer server binary detected. Auto-reload is disabled by `display.auto_server_reload = false`. Use `/reload` manually when you're ready.".to_string(),
        ));
        app.set_status_notice("Server update available - manual /reload recommended");
    }
}

pub(super) async fn stop_remote_repetition_if_needed(
    app: &mut App,
    remote: &mut RemoteConnection,
) -> bool {
    if !app.repetition_stop_requested || !app.is_processing || app.repetition_remote_cancel_sent {
        return false;
    }

    app.repetition_remote_cancel_sent = true;
    app.rollback_streaming_attempt();
    app.set_batch_progress(None);
    app.push_display_message(DisplayMessage::system(
        "Repeated output detected. A stop request was sent to the server and this partial response was cleared from the view. Check the server transcript before retrying.",
    ));
    app.set_status_notice("Stopping remote generation: repeated output detected");
    if let Err(error) = remote.cancel_with_reason("repetition_guard").await {
        crate::logging::warn(&format!(
            "Failed to send remote cancellation after repeated output: {error}"
        ));
        app.set_status_notice("Repeated output detected; remote cancellation failed");
    }
    true
}

pub(in crate::alphacode_tui::tui::app) async fn process_remote_followups(
    app: &mut App,
    remote: &mut RemoteConnection,
) {
    // A pending *server* reload must be dispatched even when the bootstrap
    // History payload was intentionally deferred. The runtime-identity /
    // stale-binary guard in the History handler sets `pending_server_reload =
    // true` and returns WITHOUT marking history as loaded, by design: we want to
    // reload the server before applying any session state. If the
    // `has_loaded_history` gate below ran first, the reload would never fire,
    // history would stay unloaded forever, and every typed prompt would be stuck
    // behind "Loading session..." until the user restarted (server/client binary
    // mismatch reload-handoff stall).
    if app.pending_server_reload && !app.is_processing {
        dispatch_pending_server_reload(app, remote).await;
        return;
    }

    if stop_remote_repetition_if_needed(app, remote).await {
        return;
    }

    if !remote.has_loaded_history() {
        note_startup_submit_deferred(app, "remote history not loaded yet");
        return;
    }

    // A staged dispatch policy (`/mode`, custom-agent restriction)
    // must reach the daemon before any queued turn below is sent —
    // but a one-shot restriction staged for a queued turn must wait
    // until the running turn finishes, or that turn's completion
    // would clear the overlay before the agent turn starts.
    let defer_one_shot = app.is_processing
        && app
            .pending_dispatch_policy
            .as_ref()
            .is_some_and(|policy| policy.one_shot);
    if !defer_one_shot {
        super::input_dispatch::drain_pending_dispatch_policy(app, remote).await;
    }

    let _ = recover_stranded_soft_interrupts(app, remote).await;

    if app.recovered_queue_held_for_user_submit {
        note_startup_submit_deferred(app, "recovered queue awaits explicit submit");
        return;
    }

    if app.pending_queued_dispatch {
        note_startup_submit_deferred(app, "pending_queued_dispatch in progress");
        return;
    }

    if !app.remote_model_switch_in_flight
        && !app.is_processing
        && let Some(payload) = app.pending_fallback_resend.take()
    {
        // A fallback offer was accepted and the server confirmed the route
        // switch: resend the failed turn's payload on the new route. The
        // original user message is already in the transcript from the failed
        // attempt, so do not echo it again; just clear the input box if the
        // error path restored the prompt there.
        if let Some(raw_input) = payload.raw_input.as_deref()
            && app.input == raw_input
            && app.pasted_contents == payload.pastes
        {
            app.input.clear();
            app.pasted_contents.clear();
            app.cursor_pos = 0;
            app.clear_input_undo_history();
            app.clear_input_selection();
        }
        app.last_submitted_input = payload.raw_input.clone();
        app.last_submitted_pastes = payload.pastes;
        crate::logging::info("Resending failed turn after accepted fallback route switch");
        if let Err(error) = begin_remote_send(
            app,
            remote,
            payload.content,
            payload.images,
            payload.is_system,
            payload.system_reminder,
            payload.auto_retry,
            0,
        )
        .await
        {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to resend after fallback switch: {}",
                error
            )));
            app.set_status_notice("Fallback resend failed");
        }
        return;
    }

    if !app.remote_model_switch_in_flight
        && !app.auth_catalog_refresh_pending
        && !app.is_processing
        && let Some(prepared) = app.pending_prompt_after_model_switch.take()
    {
        if let Err(error) = submit_prepared_remote_input(app, remote, prepared).await {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to submit prompt after model switch: {}",
                error
            )));
            app.set_status_notice("Queued prompt failed");
        }
        return;
    }

    // Now that history is loaded (guaranteed by the gate above), dispatch any
    // prompt that the user submitted during the pre-history window. Submitting
    // it earlier would have been clobbered by the bootstrap History payload's
    // `session_changed` clear; deferring here fixes the intermittent
    // "first prompt vanishes / weird render" bug.
    if !app.is_processing
        && let Some(prepared) = app.pending_prompt_before_history.take()
    {
        crate::logging::info(
            "Dispatching prompt that was held until remote history finished loading",
        );
        if let Err(error) = submit_prepared_remote_input(app, remote, prepared).await {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to submit prompt after session load: {}",
                error
            )));
            app.set_status_notice("Prompt failed");
        }
        return;
    }

    let synthetic_startup_dispatch = app.is_processing
        && app.current_message_id.is_none()
        && app.remote_resume_activity.is_none()
        && (app.submit_input_on_startup
            || !app.queued_messages.is_empty()
            || !app.hidden_queued_system_messages.is_empty());

    if synthetic_startup_dispatch {
        crate::logging::info(
            "Dispatching restored startup/queued followup without active remote message id",
        );
        app.is_processing = false;
        app.status = ProcessingStatus::Idle;
        app.processing_started = None;
        app.clear_visible_turn_started();
        app.replay_processing_started_ms = None;
        app.replay_elapsed_override = None;
    }

    if app.submit_input_on_startup && !app.is_processing {
        app.submit_input_on_startup = false;
        app.startup_submit_deferred_reason = None;
        if !app.input.is_empty() || !app.pending_images.is_empty() {
            crate::logging::info(&format!(
                "Startup auto-submit firing: input_chars={} pending_images={}",
                app.input.chars().count(),
                app.pending_images.len(),
            ));
            let prepared = input::take_prepared_input(app);
            if let Err(error) = submit_prepared_remote_input(app, remote, prepared).await {
                crate::logging::warn(&format!("Startup auto-submit failed: {error}"));
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to submit startup prompt: {}",
                    error
                )));
                app.set_status_notice("Startup prompt failed");
            }
            return;
        } else {
            crate::logging::warn(
                "Startup auto-submit skipped: submit flag was set but input and pending images are both empty",
            );
        }
    } else if app.submit_input_on_startup && app.is_processing {
        note_startup_submit_deferred(app, "session still processing (is_processing=true)");
    }

    if app.pending_background_client_reload.is_some() && !app.is_processing {
        app.maybe_finish_background_client_reload();
        return;
    }

    if app.pending_split_request && !app.is_processing {
        app.pending_split_request = false;
        let flow_label = app
            .pending_split_label
            .clone()
            .unwrap_or_else(|| "Split".to_string());
        begin_remote_split_launch(app, &flow_label);
        if let Err(error) = remote.split().await {
            finish_remote_split_launch(app);
            let had_startup = app.pending_split_startup_message.take().is_some();
            app.pending_split_parent_session_id = None;
            let had_prompt = app.pending_split_prompt.take().is_some();
            let label = app.pending_split_label.take();
            app.pending_split_model_override = None;
            app.pending_split_provider_key_override = None;
            let flow_label = label.unwrap_or(flow_label);
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to launch {} session: {}",
                flow_label.to_lowercase(),
                error
            )));
            if had_startup || had_prompt {
                app.set_status_notice(format!("{} launch failed", flow_label));
            }
        }
        return;
    }

    if app.pending_transfer_request && !app.is_processing {
        app.pending_transfer_request = false;
        let flow_label = app
            .pending_split_label
            .clone()
            .unwrap_or_else(|| "Transfer".to_string());
        begin_remote_split_launch(app, &flow_label);
        if let Err(error) = remote.transfer().await {
            finish_remote_split_launch(app);
            let label = app.pending_split_label.take().unwrap_or(flow_label);
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to launch {} session: {}",
                label.to_lowercase(),
                error
            )));
            app.set_status_notice(format!("{} launch failed", label));
        }
        return;
    }

    if app.is_processing {
        if let Some(interleave_msg) = app.interleave_message.take()
            && !interleave_msg.trim().is_empty()
        {
            let interleave_images = std::mem::take(&mut app.interleave_images);
            let msg_clone = interleave_msg.clone();
            match remote
                .soft_interrupt(interleave_msg, interleave_images, false)
                .await
            {
                Err(e) => {
                    app.push_display_message(DisplayMessage::error(format!(
                        "Failed to queue soft interrupt: {}",
                        e
                    )));
                }
                Ok(request_id) => {
                    app.track_pending_soft_interrupt(request_id, msg_clone);
                }
            }
        }
        return;
    }

    if let Some(interleave_msg) = app.interleave_message.take() {
        // Carry the staged attachments through. A local revert of #627 had this
        // passing `vec![]`, which silently dropped every image on an interleaved
        // send while still compiling, so the comment marks why the take matters.
        let interleave_images = std::mem::take(&mut app.interleave_images);
        if !interleave_msg.trim().is_empty() {
            app.push_display_message(DisplayMessage {
                role: "user".to_string(),
                content: interleave_msg.clone(),
                tool_calls: vec![],
                duration_secs: None,
                title: None,
                tool_data: None,
            });
            if let Err(e) = begin_remote_send(
                app,
                remote,
                interleave_msg,
                interleave_images,
                false,
                None,
                false,
                0,
            )
            .await
            {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to send message: {}",
                    e
                )));
            }
        }
    } else if !app.queued_messages.is_empty() {
        let queued_messages = std::mem::take(&mut app.queued_messages);
        let hidden_reminders = std::mem::take(&mut app.hidden_queued_system_messages);
        let (messages, reminder, display_system_messages) =
            super::super::helpers::partition_queued_messages(queued_messages, hidden_reminders);
        let combined = messages.join("\n\n");
        let preserve_visible_turn =
            super::super::commands::queued_messages_are_only_pokes(&messages);
        let auto_retry = reminder.is_some() && messages.is_empty();
        for msg in display_system_messages {
            app.push_display_message(DisplayMessage::system(msg));
        }
        for msg in &messages {
            if !super::super::commands::is_poke_message(msg) {
                app.push_display_message(DisplayMessage::user(msg.clone()));
            }
        }
        if !combined.is_empty() {
            if preserve_visible_turn {
                app.visible_turn_started.get_or_insert_with(Instant::now);
            } else {
                app.visible_turn_started = Some(Instant::now());
            }
        }
        if begin_remote_send(
            app,
            remote,
            combined.clone(),
            vec![],
            true,
            reminder.clone(),
            auto_retry,
            0,
        )
        .await
        .is_err()
        {
            // Do not drop a dequeued follow-up whose send never reached the
            // server (issue #391); restore it for redispatch after reconnect.
            crate::logging::error(
                "Failed to send queued continuation message; restoring it to the queue",
            );
            if let Some(reminder) = reminder {
                app.hidden_queued_system_messages.insert(0, reminder);
            }
            if !combined.is_empty() {
                app.queued_messages.insert(0, combined);
            }
        }
    } else if !app.hidden_queued_system_messages.is_empty() {
        let reminders = std::mem::take(&mut app.hidden_queued_system_messages);
        let combined = reminders.join("\n\n");
        if begin_remote_send(
            app,
            remote,
            String::new(),
            vec![],
            true,
            Some(combined.clone()),
            true,
            0,
        )
        .await
        .is_err()
        {
            crate::logging::error(
                "Failed to send hidden continuation reminder; restoring it to the queue",
            );
            app.hidden_queued_system_messages.insert(0, combined);
        }
    }
}

/// Recover the "👉 Auto-poking: N incomplete todos" + spinner-forever state
/// where no request is actually in flight.
///
/// `schedule_auto_poke_followup_if_needed` pushes the continuation onto
/// `queued_messages` and sets `pending_queued_dispatch`. The event loop clears
/// that flag and calls `process_remote_followups`, which returns early WITHOUT
/// sending whenever one of its gates is closed (history not loaded, an earlier
/// pending prompt/split/transfer branch returning first, or `is_processing`
/// still true from a turn whose terminal event was dropped). The flag is
/// already consumed by then, and nothing re-arms it: the follow-up sits in
/// `queued_messages`, `App::is_processing()` keeps reporting true because the
/// queue is non-empty, and the spinner spins while the model is idle.
///
/// `detect_and_cancel_stall` does not cover this: it only runs while
/// `app.is_processing`, which is false in this variant. So track how long a
/// queued follow-up has been idle-but-undispatched and re-arm the dispatch past
/// the timeout, logging it so a recurrence is diagnosable from logs alone.
pub(super) fn detect_starved_queued_followup(app: &mut App) -> bool {
    let starved_candidate =
        !app.is_processing && !app.pending_queued_dispatch && app.has_queued_followups();
    if !starved_candidate {
        app.queued_followup_starved_since = None;
        return false;
    }
    let since = *app
        .queued_followup_starved_since
        .get_or_insert_with(Instant::now);
    let idle_for = since.elapsed();
    if idle_for < QUEUED_FOLLOWUP_STARVATION_TIMEOUT {
        return false;
    }
    crate::logging::warn(&format!(
        "QUEUED_FOLLOWUP_STARVED queued_messages={} hidden_reminders={} interleave={} idle_for_secs={} re-arming dispatch",
        app.queued_messages.len(),
        app.hidden_queued_system_messages.len(),
        app.interleave_message.is_some(),
        idle_for.as_secs(),
    ));
    app.queued_followup_starved_since = None;
    app.pending_queued_dispatch = true;
    true
}

/// Client-side stall budget before the TUI cancels an in-flight turn.
///
/// The server relays provider events over the local socket; when the upstream
/// model reasons silently, no events cross the socket, so a hardcoded short
/// watchdog cannot distinguish a dead connection from a healthy long think
/// (issue #434). Derive it from `[provider] stream_idle_timeout_secs`, scaled by
/// the largest reasoning-effort multiplier because effort is invisible here,
/// plus grace so the server-side idle timeout (which produces a visible error
/// event) always fires first. Never below 2 minutes.
pub(crate) fn stall_timeout() -> Duration {
    const MIN_STALL_TIMEOUT: Duration = Duration::from_secs(2 * 60);
    crate::alphacode_provider_core::transport::stream_event_watchdog_timeout()
        .saturating_add(Duration::from_secs(30))
        .max(MIN_STALL_TIMEOUT)
}

/// Human-readable stall duration for user-facing stall messages, e.g.
/// "2 minutes", "3.5 minutes", or "90 seconds".
pub(crate) fn format_stall_duration(timeout: Duration) -> String {
    let secs = timeout.as_secs();
    if secs < 120 {
        format!("{} seconds", secs)
    } else if secs.is_multiple_of(60) {
        format!("{} minutes", secs / 60)
    } else {
        format!("{:.1} minutes", secs as f64 / 60.0)
    }
}

pub(super) async fn detect_and_cancel_stall(app: &mut App, remote: &mut RemoteConnection) {
    let stall_timeout = stall_timeout();
    let is_running_tool = matches!(app.status, ProcessingStatus::RunningTool(_));
    if app.is_processing && !is_running_tool {
        let stalled = app
            .last_stream_activity
            .map(|t| t.elapsed() > stall_timeout)
            .unwrap_or_else(|| {
                app.processing_started
                    .map(|t| t.elapsed() > stall_timeout)
                    .unwrap_or(false)
            });
        if stalled {
            if let Some(snapshot) = app.remote_resume_activity.clone() {
                let elapsed = app
                    .last_stream_activity
                    .map(|t| t.elapsed())
                    .or(app.processing_started.map(|t| t.elapsed()));
                crate::logging::warn(&format!(
                    "Protocol stall guard: resumed session {} is still marked processing by history snapshot (tool={:?}, snapshot_age={:?}) but no corroborating live events arrived after {:?}; deferring client-side cancel",
                    snapshot.session_id,
                    snapshot.current_tool_name,
                    snapshot.observed_at.elapsed(),
                    elapsed
                ));
                app.last_stream_activity = Some(Instant::now());
                app.status = match snapshot.current_tool_name {
                    Some(tool_name) => ProcessingStatus::RunningTool(tool_name),
                    None => ProcessingStatus::Thinking(Instant::now()),
                };
                return;
            }
            crate::logging::warn(&format!(
                "Stream stall detected: no server events for {:?}, cancelling",
                app.last_stream_activity
                    .map(|t| t.elapsed())
                    .or(app.processing_started.map(|t| t.elapsed()))
            ));
            let _ = remote.cancel_with_reason("stall_guard").await;
            app.is_processing = false;
            app.clear_visible_turn_started();
            app.status = ProcessingStatus::Idle;
            app.current_message_id = None;
            app.processing_started = None;
            app.last_stream_activity = None;
            if !app.streaming.streaming_text.is_empty() {
                let content = app.take_streaming_text();
                let content = app.collapse_reasoning_for_commit(content);
                if !content.trim().is_empty() {
                    app.push_display_message(DisplayMessage {
                        role: "assistant".to_string(),
                        content,
                        tool_calls: vec![],
                        duration_secs: None,
                        title: None,
                        tool_data: None,
                    });
                }
            }
            let stall_desc = format_stall_duration(stall_timeout);
            if !app.schedule_pending_remote_retry(&format!(
                "⚠ Stream stalled (no response for {stall_desc}). Processing cancelled.",
            )) {
                // Keep a dispatched-but-unfinished queued follow-up on the
                // queue instead of silently dropping it (issue #391).
                let recovered = recover_undelivered_queued_continuation(app, "stream stall");
                app.clear_pending_remote_retry();
                if recovered {
                    app.push_display_message(DisplayMessage::system(format!(
                        "⚠ Stream stalled (no response for {stall_desc}). Processing cancelled. Your queued follow-up stays queued.",
                    )));
                } else {
                    app.push_display_message(DisplayMessage::system(format!(
                        "⚠ Stream stalled (no response for {stall_desc}). Processing cancelled. You can resend your message. Raise `[provider] stream_idle_timeout_secs` in config.toml if your model thinks silently for longer.",
                    )));
                }
            }
        }
    }
}
