//! Tools and swarm event application for a remote session.
use super::*;

pub(super) fn apply(
    app: &mut App,
    event: ServerEvent,
    remote: &mut impl RemoteEventState,
    eager_stream_redraw: bool,
    _had_remote_resume_activity: bool,
) -> bool {
    match event {
        ServerEvent::ToolStart { id, name } => {
            // Tool-call JSON is provider-generated output and is included in output-token
            // usage. Keep the TPS timer running until the server reports ToolExec; actual
            // tool execution time is excluded after that point.
            app.resume_streaming_tps();
            app.clear_active_experimental_feature_notice();
            remote.handle_tool_start(&id, &name);
            app.commit_pending_streaming_assistant_message();
            if matches!(name.as_str(), "memory") {
                crate::memory::set_state(
                    crate::alphacode_tui::tui::info_widget::MemoryState::Embedding,
                );
            }
            app.status = ProcessingStatus::RunningTool(name.clone());
            app.streaming_tool_calls.push(ToolCall {
                id,
                name,
                input: serde_json::Value::Null,
                intent: None,
                thought_signature: None,
            });
            eager_stream_redraw
        }
        ServerEvent::ToolInput { delta } => {
            app.note_streaming_tps_bytes(delta.len());
            remote.handle_tool_input(&delta);
            false
        }
        ServerEvent::ToolExec { id, name } => {
            // Provider output generation for this tool call is complete, but final usage
            // snapshots often arrive later. Keep collecting deltas while excluding tool
            // runtime from the elapsed TPS denominator.
            app.pause_streaming_tps(true);
            let parsed_input = remote.get_current_tool_input();
            let tool_call = ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: parsed_input.clone(),
                intent: ToolCall::intent_from_input(&parsed_input),
                thought_signature: None,
            };
            if let Some(key) = App::experimental_feature_key_for_tool(&tool_call) {
                app.note_experimental_feature_use(key);
            }
            if tool_call.name == "swarm" {
                app.maybe_surface_swarm_config_hint();
            }
            if let Some(tc) = app.streaming_tool_calls.iter_mut().find(|tc| tc.id == id) {
                tc.input = parsed_input;
                tc.refresh_intent_from_input();
            }
            remote.handle_tool_exec(&id, &name);
            app.observe_tool_call(&tool_call);
            eager_stream_redraw
                || app.side_panel.focused_page_id.as_deref()
                    == Some(app_mod::observe::OBSERVE_PAGE_ID)
        }
        ServerEvent::ToolDone {
            id,
            name,
            output,
            error,
        } => super::super::server_event_handlers::handle_tool_done(
            app, remote, id, name, output, error,
        ),
        ServerEvent::GeneratedImage {
            id,
            path,
            metadata_path,
            output_format,
            revised_prompt,
        } => super::super::server_event_handlers::handle_generated_image(
            app,
            id,
            path,
            metadata_path,
            output_format,
            revised_prompt,
        ),
        ServerEvent::BatchProgress { progress } => {
            app.batch_progress = Some(progress);
            false
        }
        ServerEvent::SidePaneImages { session_id, images } => {
            if app.remote_session_id.as_deref() != Some(session_id.as_str()) {
                crate::logging::info(&format!(
                    "SidePaneImages: ignoring {} live image(s) for inactive session {}",
                    images.len(),
                    session_id
                ));
                return false;
            }
            if images.is_empty() {
                return false;
            }
            // Append the freshly-produced images so the inline transcript
            // updates immediately, without waiting for the next full History
            // reload. A later History payload replaces this list wholesale.
            let added = images.len();
            app.append_live_inline_images(images);
            crate::logging::info(&format!(
                "SidePaneImages: appended {} live inline image(s) (total={}) session={}",
                added,
                app.remote_side_pane_images.len(),
                session_id
            ));
            true
        }
        ServerEvent::SidePanelState { snapshot } => {
            app.set_side_panel_snapshot(snapshot);
            false
        }
        ServerEvent::TodosUpdated { session_id, todos } => {
            // The todo panel and pinned band read from the local cache, which
            // is populated from a file this client does not own for a remote
            // session. Refresh straight from the pushed snapshot instead so a
            // remote session's todos update as the turn runs.
            if app.is_remote && app.remote_session_id.as_deref() == Some(session_id.as_str()) {
                super::super::super::helpers::set_todos_cache_from_remote(&session_id, todos);
                app.refresh_after_remote_todo_push(&session_id);
                true
            } else {
                false
            }
        }
        ServerEvent::SwarmStatus { members } => {
            if app.swarm_enabled {
                // Surface member lifecycle transitions (done/failed/blocked/
                // stopped) as a status notice, the same way plan syncs are
                // surfaced. Diff within the subtree this session manages (the
                // same scoping the inline strip uses), so agents belonging to
                // other sessions in a shared swarm stay silent.
                let self_id = if app.is_remote {
                    app.remote_session_id.clone()
                } else {
                    Some(app.session.id.clone())
                };
                if let Some(self_id) = self_id.as_deref() {
                    let prev = app_mod::tui_state::filter_inline_swarm_subtree(
                        &app.remote_swarm_members,
                        self_id,
                    );
                    let next = app_mod::tui_state::filter_inline_swarm_subtree(&members, self_id);
                    if let Some(notice) = swarm_status_transition_notice(&prev, &next) {
                        app.set_status_notice(notice);
                    }
                }
                app.remote_swarm_members = members;
                persist_swarm_status_snapshot(app);
            } else {
                app.remote_swarm_members.clear();
            }
            // The dedicated swarm page and strip render directly from this live
            // snapshot. The transcript uses its own stable summary signature, so
            // do not bump the global message version for output-tail, timer, todo,
            // or tool-progress updates.
            true
        }
        ServerEvent::SwarmPlan {
            swarm_id,
            version,
            items,
            participants,
            reason,
            summary,
            ..
        } => {
            // Older daemons replayed a workspace's persisted plan to every new
            // session. Sharing a repository is not participation in that plan.
            // Reject it before touching widget state or persisting replay data.
            if app.is_remote
                && !app.is_replay_runtime()
                && !participants.iter().any(|participant| {
                    app.remote_session_id.as_deref() == Some(participant.as_str())
                })
            {
                return false;
            }
            // Drop stale out-of-order broadcasts. Server-side plan mutations
            // snapshot under the lock but send after releasing it, so two
            // racing mutations can deliver an older version after a newer
            // one; applying it would regress both the snapshot state and the
            // inline diagram. Same-swarm version regressions are ignored,
            // except near v1 (a deleted-and-recreated plan restarts its
            // version counter and must still render).
            let stale_regression = app.swarm_plan_swarm_id.as_deref() == Some(swarm_id.as_str())
                && app
                    .swarm_plan_version
                    .is_some_and(|current| version < current)
                && version > 2;
            if stale_regression {
                return false;
            }
            // Don't show the "Swarm plan synced" notice for reconnect
            // replays of plans that have no live work. The server already
            // filters most of these, but as a defense-in-depth guard:
            // only flash the notice when at least one item is actively
            // running/queued/pending.
            let is_reconnect = reason.as_deref() == Some("reconnect");
            let has_live_work = items.iter().any(|item| {
                matches!(
                    item.status.as_str(),
                    "running" | "queued" | "ready" | "pending" | "todo" | "growing"
                )
            });
            let snapshot = RemoteSwarmPlanSnapshot {
                swarm_id: swarm_id.clone(),
                version,
                items: items.clone(),
                participants: participants.clone(),
                reason: reason.clone(),
                summary,
            };
            let notice = snapshot.status_notice();
            app.swarm_plan_swarm_id = Some(snapshot.swarm_id.clone());
            app.swarm_plan_version = Some(snapshot.version);
            app.swarm_plan_items = snapshot.items.clone();
            persist_swarm_plan_snapshot(
                app,
                snapshot.swarm_id,
                snapshot.version,
                snapshot.items,
                snapshot.participants,
                snapshot.reason,
            );
            if !is_reconnect || has_live_work {
                app.set_status_notice(notice);
            }
            upsert_swarm_plan_graph_message(app, version, &items)
        }
        ServerEvent::SwarmPlanProposal {
            swarm_id,
            proposer_session,
            proposer_name,
            summary,
            ..
        } => {
            let proposer =
                proposer_name.unwrap_or_else(|| proposer_session.chars().take(8).collect());
            let message = format!(
                "Plan proposal received in swarm {}\nFrom: {}\nSummary: {}",
                swarm_id, proposer, summary
            );
            app.push_display_message(DisplayMessage::system(message.clone()));
            persist_replay_display_message(app, "system", None, &message);
            app.set_status_notice("Plan proposal received");
            false
        }
        ServerEvent::McpStatus { servers } => {
            // Entries are "name:count", or "name:failed" for a server whose
            // connection failed. Failed servers are tracked separately so
            // they never render as zero-tool "connecting" entries.
            app.mcp_failed_servers = servers
                .iter()
                .filter_map(|s| {
                    let (name, state) = s.split_once(':')?;
                    (state == "failed").then(|| name.to_string())
                })
                .collect();
            app.mcp_server_names = servers
                .iter()
                .filter_map(|s| {
                    let (name, count_str) = s.split_once(':')?;
                    let count = count_str.parse::<usize>().ok()?;
                    Some((name.to_string(), count))
                })
                .collect();
            // Keep MCP readiness non-intrusive. The footer/tool indicator reads
            // `mcp_server_names` directly, so avoid a transient status notice here:
            // status notices render near the prompt and can cover text while the
            // user is typing during startup.
            false
        }
        ServerEvent::MemoryInjected {
            count,
            prompt,
            display_prompt,
            prompt_chars: _,
            computed_age_ms,
        } => {
            if app.memory_enabled {
                let plural = if count == 1 { "memory" } else { "memories" };
                let display_prompt = if let Some(display_prompt) = display_prompt {
                    display_prompt.clone()
                } else if prompt.trim().is_empty() {
                    "# Memory\n\n## Notes\n1. (content unavailable from server event)".to_string()
                } else {
                    prompt.clone()
                };
                crate::memory::record_injected_prompt(&prompt, count, computed_age_ms);
                let summary = if count == 1 {
                    "💾 auto-recalled 1 memory".to_string()
                } else {
                    format!("💾 auto-recalled {} memories", count)
                };
                app.push_display_message(DisplayMessage::memory(summary, display_prompt));
                app.set_status_notice(format!("💾 {} relevant {} injected", count, plural));
            }
            false
        }
        ServerEvent::MemoryActivity { activity } => {
            if app.memory_enabled {
                crate::memory::apply_remote_activity_snapshot(&activity);
            }
            false
        }
        ServerEvent::Notification {
            from_session,
            from_name,
            notification_type,
            message,
        } => {
            let sender = from_name
                .clone()
                .or_else(|| crate::id::extract_session_name(&from_session).map(str::to_string))
                .unwrap_or_else(|| from_session[..8.min(from_session.len())].to_string());

            let background_task_scope = matches!(
                &notification_type,
                crate::protocol::NotificationType::Message {
                    scope: Some(scope),
                    ..
                } if scope == "background_task"
            );

            let runtime_activity_scope = match &notification_type {
                crate::protocol::NotificationType::Message {
                    scope: Some(scope), ..
                } if matches!(
                    scope.as_str(),
                    "auth_activity" | "catalog_activity" | "background_activity"
                ) =>
                {
                    Some(scope.as_str())
                }
                _ => None,
            };

            if background_task_scope {
                let presentation = present_swarm_notification(
                    &sender,
                    &notification_type,
                    &message,
                    crate::config::config().display.compact_notifications,
                );
                if crate::message::parse_background_task_progress_notification_markdown(&message)
                    .is_some()
                {
                    app.upsert_background_task_progress_message(message.clone());
                } else {
                    app.push_display_message(DisplayMessage::background_task(message.clone()));
                }
                persist_replay_display_message(app, "background_task", None, &message);
                app.set_status_notice(presentation.status_notice);
                return false;
            }

            if let Some(scope) = runtime_activity_scope {
                let message =
                    if scope == "catalog_activity" && message.starts_with("**Model ready:**") {
                        match message.split_once('\n') {
                            Some((_, catalog_status)) => {
                                format!("**Model access refreshed**\n{catalog_status}")
                            }
                            None => "**Model access refreshed**".to_string(),
                        }
                    } else {
                        message
                    };

                if message.trim().is_empty() {
                    app.set_status_notice(runtime_activity_status_notice(&message));
                    return false;
                }
                if scope == "catalog_activity" && message.starts_with("**Model access refreshed**")
                {
                    app.finish_auth_catalog_refresh();
                }
                if app.onboarding_flow_active()
                    && matches!(scope, "auth_activity" | "catalog_activity")
                {
                    app.set_status_notice(runtime_activity_status_notice(&message));
                    return false;
                }
                if scope == "catalog_activity"
                    && let Some(progress) =
                        crate::message::parse_background_task_progress_notification_markdown(
                            &message,
                        )
                {
                    let status_notice = progress.summary.clone();
                    app.upsert_background_task_progress_message(message.clone());
                    persist_replay_display_message(app, "background_task", None, &message);
                    app.set_status_notice(status_notice);
                    return false;
                } else if scope == "background_activity" {
                    app.push_display_message(DisplayMessage::background_task(message.clone()));
                    persist_replay_display_message(app, "background_task", None, &message);
                } else {
                    app.push_display_message(DisplayMessage::system(message.clone()));
                    persist_replay_display_message(app, "system", None, &message);
                }
                app.set_status_notice(runtime_activity_status_notice(&message));
                return false;
            }

            let presentation = present_swarm_notification(
                &sender,
                &notification_type,
                &message,
                crate::config::config().display.compact_notifications,
            );
            // Plan bookkeeping churn (assignments, version bumps, approvals)
            // arrives constantly while a plan runs. It only needs to pass by
            // on the status line; the inline plan graph message already shows
            // the resulting DAG state in the transcript.
            let plan_scope = matches!(
                &notification_type,
                crate::protocol::NotificationType::Message {
                    scope: Some(scope),
                    ..
                } if scope == "plan"
            );
            if plan_scope {
                app.set_status_notice(format!("{} · {}", presentation.title, presentation.message));
                return false;
            }
            let swarm_report_scope = matches!(
                &notification_type,
                crate::protocol::NotificationType::Message {
                    scope: Some(scope),
                    ..
                } if scope == "swarm"
            );
            if swarm_report_scope {
                // A report is the terminal snapshot of an agent, not another
                // prose message to read. Keep the live card under the spawn call
                // and insert a duplicate snapshot where the report arrived.
                if let Some(mut member) = app
                    .remote_swarm_members
                    .iter()
                    .find(|member| member.session_id == from_session)
                    .cloned()
                {
                    if matches!(member.status.as_str(), "running" | "streaming" | "thinking") {
                        member.status = "completed".to_string();
                    }
                    if let Some(snapshot) =
                        crate::alphacode_tui::tui::ui::encode_swarm_agent_snapshot(&member)
                    {
                        app.push_display_message(DisplayMessage::swarm(
                            crate::alphacode_tui::tui::ui::SWARM_AGENT_SNAPSHOT_TITLE,
                            snapshot.clone(),
                        ));
                        persist_replay_display_message(
                            app,
                            "swarm",
                            Some(
                                crate::alphacode_tui::tui::ui::SWARM_AGENT_SNAPSHOT_TITLE
                                    .to_string(),
                            ),
                            &snapshot,
                        );
                    }
                }
                app.set_status_notice(format!(
                    "{} {} finished",
                    crate::id::session_icon(&sender),
                    sender
                ));
                return false;
            }
            app.push_display_message(DisplayMessage::swarm(
                presentation.title.clone(),
                presentation.message.clone(),
            ));
            persist_replay_display_message(
                app,
                "swarm",
                Some(presentation.title.clone()),
                &presentation.message,
            );
            app.set_status_notice(presentation.status_notice);
            false
        }
        ServerEvent::StdinRequest { .. } => {
            app.set_status_notice("⌨ Interactive terminal detected (command will timeout)");
            false
        }
        _ => false,
    }
}
