//! Info widget data assembled from application state.
use super::*;

impl App {
    pub(super) fn info_widget_data_for_display(
        &self,
    ) -> crate::alphacode_tui::tui::info_widget::InfoWidgetData {
        let session_id = if self.is_remote {
            self.remote_session_id.as_deref()
        } else {
            Some(self.session.id.as_str())
        };
        let todos_are_swarm_plan = self.swarm_enabled && !self.swarm_plan_items.is_empty();
        let todo_snapshot = super::super::helpers::gather_session_todo_snapshot(session_id);
        let (todos, todo_goals) = if todos_are_swarm_plan {
            (
                crate::alphacode_tui::tui::info_widget::swarm_plan_todos(&self.swarm_plan_items),
                Vec::new(),
            )
        } else {
            (todo_snapshot.todos, todo_snapshot.goals)
        };

        let context_snapshot = self.context_snapshot();
        let context_info = if let Some(context_info) = context_snapshot.info.clone() {
            (context_info.total_chars > 0).then_some(context_info)
        } else {
            None
        };

        let uses_remote_widget_metadata = self.is_remote || self.is_replay_runtime();
        let (
            model,
            reasoning_effort,
            service_tier,
            native_compaction_mode,
            native_compaction_threshold_tokens,
        ) = if uses_remote_widget_metadata {
            (
                self.remote_provider_model.clone(),
                self.remote_reasoning_effort.clone(),
                self.remote_service_tier.clone(),
                None,
                None,
            )
        } else {
            (
                Some(self.provider.model()),
                self.provider.reasoning_effort(),
                self.provider.service_tier(),
                self.provider.native_compaction_mode(),
                self.provider.native_compaction_threshold_tokens(),
            )
        };

        let (session_count, client_count) = if self.is_remote {
            (Some(self.remote_sessions.len()), None)
        } else {
            (None, None)
        };
        let session_name = self.session_display_name().map(|name| {
            if let Some(ref srv) = self.remote_server_short_name {
                format!("{} {}", srv, name)
            } else {
                name
            }
        });

        let memory_info = gather_memory_info(self.memory_enabled, self.session.working_dir.clone());

        // Gather swarm info
        let swarm_info = if self.swarm_enabled {
            let subagent_status = self.subagent_status.clone();
            let mut members: Vec<crate::protocol::SwarmMemberStatus> = Vec::new();
            let (session_count, client_count, session_names, has_activity) = if self.is_remote {
                // The compact swarm widget renders at most three rows. Keep the
                // complete snapshot in `remote_swarm_members`, but do not clone
                // every historical member (including large detail/todo payloads)
                // on every frame just to discard almost all of them below.
                let has_members = !self.remote_swarm_members.is_empty();
                let session_names = if has_members {
                    Vec::new()
                } else {
                    self.remote_sessions.iter().take(3).cloned().collect()
                };
                members = self.remote_swarm_members.iter().take(3).cloned().collect();
                let session_count = if has_members {
                    self.remote_swarm_members.len()
                } else {
                    self.remote_sessions.len()
                };
                let has_activity = self
                    .remote_swarm_members
                    .iter()
                    .any(|m| m.status != "ready" || m.detail.is_some());
                (
                    session_count,
                    self.remote_client_count,
                    session_names,
                    has_activity,
                )
            } else {
                let (status, detail) = match &self.status {
                    ProcessingStatus::Idle => ("ready".to_string(), None),
                    ProcessingStatus::Sending => {
                        ("running".to_string(), Some("sending".to_string()))
                    }
                    ProcessingStatus::Connecting(phase) => {
                        ("running".to_string(), Some(phase.to_string()))
                    }
                    ProcessingStatus::Thinking(_) => ("thinking".to_string(), None),
                    ProcessingStatus::Streaming => {
                        ("running".to_string(), Some("streaming".to_string()))
                    }
                    ProcessingStatus::WaitingForNetwork { listener } => {
                        ("waiting_network".to_string(), Some(listener.clone()))
                    }
                    ProcessingStatus::RunningTool(name) => {
                        ("running".to_string(), Some(format!("tool: {}", name)))
                    }
                };
                let detail = subagent_status.clone().or(detail);
                let has_activity = status != "ready" || detail.is_some();
                if has_activity {
                    members.push(crate::protocol::SwarmMemberStatus {
                        session_id: self.session.id.clone(),
                        friendly_name: Some(self.session.display_name().to_string()),
                        status,
                        detail,
                        task_label: None,
                        role: None,
                        is_headless: Some(false),
                        live_attachments: Some(1),
                        status_age_secs: Some(0),
                        output_tail: None,
                        report_back_to_session_id: None,
                        todo_progress: None,
                        todo_items: Vec::new(),
                        runtime: crate::protocol::SwarmMemberRuntime::default(),
                    });
                }
                (
                    1,
                    None,
                    vec![self.session.display_name().to_string()],
                    has_activity,
                )
            };

            // Dock data: the agents this session actually manages (spawn
            // subtree), the shared panel selection/focus, and plan progress.
            // This is what the SwarmStatus widget renders. Computed outside
            // the activity gate: managing agents is itself "interesting".
            let managed_members = self.inline_swarm_members();

            // Only show if there's something interesting
            if has_activity
                || session_count > 1
                || client_count.is_some()
                || !managed_members.is_empty()
            {
                let plan_progress = if self.swarm_plan_items.is_empty() {
                    None
                } else {
                    let total = self.swarm_plan_items.len() as u32;
                    let done = self
                        .swarm_plan_items
                        .iter()
                        .filter(|item| matches!(item.status.as_str(), "completed" | "done"))
                        .count() as u32;
                    let running = self
                        .swarm_plan_items
                        .iter()
                        .filter(|item| matches!(item.status.as_str(), "running" | "running_stale"))
                        .count() as u32;
                    Some((done, running, total))
                };
                Some(crate::alphacode_tui::tui::info_widget::SwarmInfo {
                    session_count,
                    subagent_status,
                    client_count,
                    session_names,
                    members,
                    selected: if managed_members.is_empty() {
                        0
                    } else {
                        self.swarm_panel_selected
                            .min(managed_members.len().saturating_sub(1))
                    },
                    focused: self.swarm_panel_focused,
                    plan_progress,
                    spinner_frame: (self.animation_elapsed()
                        * crate::alphacode_tui_render::swarm_gallery::STRIP_SPINNER_FPS)
                        as usize,
                    managed_members,
                })
            } else {
                None
            }
        } else {
            None
        };

        // Gather background task info
        let background_info = {
            // Get running background tasks count
            let bg_manager = crate::background::global();
            let (running_count, running_tasks, progress) = bg_manager.running_snapshot();

            if running_count > 0 {
                Some(crate::alphacode_tui::tui::info_widget::BackgroundInfo {
                    running_count,
                    running_tasks,
                    progress_summary: progress.as_ref().map(|progress| progress.label.clone()),
                    progress_detail: progress
                        .as_ref()
                        .and_then(|progress| progress.detail.clone()),
                    memory_agent_active: false,
                    memory_agent_turns: 0,
                })
            } else {
                None
            }
        };

        let route = self.widget_route_info(model.as_deref());
        let auth_method = self.widget_auth_method(route);
        let usage_info = self.widget_usage_info(route, auth_method);

        let tokens_per_second = self.output_tps();

        // The KV-cache widget is no longer surfaced (its hit ratios read as
        // opaque noise), so this per-frame telemetry snapshot — which cloned every
        // miss-attribution sample on each frame — is not built at all.

        // Get active mermaid diagrams - only for margin mode (pinned mode uses dedicated pane)
        let diagrams = if self.diagram_mode == crate::config::DiagramDisplayMode::Margin {
            crate::alphacode_tui::tui::mermaid::get_active_diagrams()
        } else {
            Vec::new()
        };

        let workspace_rows = if self.workspace_client.is_enabled() {
            let session_id = if self.is_remote {
                self.remote_session_id.as_deref()
            } else {
                Some(self.session.id.as_str())
            };
            self.workspace_client
                .visible_rows(5, session_id, self.is_processing)
        } else {
            Vec::new()
        };

        let workspace_animation_tick = self.app_started.elapsed().as_millis() as u64 / 180;

        let compaction_info = if !self.is_remote && self.provider.uses_alphacode_compaction() {
            let compaction = self.registry.compaction();
            compaction.try_read().ok().and_then(|manager| {
                let compacted_messages = manager.compacted_count();
                let summary_chars = manager.summary_chars();
                let is_compacting = manager.is_compacting();
                (is_compacting || compacted_messages > 0 || summary_chars > 0).then(|| {
                    crate::alphacode_tui::tui::info_widget::CompactionInfo {
                        is_compacting,
                        compacted_messages,
                        active_messages: manager.active_messages_count(),
                        summary_chars,
                        mode: manager.mode().as_str().to_string(),
                    }
                })
            })
        } else {
            None
        };

        crate::alphacode_tui::tui::info_widget::InfoWidgetData {
            todos,
            todo_goals,
            todos_are_swarm_plan,
            context_info,
            context_info_stale: !context_snapshot.fresh,
            context_limit: Some(self.context_limit as usize),
            model,
            reasoning_effort,
            service_tier,
            native_compaction_mode,
            native_compaction_threshold_tokens,
            session_count,
            session_name,
            session_title: self
                .session
                .custom_title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
                .or(todo_snapshot.title)
                .or_else(|| self.session.display_title().map(str::to_owned)),
            session_version: {
                let live_server = self
                    .remote_server_version
                    .as_deref()
                    .filter(|_| self.is_remote)
                    .and_then(|version| version.split_whitespace().next())
                    .filter(|version| !version.chars().any(char::is_control));
                let local = crate::alphacode_build_meta::version()
                    .split_whitespace()
                    .next()
                    .unwrap_or(crate::alphacode_build_meta::semver());
                Some(match live_server {
                    Some(version) => version.to_owned(),
                    None if self.is_remote => format!("{local} client"),
                    None => local.to_owned(),
                })
            },
            goal: super::super::helpers::gather_session_goal(
                session_id,
                self.session
                    .working_dir
                    .as_deref()
                    .map(std::path::Path::new),
            ),
            working_dir: self.session.working_dir.clone(),
            client_count,
            memory_info,
            swarm_info,
            background_info,
            usage_info,
            tokens_per_second,
            tokens_per_second_estimated: self.streaming_tps_is_estimated(),
            provider_name: if uses_remote_widget_metadata {
                self.remote_provider_name
                    .clone()
                    .or_else(|| Some(self.provider.display_name()))
            } else {
                Some(self.provider.display_name())
            },
            auth_method,
            upstream_provider: self.upstream_provider.clone(),
            connection_type: self.connection_type.clone(),
            diagrams,
            workspace_rows,
            workspace_animation_tick,
            ambient_info: gather_ambient_info(crate::config::config().ambient.enabled),
            observed_context_tokens: self.current_stream_context_tokens(),
            cache_hit_info: None,
            compaction_info,
            is_compacting: if !self.is_remote && self.provider.uses_alphacode_compaction() {
                let compaction = self.registry.compaction();
                compaction
                    .try_read()
                    .map(|m| m.is_compacting())
                    .unwrap_or(false)
            } else {
                false
            },
            git_info: gather_git_info(),
        }
    }
}
