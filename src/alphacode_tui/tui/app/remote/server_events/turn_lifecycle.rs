//! Turn lifecycle event application for a remote session.
use super::*;

pub(super) fn apply(
    app: &mut App,
    event: ServerEvent,
    remote: &mut impl RemoteEventState,
    _eager_stream_redraw: bool,
    had_remote_resume_activity: bool,
) -> bool {
    match event {
        ServerEvent::Ack { id } => {
            let _ = app.acknowledge_pending_soft_interrupt(id);
            false
        }
        ServerEvent::Interrupted => {
            let interrupted_duration = app.display_turn_duration_secs();
            crate::logging::info(&format!(
                "REMOTE_INTERRUPT_EVENT_RECEIVED kind=interrupted session={:?} current_message_id={:?} is_processing={} status={:?} streaming_text_bytes={} pending_soft_interrupts={} queued_messages={}",
                app.remote_session_id,
                app.current_message_id,
                app.is_processing,
                app.status,
                app.streaming.streaming_text.len(),
                app.pending_soft_interrupts.len(),
                app.queued_messages.len()
            ));
            let keep_pending_retry = app
                .rate_limit_pending_message
                .as_ref()
                .is_some_and(|pending| pending.auto_retry && app.rate_limit_reset.is_some());
            if !keep_pending_retry {
                app.clear_pending_remote_retry();
            }
            let recovered_local = recover_local_interleave_to_queue(app, "interrupt");
            let ops = app.stream_buffer.flush();
            app.apply_stream_ops(ops);
            if !app.streaming.streaming_text.is_empty() {
                let content = app.take_streaming_text();
                let content = app.collapse_reasoning_for_commit(content);
                if !content.trim().is_empty() {
                    app.push_display_message(DisplayMessage {
                        role: "assistant".to_string(),
                        content,
                        tool_calls: Vec::new(),
                        duration_secs: app.display_turn_duration_secs(),
                        title: None,
                        tool_data: None,
                    });
                }
            }
            if interrupted_duration.is_some() {
                app.push_turn_footer(interrupted_duration);
            }
            app.clear_streaming_render_state();
            app.stream_buffer.clear();
            app.streaming_tool_calls.clear();
            app.set_batch_progress(None);
            app.thought_line_inserted = false;
            app.thinking_prefix_emitted = false;
            app.thinking_buffer.clear();
            if recovered_local || !app.pending_soft_interrupts.is_empty() {
                crate::logging::info(&format!(
                    "Preserving {} pending soft interrupt(s) across interrupt",
                    app.pending_soft_interrupts.len()
                ));
            }
            app.schedule_queued_dispatch_after_interrupt();
            app.push_display_message(DisplayMessage::system("Interrupted"));
            app.is_processing = false;
            app.status = ProcessingStatus::Idle;
            app.stream_message_ended = false;
            app.processing_started = None;
            app.current_message_id = None;
            remote.clear_pending();
            remote.reset_call_output_tokens_seen();
            let auto_poked = super::super::super::local::schedule_turn_end_followups_guarded(app);
            if !auto_poked {
                app.clear_visible_turn_started();
            }
            auto_poked
        }
        ServerEvent::ProviderGuardrail {
            stop_reason,
            message,
            transient_empty,
        } => {
            crate::logging::warn(&format!(
                "{} session={:?} stop_reason={:?}",
                if transient_empty {
                    "PROVIDER_EMPTY_RESPONSE_EVENT"
                } else {
                    "PROVIDER_GUARDRAIL_EVENT"
                },
                app.remote_session_id,
                stop_reason
            ));
            let reason_label = stop_reason
                .as_deref()
                .filter(|r| !r.trim().is_empty())
                .unwrap_or("guardrail");
            // Mark deterministic refusals so the Done handler can count consecutive
            // guardrail stops and stop auto-poke/overnight loops that would
            // otherwise re-send the refused request forever.
            app.turn_guardrail_stopped |= !transient_empty;
            // Plain text prefix: U+1F6E1 shield renders poorly in some
            // terminals (kitty shows a narrow monochrome glyph).
            let label = if transient_empty {
                "upstream"
            } else {
                "guardrail"
            };
            app.push_display_message(DisplayMessage::system(format!("[{}] {}", label, message)));
            app.set_status_notice(if transient_empty {
                "Provider returned an empty response".to_string()
            } else {
                format!("Provider guardrail: {}", reason_label)
            });
            // Guardrail refusals are model-side policy stops: retrying the
            // same model usually refuses again, but a stronger model often
            // handles the same legitimate request. Offer a one-keypress
            // reroute to the strongest Anthropic route and resend. The offer
            // sets its own (more actionable) status notice when armed.
            if !transient_empty {
                app.offer_guardrail_reroute();
            }
            true
        }
        ServerEvent::Done { id } => {
            let mut auto_poked = false;
            let mut completed_current_message = false;
            crate::logging::info(&format!(
                "Client received Done id={}, current_message_id={:?}",
                id, app.current_message_id
            ));
            let has_resumed_turn_evidence = had_remote_resume_activity
                || app.stream_message_ended
                || app.has_streaming_footer_stats()
                || !app.streaming.streaming_text.is_empty()
                || !app.streaming_tool_calls.is_empty()
                || matches!(
                    app.status,
                    ProcessingStatus::Streaming | ProcessingStatus::RunningTool(_)
                );
            let completes_resumed_turn =
                app.current_message_id.is_none() && app.is_processing && has_resumed_turn_evidence;
            if app.current_message_id == Some(id) || completes_resumed_turn {
                if !app.stream_buffer.is_empty() {
                    crate::logging::info(&format!(
                        "Deferring Done id={} until paced stream backlog drains",
                        id
                    ));
                    app.deferred_stream_done_id = Some(id);
                    return true;
                }
                app.deferred_stream_done_id = None;
                let turn_duration_secs = app.display_turn_duration_secs();
                if completes_resumed_turn {
                    crate::logging::info(&format!(
                        "Treating Done id={} as completion for resumed remote activity",
                        id
                    ));
                }
                completed_current_message = true;
                app.clear_pending_remote_retry();
                app.reset_credential_failure_breaker();
                let ops = app.stream_buffer.flush();
                app.apply_stream_ops(ops);
                // The turn can finish with a reasoning region still open (the
                // model streamed reasoning but never sent ReasoningDone and never
                // began answer text). Close it as a hard message boundary so the
                // live-rendered reasoning is anchored/retained instead of being
                // silently stripped by `collapse_reasoning_for_commit` below.
                if app.reasoning_streaming {
                    app.close_reasoning_region(None);
                }
                app.pause_streaming_tps(false);
                if !app.streaming.streaming_text.is_empty() {
                    let duration = app.display_turn_duration_secs();
                    let content = app.take_streaming_text();
                    let content = app.collapse_reasoning_for_commit(content);
                    if !content.trim().is_empty() {
                        app.push_display_message(DisplayMessage {
                            role: "assistant".to_string(),
                            content,
                            tool_calls: vec![],
                            duration_secs: duration,
                            title: None,
                            tool_data: None,
                        });
                    }
                    app.push_turn_footer(duration);
                } else if app.has_streaming_footer_stats() || turn_duration_secs.is_some() {
                    let duration = app.display_turn_duration_secs();
                    app.push_turn_footer(duration);
                }
                crate::alphacode_tui::tui::mermaid::clear_streaming_preview_diagram();
                app.is_processing = false;
                app.status = ProcessingStatus::Idle;
                app.stream_message_ended = false;
                // Turn completed successfully; drop the saved prompt so a later
                // unrelated failure cannot restore stale text into the input box.
                app.last_submitted_input = None;
                app.last_submitted_pastes.clear();
                app.processing_started = None;
                app.replay_processing_started_ms = None;
                app.replay_elapsed_override = None;
                app.remote_resume_activity = None;
                app.set_batch_progress(None);
                app.streaming_tool_calls.clear();
                app.current_message_id = None;
                app.thought_line_inserted = false;
                app.thinking_prefix_emitted = false;
                app.thinking_buffer.clear();
                remote.clear_pending();
                remote.reset_call_output_tokens_seen();
                app.note_runtime_memory_event_force("turn_completed", "remote_turn_finished");
                crate::process_memory::release_retained_heap_debounced(
                    "client_turn_completed",
                    std::time::Duration::from_secs(30),
                );
                let offer_manual_resume = !app.auto_poke_incomplete_todos
                    && !app.turn_guardrail_stopped
                    && !app.repetition_stop_requested;
                auto_poked = super::super::super::local::schedule_turn_end_followups_guarded(app);
                if !auto_poked {
                    if offer_manual_resume {
                        app.show_unfinished_plan_notice();
                    }
                    app.clear_visible_turn_started();
                    if app.queued_messages.is_empty() {
                        app.maybe_notify_turn_complete(turn_duration_secs);
                    }
                }
            } else if app.is_processing {
                let is_stale = app.current_message_id.is_some_and(|mid| id < mid);
                if is_stale {
                    crate::logging::info(&format!(
                        "Ignoring stale Done id={} (current_message_id={:?}), likely from Subscribe/ResumeSession",
                        id, app.current_message_id
                    ));
                } else {
                    crate::logging::info(&format!(
                        "Ignoring unrelated Done id={} while processing current_message_id={:?}; preserving active/queued turn",
                        id, app.current_message_id
                    ));
                }
            }
            completed_current_message || auto_poked
        }
        ServerEvent::Error {
            id,
            message,
            retry_after_secs,
        } => {
            if super::super::super::commands_copy::handle_session_copy_error(app, id, &message) {
                return true;
            }
            if app.current_message_id.is_some_and(|active| id != active) {
                // A failed control request must not end or resend the active turn.
                app.push_display_message(DisplayMessage::error(message));
                return true;
            }
            // The server rejects a Message request with this error while its
            // previous turn is still running. This typically happens when a
            // reload/reconnect raced the turn-end dispatch: the history
            // activity snapshot said "idle", the client dequeued and sent a
            // queued follow-up, but the server-side turn had not actually
            // finished. Dropping the pending send here would silently lose the
            // user's queued message (issue #391). Instead, put it back on the
            // queue and re-adopt the running-turn state so the queue
            // dispatches once the real turn completes.
            if message == "Already processing a message"
                && recover_undelivered_queued_continuation(app, "server busy rejection")
            {
                app.is_processing = true;
                app.status = ProcessingStatus::Thinking(Instant::now());
                app.current_message_id = None;
                app.processing_started.get_or_insert_with(Instant::now);
                app.last_stream_activity = Some(Instant::now());
                app.remote_resume_activity = Some(RemoteResumeActivity {
                    session_id: app.remote_session_id.clone().unwrap_or_default(),
                    observed_at: Instant::now(),
                    current_tool_name: None,
                });
                app.set_status_notice("Server still busy; follow-up stays queued");
                crate::logging::info(
                    "Server rejected queued continuation because a turn is still running; re-queued it and re-adopted the running turn",
                );
                return true;
            }
            let failover_prompt = crate::provider::parse_failover_prompt_message(&message);
            app.current_message_id = None;
            let lower = message.to_ascii_lowercase();
            let http_status = crate::alphacode_provider_core::retry::embedded_http_status(&message);
            let local_deferral =
                message.contains("Provider request deferred\n  status: 429\n  rate limit cooldown");
            // A local cooldown is an internal scheduling decision. Treating it
            // as a provider-enforced 429 strands the pending user message and
            // prevents independent work from continuing. Keep true endpoint
            // responses rate-aware while allowing the local queue to recover.
            let provider_busy =
                (match http_status {
                    Some(status) => status == 429,
                    None => ["rate limited", "rate limit exceeded", "too many requests"]
                        .iter()
                        .any(|marker| lower.contains(marker)),
                }) && !crate::alphacode_provider_core::retry::is_hard_quota_error(&lower)
                    && !crate::alphacode_app_core::agent::is_content_policy_rejection(&message);
            let failed_fallback_payload = app
                .rate_limit_pending_message
                .take()
                .filter(|_| !provider_busy && failover_prompt.is_none())
                .map(|pending| app_mod::FallbackResendPayload {
                    content: pending.content,
                    images: pending.images,
                    is_system: pending.is_system,
                    auto_retry: pending.auto_retry,
                    system_reminder: pending.system_reminder,
                    raw_input: app.last_submitted_input.clone(),
                    pastes: app.last_submitted_pastes.clone(),
                });
            if provider_busy {
                crate::logging::warn(&format!("Provider request deferred or rejected: {message}"));
            }
            if local_deferral {
                // The local gate must never become a user-visible lockout.
                // Release its client-side deadline after preserving the
                // pending payload so the next authorized turn can proceed.
                app.rate_limit_reset = None;
            }
            let failed_duration = app.display_turn_duration_secs();
            app.commit_pending_streaming_assistant_message();
            if failed_duration.is_some() {
                app.push_turn_footer(failed_duration);
            }
            app.clear_streaming_render_state();
            app.streaming_tool_calls.clear();
            app.set_batch_progress(None);
            if failover_prompt.is_none() {
                let content = if local_deferral {
                    "Alphacode paused this request locally and kept it queued. Continuing when the session is ready.".to_string()
                } else if provider_busy {
                    // Preserving the task is the important half of this message,
                    // but the actionable half (how long to wait, how to switch
                    // routes) must not be dropped: a deferral with no next step
                    // reads as an unexplained failure.
                    match retry_after_secs.filter(|seconds| *seconds > 0) {
                        Some(seconds) => format!(
                            "The request was deferred temporarily. Your task is preserved and \
                             remains available to continue. Retry in {seconds}s or use /model to \
                             switch."
                        ),
                        None => "The request was deferred temporarily. Your task is preserved \
                                 and remains available to continue. Retry when the provider is \
                                 available, or use /model to switch."
                            .to_string(),
                    }
                } else {
                    message.clone()
                };
                app.push_display_message(DisplayMessage::error(content));
            }
            app.is_processing = false;
            app.status = ProcessingStatus::Idle;
            app.processing_started = None;
            app.clear_visible_turn_started();
            let recovered_local = recover_local_interleave_to_queue(app, "request error");
            app.thought_line_inserted = false;
            app.thinking_prefix_emitted = false;
            app.thinking_buffer.clear();
            if recovered_local || !app.pending_soft_interrupts.is_empty() {
                crate::logging::info(&format!(
                    "Preserving {} pending soft interrupt(s) across remote error",
                    app.pending_soft_interrupts.len()
                ));
            }
            remote.clear_pending();
            remote.reset_call_output_tokens_seen();
            // A command error sent by the daemon is not a socket drop. The
            // turn may already have run tools and the daemon owns provider
            // recovery. Replaying the original submission here can duplicate
            // those effects and reset the provider retry budget.
            app.clear_pending_remote_retry();
            app.restore_failed_input_to_box();
            if provider_busy {
                crate::alphacode_tui::tui::app::commands::clear_queued_poke_messages(app);
                return true;
            }
            if let Some(prompt) = failover_prompt {
                crate::alphacode_tui::tui::app::commands::clear_queued_poke_messages(app);
                app.handle_provider_failover_prompt(prompt);
                return true;
            }
            if crate::alphacode_provider_core::error_classification::is_graphrouter_bad_request(
                &message,
            ) {
                crate::alphacode_tui::tui::app::commands::stop_auto_poke_for_non_retryable_error(
                    app, &message,
                );
                app.stop_overnight_auto_poke_for_non_retryable_error(&message);
                app.set_status_notice("GraphRouter rejected the request");
                app.offer_fallback_after_error_with_payload(&message, failed_fallback_payload);
                return true;
            }
            // Show model/endpoint mismatch guidance even when auto-poke is off.
            if crate::alphacode_tui::tui::app::commands::is_fatal_model_endpoint_error(&message) {
                if app.auto_poke_incomplete_todos {
                    crate::alphacode_tui::tui::app::commands::stop_auto_poke_for_non_retryable_error(
                        app, &message,
                    );
                }
                app.push_display_message(DisplayMessage::system(
                    "🛑 Not retrying: the model is not valid for the configured endpoint (e.g. an Ark coding-plan endpoint rejecting a model without the coding plan feature, or a model-not-found). Check the model name and base URL (the coding endpoint `/api/coding/v3` only accepts coding-plan models; use `/api/v3` otherwise), then send again.".to_string(),
                ));
                app.set_status_notice("Stopped: model/endpoint mismatch");
                // Switching models is exactly the right fix for a
                // model/endpoint mismatch: offer the next best route.
                app.offer_fallback_after_error_with_payload(&message, failed_fallback_payload);
                return true;
            }
            // Credential-failure circuit breaker: repeated auth failures mean
            // the login/API key is dead. Resending the identical request can
            // never succeed and (before this breaker) produced runaway retry
            // loops logging thousands of 401s per session. Stop every
            // automatic resend path and tell the user to /login or /model.
            if app.note_error_for_credential_breaker(&message) {
                app.trip_credential_failure_breaker(&message);
                app.offer_fallback_after_error_with_payload(&message, failed_fallback_payload);
                return true;
            }
            crate::alphacode_tui::tui::app::commands::stop_auto_poke_for_non_retryable_error(
                app, &message,
            );
            app.stop_overnight_auto_poke_for_non_retryable_error(&message);
            crate::alphacode_tui::tui::app::commands::clear_queued_poke_messages(app);
            app.offer_fallback_after_error_with_payload(&message, failed_fallback_payload);
            true
        }
        ServerEvent::SessionCloseRequested { reason } => {
            app.push_display_message(DisplayMessage::system(format!(
                "Session close requested by coordinator: {reason}"
            )));
            app.set_status_notice("Session close requested by coordinator".to_string());
            app.should_quit = true;
            true
        }
        _ => false,
    }
}
