//! Sessions request handlers.
use super::*;

pub(super) async fn dispatch(
    request: Request,
    ctx: &mut DispatchContext<'_>,
) -> Result<DispatchOutcome> {
    match request {
        Request::Message {
            id,
            content,
            images,
            system_reminder,
        } => {
            if !(*ctx.client_is_processing) {
                let mut connections = (*ctx.client_connections).write().await;
                if let Some(info) = connections.get_mut(ctx.client_connection_id) {
                    info.is_processing = true;
                    info.current_tool_name = None;
                }
            }
            sync_hook_client_env(&(*ctx.client_session_id), ctx.client_connections).await;
            start_processing_message(
                ProcessingMessage {
                    id,
                    content,
                    images,
                    system_reminder,
                },
                &(*ctx.client_session_id),
                &mut ProcessingState {
                    client_is_processing: &mut (*ctx.client_is_processing),
                    message_id: &mut (*ctx.processing_message_id),
                    session_id: &mut (*ctx.processing_session_id),
                    task: &mut (*ctx.processing_task),
                },
                &(*ctx.agent),
                ctx.client_event_tx,
                ctx.processing_done_tx,
                &SwarmStatusRefs {
                    members: ctx.swarm_members,
                    swarms_by_id: ctx.swarms_by_id,
                    event_history: ctx.event_history,
                    event_counter: ctx.event_counter,
                    event_tx: ctx.swarm_event_tx,
                },
            )
            .await;
        }

        Request::Cancel { id } => {
            cancel_processing_message(
                &mut ProcessingState {
                    client_is_processing: &mut (*ctx.client_is_processing),
                    message_id: &mut (*ctx.processing_message_id),
                    session_id: &mut (*ctx.processing_session_id),
                    task: &mut (*ctx.processing_task),
                },
                &(*ctx.session_control),
                ctx.client_event_tx,
                &SwarmStatusRefs {
                    members: ctx.swarm_members,
                    swarms_by_id: ctx.swarms_by_id,
                    event_history: ctx.event_history,
                    event_counter: ctx.event_counter,
                    event_tx: ctx.swarm_event_tx,
                },
                Some(id),
                Some(ctx.request_decoded_at),
            )
            .await;
            if !(*ctx.client_is_processing) {
                let mut connections = (*ctx.client_connections).write().await;
                if let Some(info) = connections.get_mut(ctx.client_connection_id) {
                    info.is_processing = false;
                    info.current_tool_name = None;
                }
            }
        }

        Request::SoftInterrupt {
            id,
            content,
            images,
            urgent,
        } => {
            queue_soft_interrupt(
                id,
                content,
                images,
                urgent,
                SoftInterruptSource::User,
                &(*ctx.session_control),
                ctx.client_event_tx,
            );
        }

        Request::CancelSoftInterrupts { id } => {
            clear_soft_interrupts(
                id,
                &(*ctx.client_session_id),
                &(*ctx.session_control),
                ctx.client_event_tx,
            );
        }

        Request::BackgroundTool { id } => {
            move_tool_to_background(id, &(*ctx.session_control), ctx.client_event_tx);
        }

        Request::Clear { id } => {
            if reject_if_agent_busy_for_request(
                id,
                "clear",
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.client_event_tx,
            ) {
                return Ok(DispatchOutcome::Continue);
            }
            handle_clear_session(
                id,
                *ctx.client_selfdev,
                &mut (*ctx.client_session_id),
                ctx.client_connection_id,
                &(*ctx.agent),
                ctx.provider,
                ctx.registry,
                ctx.sessions,
                ctx.shutdown_signals,
                ctx.soft_interrupt_queues,
                ctx.client_connections,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.file_touch,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.swarm_plans,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.client_event_tx,
            )
            .await;
            (*ctx.session_control) = refresh_session_control_handle(
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.shutdown_signals,
                ctx.soft_interrupt_queues,
            )
            .await;
        }

        Request::Rewind { id, message_index } => {
            if *ctx.client_is_processing {
                let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                    id,
                    message: "Cannot rewind while a turn is processing.".to_string(),
                    retry_after_secs: None,
                });
                return Ok(DispatchOutcome::Continue);
            }

            let rewind_result = {
                let mut agent_guard = (*ctx.agent).lock().await;
                agent_guard.rewind_to_message(message_index)
            };

            match rewind_result {
                Ok(removed) => {
                    crate::logging::info(&format!(
                        "Rewound session {} to message {} (removed {})",
                        (*ctx.client_session_id),
                        message_index,
                        removed
                    ));
                    if handle_get_history(
                        id,
                        &(*ctx.client_session_id),
                        *ctx.client_is_processing,
                        &(*ctx.agent),
                        ctx.provider,
                        ctx.sessions,
                        ctx.client_connections,
                        ctx.client_count,
                        ctx.writer,
                        ctx.server_name,
                        ctx.server_icon,
                        None,
                    )
                    .await
                    .is_err()
                    {
                        return Ok(DispatchOutcome::Disconnect);
                    }
                    // The truncated History replaces the client transcript
                    // (dropping the inline plan graph); re-send the plan so
                    // the diagram comes back.
                    send_swarm_plan_to_session(
                        &(*ctx.client_session_id),
                        ctx.swarm_members,
                        ctx.swarm_plans,
                    )
                    .await;
                }
                Err(message) => {
                    let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                        id,
                        message,
                        retry_after_secs: None,
                    });
                }
            }
        }

        Request::RewindUndo { id } => {
            if *ctx.client_is_processing {
                let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                    id,
                    message: "Cannot undo rewind while a turn is processing.".to_string(),
                    retry_after_secs: None,
                });
                return Ok(DispatchOutcome::Continue);
            }

            let undo_result = {
                let mut agent_guard = (*ctx.agent).lock().await;
                agent_guard.undo_rewind()
            };

            match undo_result {
                Ok(restored) => {
                    crate::logging::info(&format!(
                        "Undid rewind for session {} (restored {})",
                        (*ctx.client_session_id),
                        restored
                    ));
                    if handle_get_history(
                        id,
                        &(*ctx.client_session_id),
                        *ctx.client_is_processing,
                        &(*ctx.agent),
                        ctx.provider,
                        ctx.sessions,
                        ctx.client_connections,
                        ctx.client_count,
                        ctx.writer,
                        ctx.server_name,
                        ctx.server_icon,
                        None,
                    )
                    .await
                    .is_err()
                    {
                        return Ok(DispatchOutcome::Disconnect);
                    }
                    // Same as rewind: restore the inline plan graph after
                    // the transcript replacement.
                    send_swarm_plan_to_session(
                        &(*ctx.client_session_id),
                        ctx.swarm_members,
                        ctx.swarm_plans,
                    )
                    .await;
                }
                Err(message) => {
                    let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                        id,
                        message,
                        retry_after_secs: None,
                    });
                }
            }
        }

        Request::Ping { id } => {
            if write_direct_event(ctx.writer, &ServerEvent::Pong { id })
                .await
                .is_err()
            {
                return Ok(DispatchOutcome::Disconnect);
            }
        }

        Request::GetState { id } => {
            if handle_get_state(
                id,
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                ctx.sessions,
                ctx.writer,
            )
            .await
            .is_err()
            {
                return Ok(DispatchOutcome::Disconnect);
            }
        }

        Request::Subscribe {
            id,
            working_dir: subscribe_working_dir,
            selfdev,
            target_session_id,
            client_instance_id,
            client_has_local_history,
            allow_session_takeover,
            swarm_enabled: subscribe_swarm_enabled,
            terminal_env,
        } => {
            if let Err(message) = required_subscribe_working_dir(subscribe_working_dir.as_deref()) {
                let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                    id,
                    message,
                    retry_after_secs: None,
                });
                return Ok(DispatchOutcome::Continue);
            }
            if !(*ctx.client_subscribed)
                && target_session_id.is_none()
                && let Some(enabled) = subscribe_swarm_enabled
            {
                (*ctx.swarm_enabled) = enabled;
            }
            (*ctx.current_client_instance_id) = client_instance_id.clone();
            {
                let mut connections = (*ctx.client_connections).write().await;
                if let Some(info) = connections.get_mut(ctx.client_connection_id) {
                    info.client_instance_id = client_instance_id.clone();
                    // Record the client's terminal env so spawn/focus hooks
                    // target the client's terminal, not the server's stale
                    // startup env (#405). Only overwrite when the client sent
                    // something, so reconnects without env don't clobber it.
                    if !terminal_env.is_empty() {
                        info.terminal_env = terminal_env.clone();
                    }
                }
            }
            // Hooks fired while binding the session (e.g. `session_start` on
            // resume) run in this server, so point them at this client's
            // terminal rather than the server's startup env (#405).
            //
            // Only seed the registry for a session that actually exists: the
            // target id comes from the peer, and an entry for a session this
            // connection never binds would outlive it.
            let target_is_live = match target_session_id.as_deref() {
                Some(target) => crate::session::session_exists(target),
                None => false,
            };
            let hook_session_id = match target_session_id.as_deref() {
                Some(target) if target_is_live => Some(target),
                Some(_) => None,
                None => Some((*ctx.client_session_id).as_str()),
            };
            if let Some(hook_session_id) = hook_session_id {
                crate::hooks::set_session_client_env(hook_session_id, terminal_env.clone());
            }
            if let Some(target_session_id) = target_session_id {
                if target_is_live {
                    let pre_resume_session_id = (*ctx.client_session_id).clone();
                    (*ctx.agent) = handle_resume_session(
                        id,
                        target_session_id.clone(),
                        subscribe_working_dir.as_deref(),
                        client_instance_id.as_deref(),
                        client_has_local_history,
                        allow_session_takeover,
                        &mut (*ctx.client_selfdev),
                        &mut (*ctx.client_session_id),
                        ctx.client_connection_id,
                        &(*ctx.agent),
                        ctx.provider,
                        ctx.registry,
                        ctx.sessions,
                        ctx.shutdown_signals,
                        ctx.soft_interrupt_queues,
                        ctx.client_connections,
                        ctx.client_debug_state,
                        ctx.swarm_members,
                        ctx.swarms_by_id,
                        ctx.file_touch,
                        ctx.channel_subscriptions,
                        ctx.channel_subscriptions_by_session,
                        ctx.swarm_plans,
                        ctx.swarm_coordinators,
                        ctx.client_count,
                        ctx.writer,
                        ctx.server_name,
                        ctx.server_icon,
                        ctx.client_event_tx,
                        ctx.mcp_pool,
                        ctx.event_history,
                        ctx.event_counter,
                        ctx.swarm_event_tx,
                    )
                    .await?;
                    (*ctx.session_control) = refresh_session_control_handle(
                        &(*ctx.client_session_id),
                        &(*ctx.agent),
                        ctx.shutdown_signals,
                        ctx.soft_interrupt_queues,
                    )
                    .await;
                    if (*ctx.client_session_id) == target_session_id {
                        handle_subscribe(
                            id,
                            subscribe_working_dir,
                            selfdev,
                            false,
                            &mut (*ctx.client_selfdev),
                            &(*ctx.client_session_id),
                            ctx.client_connection_id,
                            ctx.friendly_name,
                            &(*ctx.agent),
                            ctx.registry,
                            *ctx.swarm_enabled,
                            ctx.swarm_members,
                            ctx.swarms_by_id,
                            ctx.channel_subscriptions,
                            ctx.channel_subscriptions_by_session,
                            ctx.swarm_plans,
                            ctx.swarm_coordinators,
                            ctx.client_event_tx,
                            ctx.mcp_pool,
                            ctx.event_history,
                            ctx.event_counter,
                            ctx.swarm_event_tx,
                        )
                        .await;
                        if let Some(snapshot) = try_available_models_snapshot(&(*ctx.agent)) {
                            (*ctx.last_available_models_snapshot) = Some(snapshot);
                        }
                    } else {
                        crate::logging::warn(&format!(
                            "Target-aware subscribe failed to bind {} from temporary {}; closing temporary client connection {}",
                            target_session_id,
                            pre_resume_session_id,
                            (*ctx.client_connection_id)
                        ));
                        return Ok(DispatchOutcome::Disconnect);
                    }
                } else {
                    // Never silently substitute a fresh temporary session
                    // for a requested target that no longer exists. Doing so
                    // disconnects the TUI from the work it is trying to resume
                    // and makes a reconnect look successful.
                    let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                        id,
                        message: format!(
                            "requested session '{}' does not exist on the server",
                            target_session_id
                        ),
                        retry_after_secs: None,
                    });
                    return Ok(DispatchOutcome::Continue);
                }
            } else {
                handle_subscribe(
                    id,
                    subscribe_working_dir,
                    selfdev,
                    true,
                    &mut (*ctx.client_selfdev),
                    &(*ctx.client_session_id),
                    ctx.client_connection_id,
                    ctx.friendly_name,
                    &(*ctx.agent),
                    ctx.registry,
                    *ctx.swarm_enabled,
                    ctx.swarm_members,
                    ctx.swarms_by_id,
                    ctx.channel_subscriptions,
                    ctx.channel_subscriptions_by_session,
                    ctx.swarm_plans,
                    ctx.swarm_coordinators,
                    ctx.client_event_tx,
                    ctx.mcp_pool,
                    ctx.event_history,
                    ctx.event_counter,
                    ctx.swarm_event_tx,
                )
                .await;
                if let Some(snapshot) = try_available_models_snapshot(&(*ctx.agent)) {
                    (*ctx.last_available_models_snapshot) = Some(snapshot);
                }
            }
            (*ctx.client_subscribed) = true;
        }

        Request::GetHistory { id } => {
            if handle_get_history(
                id,
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.provider,
                ctx.sessions,
                ctx.client_connections,
                ctx.client_count,
                ctx.writer,
                ctx.server_name,
                ctx.server_icon,
                None,
            )
            .await
            .is_err()
            {
                return Ok(DispatchOutcome::Disconnect);
            }
            // Follow the History payload with the current swarm plan: a
            // session-changing History clears the client's plan snapshot
            // (and the inline plan graph), so re-send it afterwards
            // instead of leaving the graph blank until the next plan
            // mutation broadcast.
            send_swarm_plan_to_session(
                &(*ctx.client_session_id),
                ctx.swarm_members,
                ctx.swarm_plans,
            )
            .await;
            if let Some(snapshot) = try_available_models_snapshot(&(*ctx.agent)) {
                (*ctx.last_available_models_snapshot) = Some(snapshot);
            }
        }

        Request::GetSessionTranscript { id, session_id } => {
            if handle_get_session_transcript(
                id,
                &session_id,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.writer,
            )
            .await
            .is_err()
            {
                return Ok(DispatchOutcome::Disconnect);
            }
        }

        Request::GetModelCatalog { id } => {
            if handle_get_model_catalog(
                id,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.provider,
                ctx.writer,
            )
            .await
            .is_err()
            {
                return Ok(DispatchOutcome::Disconnect);
            }
            if let Some(snapshot) = try_available_models_snapshot(&(*ctx.agent)) {
                (*ctx.last_available_models_snapshot) = Some(snapshot);
            }
        }

        Request::GetCompactedHistory {
            id,
            visible_messages,
        } => {
            if handle_get_compacted_history(
                id,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.writer,
                visible_messages,
            )
            .await
            .is_err()
            {
                return Ok(DispatchOutcome::Disconnect);
            }
        }

        Request::DebugCommand { id, .. } => {
            let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                id,
                message: "debug_command is only supported on the debug socket".to_string(),
                retry_after_secs: None,
            });
        }

        Request::Reload { id, force } => {
            handle_reload(
                id,
                force,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.swarm_members,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::ResumeSession {
            id,
            session_id,
            client_instance_id,
            client_has_local_history,
            allow_session_takeover,
        } => {
            let resume_working_dir = {
                let agent_guard = (*ctx.agent).lock().await;
                agent_guard.working_dir().map(str::to_string)
            };
            (*ctx.current_client_instance_id) = client_instance_id.clone();
            {
                let mut connections = (*ctx.client_connections).write().await;
                if let Some(info) = connections.get_mut(ctx.client_connection_id) {
                    info.client_instance_id = client_instance_id.clone();
                }
            }
            (*ctx.agent) = handle_resume_session(
                id,
                session_id,
                resume_working_dir.as_deref(),
                client_instance_id.as_deref(),
                client_has_local_history,
                allow_session_takeover,
                &mut (*ctx.client_selfdev),
                &mut (*ctx.client_session_id),
                ctx.client_connection_id,
                &(*ctx.agent),
                ctx.provider,
                ctx.registry,
                ctx.sessions,
                ctx.shutdown_signals,
                ctx.soft_interrupt_queues,
                ctx.client_connections,
                ctx.client_debug_state,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.file_touch,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.swarm_plans,
                ctx.swarm_coordinators,
                ctx.client_count,
                ctx.writer,
                ctx.server_name,
                ctx.server_icon,
                ctx.client_event_tx,
                ctx.mcp_pool,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            )
            .await?;
            (*ctx.session_control) = refresh_session_control_handle(
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.shutdown_signals,
                ctx.soft_interrupt_queues,
            )
            .await;
            if let Some(snapshot) = try_available_models_snapshot(&(*ctx.agent)) {
                (*ctx.last_available_models_snapshot) = Some(snapshot);
            }
        }

        Request::ResumeAllSessions { id } => {
            super::super::super::client_actions::handle_resume_all_sessions(
                id,
                ctx.sessions,
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::CycleModel { id, direction } => {
            handle_cycle_model(id, direction, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::RefreshModels { id } => {
            handle_refresh_models(id, ctx.provider, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetPremiumMode { id, mode } => {
            handle_set_premium_mode(id, mode, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetModel { id, model } => {
            handle_set_model(id, model, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetRoute { id, selection } => {
            handle_set_route(id, selection, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetSubagentModel { id, model } => {
            if reject_if_agent_busy_for_request(
                id,
                "set_subagent_model",
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.client_event_tx,
            ) {
                return Ok(DispatchOutcome::Continue);
            }
            handle_set_subagent_model(id, model, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::RunSubagent {
            id,
            prompt,
            subagent_type,
            model,
            session_id,
        } => {
            handle_run_subagent(
                id,
                prompt,
                subagent_type,
                model,
                session_id,
                &(*ctx.agent),
                ctx.client_event_tx,
            );
        }

        Request::SetReasoningEffort {
            id,
            effort,
            target_session_id,
        } => {
            if let Some(target_session_id) = target_session_id {
                let target_agent = {
                    (*ctx.sessions)
                        .read()
                        .await
                        .get(&target_session_id)
                        .cloned()
                };
                if let Some(target_agent) = target_agent {
                    handle_set_reasoning_effort(id, effort, &target_agent, ctx.client_event_tx)
                        .await;
                } else {
                    let _ = (*ctx.client_event_tx).send(ServerEvent::ReasoningEffortChanged {
                        id,
                        effort: None,
                        error: Some(format!("target session not found: {target_session_id}")),
                    });
                }
            } else {
                handle_set_reasoning_effort(id, effort, &(*ctx.agent), ctx.client_event_tx).await;
            }
        }

        Request::SetServiceTier { id, service_tier } => {
            handle_set_service_tier(id, service_tier, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetTransport { id, transport } => {
            handle_set_transport(id, transport, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetCompactionMode { id, mode } => {
            handle_set_compaction_mode(id, mode, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetDispatchPolicy {
            id,
            mode,
            allowed_tools,
            one_shot,
            clear,
        } => {
            // Install in this (dispatch) process, keyed by the client
            // session: `/mode` typed in a TUI/GUI client cannot reach
            // an already-running daemon through its own environment.
            let session_id = (*ctx.client_session_id).clone();
            let parsed = match mode.as_deref() {
                Some(raw) => match crate::extensibility::PermissionMode::parse(raw) {
                    Ok(mode) => Some(mode),
                    Err(error) => {
                        let _ = ctx.client_event_tx.send(ServerEvent::Error {
                            id,
                            message: error,
                            retry_after_secs: None,
                        });
                        return Ok(DispatchOutcome::Continue);
                    }
                },
                None => None,
            };
            if clear {
                crate::tool::set_session_permission_mode(&session_id, None);
            } else if one_shot {
                crate::tool::set_session_one_shot_dispatch_policy(
                    &session_id,
                    parsed,
                    allowed_tools,
                );
            } else {
                crate::tool::set_session_permission_mode(&session_id, parsed);
            }
            crate::logging::info(&format!(
                "Dispatch policy updated for session {session_id}: mode={mode:?} \
                 one_shot={one_shot} clear={clear}"
            ));
            let _ = ctx.client_event_tx.send(ServerEvent::Done { id });
        }

        Request::RenameSession { id, title } => {
            if reject_if_agent_busy_for_request(
                id,
                "rename_session",
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.client_event_tx,
            ) {
                return Ok(DispatchOutcome::Continue);
            }
            handle_rename_session(
                id,
                title,
                &(*ctx.agent),
                &(*ctx.client_session_id),
                ctx.swarm_members,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::NotifyAuthChanged {
            id,
            provider: provider_hint,
            auth,
            prefer_strongest,
        } => {
            handle_notify_auth_changed(
                id,
                provider_hint,
                auth,
                prefer_strongest,
                ctx.provider,
                ctx.provider_template,
                ctx.sessions,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.client_event_tx,
            )
            .await;
        }

        Request::SwitchAnthropicAccount { id, label } => {
            handle_switch_anthropic_account(id, label, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SwitchOpenAiAccount { id, label } => {
            handle_switch_openai_account(id, label, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::SetFeature {
            id,
            feature,
            enabled,
        } => {
            if reject_if_agent_busy_for_request(
                id,
                "set_feature",
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.client_event_tx,
            ) {
                return Ok(DispatchOutcome::Continue);
            }
            handle_set_feature(
                id,
                feature,
                enabled,
                &(*ctx.agent),
                &(*ctx.client_session_id),
                ctx.friendly_name,
                &mut (*ctx.swarm_enabled),
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.swarm_coordinators,
                ctx.channel_subscriptions,
                ctx.channel_subscriptions_by_session,
                ctx.swarm_plans,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::Split { id } => {
            handle_split(id, &(*ctx.client_session_id), ctx.client_event_tx).await;
        }

        Request::Transfer { id } => {
            if reject_if_agent_busy_for_request(
                id,
                "transfer",
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.client_event_tx,
            ) {
                return Ok(DispatchOutcome::Continue);
            }
            handle_transfer(
                id,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                ctx.client_event_tx,
            )
            .await;
        }

        Request::Compact { id } => {
            handle_compact(id, &(*ctx.agent), ctx.client_event_tx);
        }

        Request::TriggerMemoryExtraction { id } => {
            if reject_if_agent_busy_for_request(
                id,
                "trigger_memory_extraction",
                &(*ctx.client_session_id),
                *ctx.client_is_processing,
                &(*ctx.agent),
                ctx.client_event_tx,
            ) {
                return Ok(DispatchOutcome::Continue);
            }
            handle_trigger_memory_extraction(id, &(*ctx.agent), ctx.client_event_tx).await;
        }

        Request::AgentRegister { id, .. } => {
            let _ = (*ctx.client_event_tx).send(ServerEvent::Done { id });
        }

        Request::StdinResponse {
            id,
            request_id,
            input,
        } => {
            handle_stdin_response(
                id,
                request_id,
                input,
                ctx.stdin_responses,
                ctx.client_event_tx,
            )
            .await;
        }

        Request::AgentTask { id, task, .. } => {
            handle_agent_task(
                id,
                task,
                &(*ctx.client_session_id),
                &(*ctx.agent),
                &AgentTaskContext {
                    client_event_tx: ctx.client_event_tx,
                    swarm_members: ctx.swarm_members,
                    swarms_by_id: ctx.swarms_by_id,
                    event_history: ctx.event_history,
                    event_counter: ctx.event_counter,
                    swarm_event_tx: ctx.swarm_event_tx,
                },
            )
            .await;
        }

        Request::AgentCapabilities { id } => {
            let _ = (*ctx.client_event_tx).send(ServerEvent::Done { id });
        }

        Request::AgentContext { id } => {
            let _ = (*ctx.client_event_tx).send(ServerEvent::Done { id });
        }

        Request::NotifySession {
            id,
            session_id,
            message,
        } => {
            handle_notify_session(
                id,
                session_id,
                message,
                NotifySessionContext {
                    sessions: ctx.sessions,
                    soft_interrupt_queues: ctx.soft_interrupt_queues,
                    client_connections: ctx.client_connections,
                    swarm_members: ctx.swarm_members,
                    swarms_by_id: ctx.swarms_by_id,
                    event_history: ctx.event_history,
                    event_counter: ctx.event_counter,
                    swarm_event_tx: ctx.swarm_event_tx,
                    client_event_tx: ctx.client_event_tx,
                },
            )
            .await;
        }

        Request::Transcript {
            id,
            text,
            mode,
            session_id,
        } => {
            match super::super::super::debug::inject_transcript(
                id,
                text,
                mode,
                session_id,
                ctx.client_connections,
                ctx.client_debug_state,
                ctx.swarm_members,
            )
            .await
            {
                Ok(event) => {
                    let _ = (*ctx.client_event_tx).send(event);
                }
                Err(error) => {
                    let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                        id,
                        message: error.to_string(),
                        retry_after_secs: None,
                    });
                }
            }
        }

        Request::InputShell { id, command } => {
            handle_input_shell(id, command, &(*ctx.agent), ctx.client_event_tx);
        }

        Request::DesktopCommand { id, .. } => {
            let _ = (*ctx.client_event_tx).send(ServerEvent::Error {
                id,
                message: "Desktop commands require a separate connection".to_string(),
                retry_after_secs: None,
            });
        }

        Request::ClientDebugCommand { id, .. } => {
            handle_client_debug_command(id, ctx.client_event_tx).await;
        }

        Request::ClientDebugResponse { id, output } => {
            handle_client_debug_response(id, output, ctx.client_debug_response_tx);
        }
        _ => anyhow::bail!("request routed to an incompatible handler"),
    }
    Ok(DispatchOutcome::Handled)
}
