//! Runtime settings event application for a remote session.
use super::*;

pub(super) fn apply(
    app: &mut App,
    event: ServerEvent,
    _remote: &mut impl RemoteEventState,
    _eager_stream_redraw: bool,
    _had_remote_resume_activity: bool,
) -> bool {
    match event {
        ServerEvent::Pong { .. } => false,
        ServerEvent::Reloading { .. } => {
            app.append_reload_message("🔄 Server reload initiated...");
            // In-process server reloads (self-dev build-reload) keep the same
            // server PID and never disconnect this client, so the reconnect-time
            // client re-exec never fires. If a newer client binary is on disk and
            // we are idle, re-exec now so client-side (TUI) changes also take
            // effect. No-op for non-selfdev sessions or when already current.
            app.maybe_self_reload_after_server_reload()
        }
        ServerEvent::ReloadProgress {
            step,
            message,
            success,
            output,
        } => {
            let mut content = if let Some(ok) = success {
                let status_icon = if ok { "✓" } else { "✗" };
                format!("[{}] {} {}", step, status_icon, message)
            } else {
                format!("[{}] {}", step, message)
            };

            if let Some(out) = output
                && !out.is_empty()
            {
                content.push('\n');
                for line in out.lines() {
                    content.push_str("  ");
                    content.push_str(line);
                    content.push('\n');
                }
            }

            app.append_reload_message(&content);

            if step == "verify" || step == "git" {
                app.reload_info.push(message.clone());
            }

            app.status_notice = Some((format!("Reload: {}", message), std::time::Instant::now()));
            false
        }
        ServerEvent::ModelChanged {
            model,
            provider_name,
            error,
            ..
        } => {
            app.remote_model_switch_in_flight = false;
            if let Some(err) = error {
                if let Some(prepared) = app.pending_prompt_after_model_switch.take() {
                    super::super::input_dispatch::restore_prepared_remote_input(app, prepared);
                }
                // A fallback-offer resend cannot go out on the failed switch;
                // drop it and put the prompt back in the input box instead.
                if let Some(payload) = app.pending_fallback_resend.take()
                    && let Some(raw_input) = payload.raw_input
                    && !raw_input.trim().is_empty()
                    && app.input.is_empty()
                {
                    app.input = raw_input;
                    app.pasted_contents = payload.pastes;
                    app.cursor_pos = app.input.len();
                    app.clear_input_undo_history();
                    app.clear_input_selection();
                    app.reset_tab_completion();
                    app.sync_model_picker_preview_from_input();
                }
                app.push_display_message(DisplayMessage::error(
                    crate::alphacode_tui::tui::app::model_context::model_switch_failure_message(
                        &err, true,
                    ),
                ));
                app.set_status_notice("Model switch failed");
            } else {
                app.remote_provider_model = Some(model.clone());
                app.clear_remote_startup_phase();
                if let Some(ref pname) = provider_name {
                    app.remote_provider_name = Some(pname.clone());
                }
                app.update_context_limit_for_model(&model);
                app.invalidate_model_picker_cache();
                let pretty_model =
                    crate::alphacode_provider_metadata::internal_model_display_name(&model)
                        .unwrap_or(&model)
                        .to_string();
                if !app.auth_catalog_refresh_pending {
                    app.push_display_message(DisplayMessage::system(format!(
                        "✓ Switched to model: {}",
                        pretty_model
                    )));
                }
                app.set_status_notice(format!("Model → {}", pretty_model));
            }
            false
        }
        ServerEvent::AvailableModelsUpdated {
            provider_name,
            provider_model,
            available_models,
            available_model_routes,
        } => {
            let model_catalog_snapshot = crate::alphacode_provider_core::ModelCatalogSnapshot::new(
                provider_name,
                provider_model,
                available_models,
                available_model_routes,
            );
            let mut explicit_refresh_summary_shown = false;
            if let Some((before_models, before_routes)) =
                app.pending_remote_model_refresh_snapshot.take()
            {
                let summary = crate::provider::summarize_model_catalog_refresh(
                    before_models,
                    model_catalog_snapshot.available_models.clone(),
                    before_routes,
                    model_catalog_snapshot.model_routes.clone(),
                );
                app.push_display_message(DisplayMessage::system(
                    app_mod::model_context::format_model_refresh_summary(&summary),
                ));
                app.set_status_notice(format!(
                    "Model list refreshed: +{} models, +{} routes, ~{} changed",
                    summary.models_added, summary.routes_added, summary.routes_changed
                ));
                explicit_refresh_summary_shown = true;
            }
            let outcome = app.replace_remote_model_catalog_snapshot(model_catalog_snapshot);
            if !outcome.catalog_changed {
                // Exact duplicate of the catalog we already hold. Shared-server
                // bus chatter rebroadcasts this frequently; skip the cache
                // rewrite, picker refresh, and full-frame redraw so idle
                // catalog noise cannot stall the input line. An explicit
                // user-requested refresh still repaints so its summary message
                // appears immediately.
                return explicit_refresh_summary_shown;
            }
            app.remote_model_catalog_generation =
                app.remote_model_catalog_generation.saturating_add(1);
            app.persist_remote_model_catalog_cache();
            if outcome.provider_meta_changed {
                app.update_terminal_title();
            }
            // A picker opened before the catalog landed is showing placeholder
            // rows; rebuild it in place now that real routes exist.
            app.refresh_open_model_picker_after_catalog_update();
            // The catalog event can arrive while the client is otherwise idle.
            // Returning false here leaves the updated picker, refresh summary,
            // and status notice invisible until an unrelated input or periodic
            // redraw happens.
            true
        }
        ServerEvent::ReasoningEffortChanged { id, effort, error } => {
            if !app.remote_effort_requests.remove(&id) {
                return false;
            }
            if id < app.remote_effort_response_id {
                return false;
            }
            app.remote_effort_response_id = id;
            if app
                .remote_requested_reasoning_effort
                .as_ref()
                .is_some_and(|(request_id, _)| id < *request_id)
            {
                if error.is_none() {
                    app.remote_reasoning_effort = effort;
                    app.invalidate_model_picker_cache();
                    return true;
                }
                return false;
            }
            app.remote_requested_reasoning_effort = None;
            app.invalidate_model_picker_cache();
            if let Some(err) = error {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set effort: {}",
                    err
                )));
                app.set_status_notice("Effort switch failed");
            } else {
                app.remote_reasoning_effort = effort.clone();
                let label = effort
                    .as_deref()
                    .map(app_mod::effort_display_label)
                    .unwrap_or("default");
                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Reasoning effort → {}",
                    label
                )));
                app.set_status_notice(format!("Effort: {}", label));
            }
            true
        }
        ServerEvent::ServiceTierChanged {
            service_tier,
            error,
            ..
        } => {
            if let Some(err) = error {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set fast mode: {}",
                    err
                )));
            } else {
                app.remote_service_tier = service_tier.clone();
                let enabled = service_tier.as_deref() == Some("priority");
                let label = service_tier
                    .as_deref()
                    .map(app_mod::service_tier_display_label)
                    .unwrap_or("Standard");
                let applies_next_request = app.is_processing;
                app.push_display_message(DisplayMessage::system(
                    app_mod::fast_mode_success_message(enabled, label, applies_next_request),
                ));
                app.set_status_notice(app_mod::fast_mode_status_notice(
                    enabled,
                    applies_next_request,
                ));
            }
            false
        }
        ServerEvent::TransportChanged {
            transport, error, ..
        } => {
            if let Some(err) = error {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set transport: {}",
                    err
                )));
            } else {
                app.remote_transport = transport.clone();
                let label = transport.as_deref().unwrap_or("unknown");
                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Transport → {}",
                    label
                )));
                app.set_status_notice(format!("Transport: {}", label));
            }
            false
        }
        ServerEvent::CompactionModeChanged { mode, error, .. } => {
            if let Some(err) = error {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set compaction mode: {}",
                    err
                )));
            } else {
                let label = mode.as_str();
                app.remote_compaction_mode = Some(mode);
                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Compaction mode → {}",
                    label
                )));
                app.set_status_notice(format!("Compaction: {}", label));
            }
            false
        }
        ServerEvent::SoftInterruptInjected {
            content,
            display_role,
            point,
            tools_skipped,
        } => {
            crate::logging::info(&format!(
                "REMOTE_INTERRUPT_EVENT_RECEIVED kind=soft_interrupt_injected session={:?} point={} display_role={:?} tools_skipped={:?} content_bytes={} content_chars={} pending_soft_interrupts={}",
                app.remote_session_id,
                point,
                display_role,
                tools_skipped,
                content.len(),
                content.chars().count(),
                app.pending_soft_interrupts.len()
            ));
            let ops = app.stream_buffer.flush();
            app.apply_stream_ops(ops);
            if !app.streaming.streaming_text.is_empty() {
                let duration = app.display_turn_duration_secs();
                let flushed = app.take_streaming_text();
                let flushed = app.collapse_reasoning_for_commit(flushed);
                if !flushed.trim().is_empty() {
                    app.push_display_message(DisplayMessage {
                        role: "assistant".to_string(),
                        content: flushed,
                        tool_calls: vec![],
                        duration_secs: duration,
                        title: None,
                        tool_data: None,
                    });
                }
                app.push_turn_footer(duration);
            }
            app.mark_soft_interrupt_injected(&content);
            let role = display_role.unwrap_or_else(|| "user".to_string());
            app.push_display_message(DisplayMessage {
                role,
                content: content.clone(),
                tool_calls: vec![],
                duration_secs: None,
                title: None,
                tool_data: None,
            });
            if let Some(n) = tools_skipped {
                app.set_status_notice(format!("⚡ {} tool(s) skipped", n));
            }
            false
        }
        ServerEvent::Transcript { text, mode } => {
            apply_transcript_event(app, text, mode);
            false
        }
        ServerEvent::InputShellResult { result } => {
            app.push_display_message(DisplayMessage::system(
                crate::message::format_input_shell_result_markdown(&result),
            ));
            app.set_status_notice(crate::message::input_shell_status_notice(&result));
            false
        }
        ServerEvent::Compaction {
            trigger,
            pre_tokens,
            post_tokens,
            tokens_saved,
            duration_ms,
            messages_dropped,
            messages_compacted,
            summary_chars,
            active_messages,
        } => {
            app.handle_compaction_event(crate::compaction::CompactionEvent {
                trigger,
                pre_tokens,
                post_tokens,
                tokens_saved,
                duration_ms,
                messages_dropped,
                messages_compacted,
                summary_chars,
                active_messages,
            });
            false
        }
        ServerEvent::SplitResponse {
            new_session_id,
            new_session_name,
            ..
        } => {
            if app.workspace_client.handle_split_response(&new_session_id) {
                finish_remote_split_launch(app);
                app.pending_split_request = false;
                app.pending_split_startup_message = None;
                app.pending_split_parent_session_id = None;
                app.pending_split_prompt = None;
                app.pending_split_model_override = None;
                app.pending_split_provider_key_override = None;
                app.pending_split_label = None;
                app.push_display_message(DisplayMessage::system(format!(
                    "Added {} to workspace.",
                    new_session_name,
                )));
                app.set_status_notice(format!("Workspace + {}", new_session_name));
                return false;
            }
            finish_remote_split_launch(app);
            app.pending_split_request = false;
            let startup_message = app.pending_split_startup_message.take();
            let parent_session_id_override = app.pending_split_parent_session_id.take();
            let startup_prompt = app.pending_split_prompt.take();
            let model_override = app.pending_split_model_override.take();
            let provider_key_override = app.pending_split_provider_key_override.take();
            let split_label = app.pending_split_label.take();
            if let Some(startup_message) = startup_message {
                app_mod::commands::prepare_review_spawned_session(
                    &new_session_id,
                    startup_message,
                    model_override,
                    provider_key_override,
                    split_label.clone().map(|label| label.to_ascii_lowercase()),
                    parent_session_id_override,
                );
            } else if let Some(startup_prompt) = startup_prompt {
                App::save_startup_submission_for_session(
                    &new_session_id,
                    startup_prompt.content,
                    startup_prompt.images,
                );
            }
            let exe = app_mod::launch_client_executable();
            let cwd = crate::session::Session::load(&new_session_id)
                .ok()
                .and_then(|session| session.working_dir)
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_dir())
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            let socket = std::env::var("ALPHACODE_SOCKET").ok();
            match spawn_in_new_terminal(&exe, &new_session_id, &cwd, socket.as_deref()) {
                Ok(true) => {
                    if let Some(label) = split_label.as_deref() {
                        app.push_display_message(DisplayMessage::system(format!(
                            "🔍 {} launched in {}.",
                            label, new_session_name,
                        )));
                        app.set_status_notice(format!("{} launched", label));
                    } else {
                        app.push_display_message(DisplayMessage::system(format!(
                            "✂ Split → {} (opened in new pane/window)",
                            new_session_name,
                        )));
                        app.set_status_notice(format!("Split → {}", new_session_name));
                    }
                }
                Ok(false) => {
                    if let Some(label) = split_label.as_deref() {
                        app.push_display_message(DisplayMessage::system(format!(
                            "🔍 {} session {} created.\n\nNo terminal found. Resume manually:\n  alphacode --resume {}",
                            label, new_session_name, new_session_id,
                        )));
                        app.set_status_notice(format!("{} session created", label));
                    } else {
                        app.push_display_message(DisplayMessage::system(format!(
                            "✂ Split → {}\n\nNo terminal found. Resume manually:\n  alphacode --resume {}",
                            new_session_name, new_session_id,
                        )));
                    }
                }
                Err(e) => {
                    if let Some(label) = split_label.as_deref() {
                        app.push_display_message(DisplayMessage::error(format!(
                            "{} session {} was created but failed to open a window: {}\n\nResume manually: alphacode --resume {}",
                            label, new_session_name, e, new_session_id,
                        )));
                        app.set_status_notice(format!("{} open failed", label));
                    } else {
                        app.push_display_message(DisplayMessage::error(format!(
                            "Split created {} but failed to open window: {}\n\nResume manually: alphacode --resume {}",
                            new_session_name, e, new_session_id,
                        )));
                    }
                }
            }
            false
        }
        ServerEvent::CompactResult {
            message, success, ..
        } => {
            if success {
                app.push_display_message(DisplayMessage::system(message));
                app.set_status_notice("Compacting context");
            } else {
                app.push_display_message(DisplayMessage::system(message));
                app.set_status_notice("Compaction failed");
            }
            false
        }
        ServerEvent::ResumeAllResult {
            resumed, message, ..
        } => {
            app.push_display_message(DisplayMessage::system(message));
            if resumed == 0 {
                app.set_status_notice("No sessions to resume");
            } else if resumed == 1 {
                app.set_status_notice("Resuming 1 session");
            } else {
                app.set_status_notice(format!("Resuming {} sessions", resumed));
            }
            false
        }
        _ => false,
    }
}
