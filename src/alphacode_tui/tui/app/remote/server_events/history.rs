//! History event application for a remote session.
use super::*;

pub(super) fn apply(
    app: &mut App,
    event: ServerEvent,
    remote: &mut impl RemoteEventState,
    _eager_stream_redraw: bool,
    _had_remote_resume_activity: bool,
) -> bool {
    match event {
        ServerEvent::SessionId { session_id } => {
            clear_remote_title_on_session_change(app, &session_id);
            remote.set_session_id(session_id.clone());
            app.remote_session_id = Some(session_id.clone());
            crate::set_current_session(&session_id);
            app.note_client_focus(true);
            app.update_terminal_title();
            false
        }
        ServerEvent::SessionTranscript {
            id,
            session_id,
            text,
        } => {
            super::super::super::commands_copy::receive_session_transcript(
                app, id, session_id, text,
            );
            true
        }
        ServerEvent::SessionRenamed {
            session_id,
            title,
            display_title,
        } => {
            crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
            let active_session_id = app
                .remote_session_id
                .as_deref()
                .or(app.resume_session_id.as_deref())
                .unwrap_or(app.session.id.as_str());
            if active_session_id == session_id {
                app.session.rename_title(title.clone());
                if title.is_none()
                    && app.session.title.is_none()
                    && display_title != app.session.display_name()
                {
                    app.session.title = Some(display_title.clone());
                }
                app.update_terminal_title();
                if title.is_some() {
                    app.push_display_message(DisplayMessage::system(format!(
                        "Renamed session to {}.",
                        display_title
                    )));
                    app.set_status_notice("Session renamed");
                } else {
                    app.push_display_message(DisplayMessage::system(format!(
                        "Cleared custom name. Session title is now {}.",
                        display_title
                    )));
                    app.set_status_notice("Session name cleared");
                }
                true
            } else {
                false
            }
        }
        ServerEvent::ExternalUserPrompt {
            session_id,
            content,
        } => {
            let active = app
                .remote_session_id
                .as_deref()
                .or(app.resume_session_id.as_deref())
                .unwrap_or(app.session.id.as_str());
            if active == session_id {
                app.push_display_message(DisplayMessage::user(content));
                app.set_status_notice("Prompt sent from desktop");
                true
            } else {
                false
            }
        }
        ServerEvent::SessionBookmark {
            session_id,
            saved,
            label,
        } => {
            let active = app
                .remote_session_id
                .as_deref()
                .or(app.resume_session_id.as_deref())
                .unwrap_or(app.session.id.as_str());
            if active == session_id {
                if saved {
                    app.session.mark_saved(label);
                } else {
                    app.session.unmark_saved();
                }
                crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
                app.set_status_notice(if saved {
                    "Chat saved"
                } else {
                    "Chat removed from saved"
                });
                true
            } else {
                false
            }
        }
        ServerEvent::History {
            messages,
            images,
            session_id,
            provider_name,
            provider_model,
            subagent_model,
            autoreview_enabled,
            autojudge_enabled,
            available_models,
            available_model_routes,
            mcp_servers,
            skills,
            total_tokens,
            all_sessions,
            client_count,
            is_canary,
            server_version,
            server_name,
            server_icon,
            server_has_update,
            was_interrupted,
            reload_recovery,
            connection_type,
            status_detail,
            upstream_provider,
            resolved_credential,
            reasoning_effort,
            service_tier,
            compaction_mode,
            activity,
            token_usage_totals,
            side_panel,
            ..
        } => {
            let prev_session_id = app.remote_session_id.clone();
            let history_message_count = messages.len();
            let history_mcp_count = mcp_servers.len();
            let history_model = provider_model.clone();
            let has_reload_recovery = reload_recovery.is_some();
            let server_reports_active_turn = activity
                .as_ref()
                .is_some_and(|activity| activity.is_processing);

            if should_defer_history_for_runtime_identity(
                server_has_update,
                server_version.as_deref(),
            ) {
                let client_detected_stale = server_release_is_older_than_client(
                    server_version.as_deref(),
                    &client_release_version(),
                );
                app.remote_server_version = server_version;
                app.remote_server_short_name = server_name.clone();
                app.remote_server_icon = server_icon.clone();
                app.remote_server_has_update = server_has_update;
                app.pending_server_reload = true;
                // Remember the session the server told us about *before* bailing
                // out. We deliberately return below without assigning
                // `app.remote_session_id` (history stays deferred until after the
                // server reloads), but the client reload handoff still needs a
                // real session id to resume. Without this, the handoff falls back
                // to a freshly fabricated `ses_<ts>_<rand>` id that no store can
                // ever resolve, leaving the user at a "No session found matching
                // ..." shell prompt after an auto-update (issue #328).
                if !session_id.is_empty() {
                    app.pending_reload_session_id = Some(session_id.clone());
                }
                app.clear_remote_startup_phase();
                if client_detected_stale {
                    // The client independently measured the server's release as
                    // older than its own. This covers both a pre-self-heal daemon
                    // (server_has_update: None) AND a daemon that self-reports
                    // "no update" because its own shared-server channel still
                    // points at its old binary (the "current client, stale
                    // server" report). Repair the channel client-side so the
                    // forced reload below has a strictly-newer binary to exec
                    // into instead of re-execing the same old build.
                    match crate::build::repair_stale_shared_server_channel() {
                        Ok(crate::build::SharedServerRepair::Repaired { repaired_to, .. }) => {
                            crate::logging::info(&format!(
                                "stale-server repair: repointed shared-server channel to {} before reloading older server",
                                repaired_to
                            ));
                        }
                        Ok(crate::build::SharedServerRepair::AlreadyCurrent) => {}
                        Err(err) => {
                            crate::logging::warn(&format!(
                                "stale-server repair: failed to repoint shared-server channel: {}",
                                err
                            ));
                        }
                    }
                    app.set_status_notice(
                        "Connected server is an older release; reloading it before attach",
                    );
                    app.push_display_message(DisplayMessage::system(format!(
                        "ℹ Connected server is running an older release ({}) than this client ({}). Reloading it before applying session state. If reload does not take, run `alphacode server stop` and relaunch. Set ALPHACODE_ALLOW_SERVER_VERSION_MISMATCH=1 only for intentional compatibility testing.",
                        app.remote_server_version.as_deref().unwrap_or("unknown"),
                        crate::alphacode_build_meta::version(),
                    )));
                } else {
                    app.set_status_notice(
                        "Server/runtime mismatch detected; reloading server before attach",
                    );
                    app.push_display_message(DisplayMessage::system(
                        "ℹ Connected server binary differs from the installed client channel. Reloading the server before applying remote session state. Set ALPHACODE_ALLOW_SERVER_VERSION_MISMATCH=1 only for intentional compatibility testing."
                            .to_string(),
                    ));
                }
                app.update_terminal_title();
                return false;
            }

            clear_remote_title_on_session_change(app, &session_id);
            remote.set_session_id(session_id.clone());
            app.remote_session_id = Some(session_id.clone());
            crate::set_current_session(&session_id);
            app.note_client_focus(true);
            let session_changed = prev_session_id.as_deref() != Some(session_id.as_str());

            if session_changed {
                app.rate_limit_pending_message = None;
                app.rate_limit_reset = None;
                app.connection_type = None;
                app.status_detail = None;
                app.clear_display_messages();
                app.clear_streaming_render_state();
                app.streaming_tool_calls.clear();
                app.thought_line_inserted = false;
                app.thinking_prefix_emitted = false;
                app.thinking_buffer.clear();
                app.streaming.streaming_input_tokens = 0;
                app.streaming.streaming_output_tokens = 0;
                app.streaming.streaming_cache_read_tokens = None;
                app.streaming.streaming_cache_creation_tokens = None;
                app.kv_cache.current_api_usage_recorded = false;
                app.token_accounting.total_cache_reported_input_tokens = 0;
                app.token_accounting.total_cache_read_tokens = 0;
                app.token_accounting.total_cache_creation_tokens = 0;
                app.token_accounting.total_cache_optimal_input_tokens = 0;
                app.token_accounting.last_cache_reported_input_tokens = None;
                app.token_accounting.last_cache_read_tokens = None;
                app.token_accounting.last_cache_creation_tokens = None;
                app.token_accounting.last_cache_optimal_input_tokens = None;
                app.token_accounting.cache_next_optimal_input_tokens = None;
                app.kv_cache.kv_cache_baseline = None;
                app.kv_cache.pending_kv_cache_request = None;
                app.kv_cache.kv_cache_turn_number = None;
                app.kv_cache.kv_cache_turn_call_index = 0;
                app.kv_cache.kv_cache_miss_samples.clear();
                app.processing_started = None;
                app.clear_visible_turn_started();
                app.replay_processing_started_ms = None;
                app.replay_elapsed_override = None;
                app.reset_streaming_tps();
                app.last_stream_activity = None;
                app.stream_message_ended = false;
                app.remote_resume_activity = None;
                app.is_processing = false;
                app.status = ProcessingStatus::Idle;
                app.follow_chat_bottom();
                if prev_session_id.is_some() {
                    app.queued_messages.clear();
                    app.interleave_message = None;
                    app.interleave_images.clear();
                    app.clear_pending_soft_interrupt_tracking();
                }
                app.remote_total_tokens = None;
                app.remote_token_usage_totals = None;
                app.remote_side_pane_images.clear();
                app.invalidate_side_pane_images_signature();
                app.set_remote_swarm_members(Vec::new());
                app.swarm_plan_items.clear();
                app.swarm_plan_version = None;
                app.swarm_plan_swarm_id = None;
                remote.reset_call_output_tokens_seen();
            }
            let model_catalog_snapshot = crate::alphacode_provider_core::ModelCatalogSnapshot::new(
                provider_name,
                provider_model,
                available_models,
                available_model_routes,
            );
            let catalog_outcome = app.replace_remote_model_catalog_snapshot(model_catalog_snapshot);
            app.clear_remote_startup_phase();
            app.session.subagent_model = subagent_model;
            app.session.autoreview_enabled = autoreview_enabled;
            app.session.autojudge_enabled = autojudge_enabled;
            app.autoreview_enabled =
                autoreview_enabled.unwrap_or(crate::config::config().autoreview.enabled);
            app.autojudge_enabled =
                autojudge_enabled.unwrap_or(crate::config::config().autojudge.enabled);
            if upstream_provider.is_some() {
                app.upstream_provider = upstream_provider;
            }
            if session_changed || resolved_credential.is_some() {
                app.remote_resolved_credential = resolved_credential;
            }
            if session_changed || connection_type.is_some() {
                app.connection_type = connection_type;
            }
            if session_changed || status_detail.is_some() {
                app.status_detail = status_detail;
            }
            app.remote_reasoning_effort = reasoning_effort;
            if session_changed && prev_session_id.is_some() {
                app.remote_requested_reasoning_effort = None;
                app.remote_effort_response_id = 0;
                app.remote_effort_requests.clear();
            }
            app.remote_service_tier = service_tier;
            app.remote_compaction_mode = Some(compaction_mode);
            app.set_side_panel_snapshot(side_panel);
            if history_images_match_retained(&images, &app.remote_side_pane_images) {
                // The already-retained image set is identical (count + per-image
                // byte length + metadata). Drop the incoming copy immediately so
                // two full base64 payloads are never alive side by side.
                if !images.is_empty() {
                    crate::logging::info(&format!(
                        "History images identical to retained set ({} images); dropping incoming copy",
                        images.len()
                    ));
                }
                drop(images);
            } else {
                app.remote_side_pane_images = images;
                app.invalidate_side_pane_images_signature();
            }
            if catalog_outcome.catalog_changed {
                app.persist_remote_model_catalog_cache();
            }
            app.remote_skills = skills;
            app.invalidate_command_candidates_cache();
            app.remote_sessions = all_sessions;
            app.remote_client_count = client_count;
            app.remote_is_canary = is_canary;
            app.remote_server_version = server_version;
            app.remote_server_short_name = server_name.clone();
            app.remote_server_icon = server_icon.clone();
            app.remote_server_has_update = server_has_update;
            let history_total_tokens = total_tokens.or_else(|| {
                token_usage_totals.map(|totals| (totals.input_tokens, totals.output_tokens))
            });
            if session_changed || history_total_tokens.is_some() {
                app.remote_total_tokens = history_total_tokens;
            }
            if session_changed || token_usage_totals.is_some() {
                app.remote_token_usage_totals = token_usage_totals;
            }
            if let Some(totals) = token_usage_totals {
                app.token_accounting.total_input_tokens = 0;
                app.token_accounting.total_output_tokens = 0;
                app.token_accounting.total_cache_reported_input_tokens = 0;
                app.token_accounting.total_cache_read_tokens = 0;
                app.token_accounting.total_cache_creation_tokens = 0;
                app.token_accounting.total_cache_optimal_input_tokens = 0;
                // Token totals are restored from history above, but the dollar
                // cost was never reconstructed, so resumed sessions showed `$0`
                // in the cost widget until a new call happened. Price the
                // restored totals once to seed the displayed cost.
                app.seed_cost_from_history_totals(&totals);
            }
            if let Some(totals) = token_usage_totals {
                crate::logging::info(&format!(
                    "Remote history token totals: session={} messages_with_usage={} input={} output={} cache_reported={} cache_read={} cache_write={}",
                    session_id,
                    totals.messages_with_token_usage,
                    totals.input_tokens,
                    totals.output_tokens,
                    totals.cache_reported_input_tokens,
                    totals.cache_read_input_tokens,
                    totals.cache_creation_input_tokens
                ));
            }
            app.workspace_client
                .sync_after_history(&session_id, &app.remote_sessions);

            if server_has_update == Some(true) && !app.pending_server_reload {
                app.pending_server_reload = true;
                app.set_status_notice("Server update available");
            }
            app.remote_server_short_name = server_name;
            if let Some(icon) = server_icon {
                app.remote_server_icon = Some(icon);
            }

            app.update_terminal_title();

            if !mcp_servers.is_empty() {
                app.mcp_failed_servers = mcp_servers
                    .iter()
                    .filter_map(|s| {
                        let (name, state) = s.split_once(':')?;
                        (state == "failed").then(|| name.to_string())
                    })
                    .collect();
                app.mcp_server_names = mcp_servers
                    .iter()
                    .filter_map(|s| {
                        let (name, count_str) = s.split_once(':')?;
                        let count = count_str.parse::<usize>().ok()?;
                        Some((name.to_string(), count))
                    })
                    .collect();
            }

            let should_apply_history_payload = session_changed || !remote.has_loaded_history();
            if should_apply_history_payload {
                if let Some(activity) = activity.filter(|activity| activity.is_processing) {
                    let current_tool_name = activity.current_tool_name.clone();
                    app.is_processing = true;
                    if app.processing_started.is_none() {
                        app.processing_started = Some(Instant::now());
                    }
                    if app.last_stream_activity.is_none() {
                        app.last_stream_activity = Some(Instant::now());
                    }
                    app.remote_resume_activity = Some(RemoteResumeActivity {
                        session_id: session_id.clone(),
                        observed_at: Instant::now(),
                        current_tool_name: current_tool_name.clone(),
                    });
                    app.status = match current_tool_name {
                        Some(tool_name) => ProcessingStatus::RunningTool(tool_name),
                        None => ProcessingStatus::Thinking(Instant::now()),
                    };
                } else {
                    app.remote_resume_activity = None;
                }
            }
            if should_apply_history_payload {
                crate::logging::info(&format!(
                    "[TIMING] remote bootstrap: history after {}ms (session={}, resumed={}, messages={}, mcp_servers={}, model={})",
                    app.app_started.elapsed().as_millis(),
                    session_id,
                    app.resume_session_id.is_some(),
                    history_message_count,
                    history_mcp_count,
                    history_model.as_deref().unwrap_or("<none>")
                ));
                remote.mark_history_loaded();
                // History arrived: cancel the "stuck on loading session…"
                // recovery watchdog so it doesn't re-request on a later tick.
                app.clear_remote_history_wait();
                if messages.is_empty() && !session_changed && !app.display_messages().is_empty() {
                    crate::logging::info(
                        "Preserving locally restored display history for metadata-only History bootstrap",
                    );
                } else {
                    let fingerprint = history_payload_fingerprint(&messages);
                    let last_applied =
                        last_applied_history_fingerprint(&app.remote_client_instance_id);
                    if should_skip_identical_history_payload(
                        session_changed,
                        app.display_messages().is_empty(),
                        last_applied.as_ref(),
                        &session_id,
                        fingerprint,
                    ) {
                        // Watchdog re-requests and reconnect re-bootstraps can
                        // redeliver a byte-identical full payload seconds apart.
                        // Rebuilding the transcript would stack multi-megabyte
                        // transient arenas for zero visible change, so drop the
                        // payload here instead of re-applying it.
                        crate::logging::info(&format!(
                            "Skipping re-apply of identical History payload (session={}, messages={}, fingerprint={:x})",
                            session_id, history_message_count, fingerprint
                        ));
                        drop(messages);
                    } else {
                        let restored_messages = messages
                            .into_iter()
                            .map(|msg| DisplayMessage {
                                role: msg.role,
                                content: msg.content,
                                tool_calls: msg.tool_calls.unwrap_or_default(),
                                duration_secs: None,
                                title: None,
                                tool_data: msg.tool_data,
                            })
                            .collect();
                        app.replace_display_messages(restored_messages);
                        // A same-session forced re-apply (rewind / rewind-undo
                        // truncation, or a deferred bootstrap) rebuilds the
                        // transcript without running the session_changed
                        // clears above. Drop any streaming preview diagram so
                        // it cannot keep rendering a mermaid block from a
                        // message that was just truncated away. This is safe
                        // for a genuinely live stream: every streaming render
                        // frame re-registers the preview
                        // (markdown_render_full.rs set_streaming_preview_diagram).
                        if !session_changed {
                            crate::alphacode_tui::tui::mermaid::clear_streaming_preview_diagram();
                            // A rewind (or rewind-undo) re-apply can race a
                            // stale `Done` from the just-finished turn: the
                            // History payload is written directly to the
                            // socket by handle_get_history while the Done is
                            // still queued in the per-client event forwarder
                            // (server/client_lifecycle.rs), so the client can
                            // apply the truncated transcript FIRST and process
                            // the Done SECOND. The Done handler flushes
                            // stream_buffer and commits any non-empty
                            // streaming_text as an assistant message plus a
                            // turn footer, resurrecting content that was just
                            // rewound away. Drop all stale streaming state
                            // here so the late Done settles the turn without
                            // appending anything. This is gated on the pending
                            // rewind notice (armed by the client /rewind path
                            // before the redelivery) because other same-session
                            // re-applies, like a reconnect bootstrap during a
                            // live turn, may hold legitimately buffered stream
                            // chunks. The server rejects rewinds while a turn
                            // is processing, so streaming state present at this
                            // point is stale by construction.
                            if app.pending_remote_rewind_notice.is_some() {
                                app.stream_buffer.clear();
                                app.clear_streaming_render_state();
                                app.streaming_tool_calls.clear();
                                app.set_batch_progress(None);
                                app.thought_line_inserted = false;
                                app.thinking_prefix_emitted = false;
                                app.thinking_buffer.clear();
                                app.streaming.streaming_input_tokens = 0;
                                app.streaming.streaming_output_tokens = 0;
                                app.streaming.streaming_cache_read_tokens = None;
                                app.streaming.streaming_cache_creation_tokens = None;
                                app.reset_streaming_tps();
                            }
                        }
                        record_applied_history_fingerprint(
                            &app.remote_client_instance_id,
                            &session_id,
                            fingerprint,
                        );
                    }
                }

                if history_matches_pending_startup_prompt(app) {
                    crate::logging::info(
                        "Reload-restored startup prompt already present in server history; skipping client resubmit",
                    );
                    app.submit_input_on_startup = false;
                    app.input.clear();
                    app.cursor_pos = 0;
                    app.pending_images.clear();
                    app.set_status_notice("Reload complete - prompt preserved");
                }
                app.note_runtime_memory_event_force("history_loaded", "remote_history_applied");
                crate::process_memory::release_retained_heap("client_history_loaded");
                if let Some(notice) = app.pending_remote_rewind_notice.take() {
                    let content = if notice.undo {
                        "✓ Undid rewind. Restored the messages removed by the last rewind."
                            .to_string()
                    } else {
                        format!(
                            "✓ Rewound to message {}. Removed {} message{}. Undo anytime with /rewind undo.",
                            notice.message_index.unwrap_or_default(),
                            notice.changed_messages,
                            if notice.changed_messages == 1 {
                                ""
                            } else {
                                "s"
                            }
                        )
                    };
                    app.push_display_message(DisplayMessage::system(content));
                }
            } else {
                crate::logging::info(
                    "Ignoring duplicate History event for active session after local state was restored",
                );
            }

            app.maybe_show_catchup_after_history(&session_id);

            // The bootstrap above may have cleared/replaced the transcript for a
            // brand-new session, wiping the startup notice card (launch-hotkeys /
            // welcome tip). Re-apply it so it stays visible on the idle screen
            // instead of flashing for a moment and disappearing.
            app.reapply_pending_startup_notice_if_cleared();

            let should_consume_pending_reload_status = match app
                .pending_reload_reconnect_status
                .as_ref()
            {
                Some(PendingReloadReconnectStatus::AwaitingHistory {
                    session_id: Some(expected),
                }) => expected == &session_id,
                Some(PendingReloadReconnectStatus::AwaitingHistory { session_id: None }) => true,
                _ => false,
            };
            let pending_reload_reconnect_status = if should_consume_pending_reload_status {
                app.pending_reload_reconnect_status.take()
            } else {
                None
            };

            let reload_recovery = reload_recovery.or_else(|| {
                ReloadContext::recovery_directive(None, was_interrupted == Some(true), "", None)
            });
            if let Some(reload_recovery) = reload_recovery
                && !app.display_messages.is_empty()
            {
                let continuation_message = reload_recovery.continuation_message;
                crate::logging::info(&format!(
                    "History payload requested reload recovery continuation: session={} was_interrupted={:?}",
                    session_id, was_interrupted
                ));
                if let Some(notice) = reload_recovery.reconnect_notice
                    && !app.reload_info.iter().any(|existing| existing == &notice)
                {
                    app.reload_info.push(notice);
                }
                let already_queued = app
                    .hidden_queued_system_messages
                    .iter()
                    .any(|queued| queued == &continuation_message)
                    || app
                        .rate_limit_pending_message
                        .as_ref()
                        .and_then(|pending| pending.system_reminder.as_ref())
                        .is_some_and(|queued| queued == &continuation_message);
                if already_queued {
                    crate::logging::info(&format!(
                        "History payload reload recovery continuation already queued/in-flight: session={}",
                        session_id
                    ));
                } else {
                    app.push_display_message(DisplayMessage::system(
                        "Reload complete - continuing because a recovery directive was pending."
                            .to_string(),
                    ));
                    app.hidden_queued_system_messages.push(continuation_message);
                }
            } else if pending_reload_reconnect_status.is_some() {
                let message = match was_interrupted {
                    Some(false) => {
                        "Reload complete - no continuation needed because the previous response had already finished."
                    }
                    Some(true) => {
                        "Reload complete - no continuation queued because no recovery directive was available for the interrupted turn."
                    }
                    None => {
                        "Reload complete - no continuation needed because the server did not report an interrupted turn."
                    }
                };
                crate::logging::info(&format!(
                    "History payload completed reload reconnect without continuation: session={} was_interrupted={:?}",
                    session_id, was_interrupted
                ));
                app.push_display_message(DisplayMessage::system(message.to_string()));
            }

            if was_interrupted == Some(true) && !has_reload_recovery && !server_reports_active_turn
            {
                app.resume_overnight_after_interrupted_turn(&session_id);
            }

            // History is the completion signal for a session attach/resume and
            // can replace the entire visible transcript. Request a frame now so
            // the new session does not appear stuck until another event arrives.
            true
        }
        ServerEvent::CompactedHistory {
            session_id,
            messages,
            images,
            compacted_total,
            compacted_visible,
            compacted_remaining,
            compacted_hidden_prompts,
            ..
        } => {
            if app.remote_session_id.as_deref() != Some(session_id.as_str()) {
                crate::logging::info(&format!(
                    "Ignoring compacted history for inactive session {}",
                    session_id
                ));
                return false;
            }
            let restored_messages = messages
                .into_iter()
                .map(|msg| DisplayMessage {
                    role: msg.role,
                    content: msg.content,
                    tool_calls: msg.tool_calls.unwrap_or_default(),
                    duration_secs: None,
                    title: None,
                    tool_data: msg.tool_data,
                })
                .collect();
            app.apply_compacted_history_window(
                restored_messages,
                images,
                compacted_total,
                compacted_visible,
                compacted_remaining,
                compacted_hidden_prompts,
            );
            true
        }
        _ => false,
    }
}
