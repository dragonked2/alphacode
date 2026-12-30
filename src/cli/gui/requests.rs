//! Requests.
use super::*;

impl Bridge {
    pub(super) async fn handle_bridge_request(&mut self, request: BridgeRequest) -> Value {
        match request.action.as_str() {
            "providers" => self.connections.providers(),
            "provider_connect" => {
                match self.connections.start(
                    request.provider.as_deref().unwrap_or_default(),
                    request.auth_method.as_deref().unwrap_or_default(),
                    request.api_key.unwrap_or_default(),
                    request.api_base.as_deref(),
                    request.setup_value.as_deref().unwrap_or_default(),
                ) {
                    Ok(()) => {
                        json!({"ok": true, "action": "provider_connect", "connection": self.connections.status()})
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "provider_connect", "error": format!("{error:#}")})
                    }
                }
            }
            "provider_input" => {
                match self
                    .connections
                    .send_input(request.prompt.as_deref().unwrap_or_default())
                    .await
                {
                    Ok(()) => {
                        json!({"ok": true, "action": "provider_input", "connection": self.connections.status()})
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "provider_input", "error": format!("{error:#}")})
                    }
                }
            }
            "provider_cancel" => {
                self.connections.cancel().await;
                json!({"ok": true, "action": "provider_cancel", "connection": self.connections.status()})
            }
            "provider_logout" => {
                let prov = request.provider.as_deref().unwrap_or_default();
                let label = request.label.as_deref().or(request.prompt.as_deref());
                match self.connections.logout(prov, label) {
                    Ok(payload) => payload,
                    Err(error) => {
                        json!({"ok": false, "action": "provider_logout", "error": format!("{error:#}")})
                    }
                }
            }
            "account_list" => self.connections.accounts(),
            "account_switch" => {
                let prov = request.provider.as_deref().unwrap_or_default();
                let label = request
                    .label
                    .as_deref()
                    .or(request.prompt.as_deref())
                    .unwrap_or_default();
                match self.connections.switch_account(prov, label) {
                    Ok((canonical, payload)) => {
                        provider_connections::bump_auth_completed_epoch();
                        if let Some(tx) = self.control_tx.as_ref().filter(|tx| !tx.is_closed()) {
                            let (reply_tx, reply_rx) = oneshot::channel();
                            if tx
                                .send(OwnedControl::SwitchAccount {
                                    provider: canonical,
                                    label: label.trim().to_string(),
                                    reply: reply_tx,
                                })
                                .await
                                .is_ok()
                            {
                                // The owned chat can refuse the switch (e.g.
                                // "Session is busy"); discarding that reply
                                // reported a switch that never happened.
                                match tokio::time::timeout(Duration::from_secs(2), reply_rx).await {
                                    Ok(Ok(Ok(()))) => {}
                                    Ok(Ok(Err(error))) => {
                                        return json!({"ok": false, "action": "account_switch", "error": error});
                                    }
                                    Ok(Err(_)) | Err(_) => {
                                        return json!({"ok": false, "action": "account_switch", "error": "The chat connection did not confirm the account switch"});
                                    }
                                }
                            }
                        }
                        payload
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "account_switch", "error": format!("{error:#}")})
                    }
                }
            }
            "status" => {
                self.workflow_requested = request.include_workflow;
                if self.prompt_tx.as_ref().is_some_and(mpsc::Sender::is_closed)
                    && self
                        .last_reconnect_attempt
                        .is_none_or(|last| last.elapsed() >= Duration::from_secs(5))
                {
                    self.last_reconnect_attempt = Some(Instant::now());
                    self.ensure_owned_chat();
                }
                let snapshot = self.snapshot(request.session_id.as_deref()).await;
                self.snapshot_delta
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .encode_status(
                        snapshot,
                        request.snapshot_delta_version,
                        request.snapshot_base_seq,
                        request.snapshot_full,
                    )
            }
            "reconnect" => {
                self.owned
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .error = None;
                self.ensure_owned_chat();
                json!({"ok": true, "action": "reconnect", "reconnecting": true})
            }
            "subscribe" => {
                // The desktop announces its workspace on every (re)connect so
                // the bridge can bind the chat before any stateful request.
                // A named target session carries its own workspace, so it can
                // be resumed without one; a fresh chat still needs a project
                // folder, and we answer with `needs_workspace` instead of
                // guessing. The current launch folder is explicitly valid,
                // including the user's home when that is where they started.
                let requested = request
                    .working_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|dir| !dir.is_empty());
                let has_target_session = request
                    .session_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|id| !id.is_empty() && id != OWN_CHAT);
                let restored = match requested {
                    Some(dir) => normalize_existing_dir(dir)
                        .filter(|dir| !is_program_install_dir(Path::new(dir))),
                    None => self
                        .owned
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .working_dir
                        .clone()
                        .and_then(|dir| normalize_existing_dir(&dir))
                        .filter(|dir| !is_program_install_dir(Path::new(dir))),
                };
                if let Some(dir) = &restored {
                    {
                        let mut state =
                            self.owned.lock().unwrap_or_else(|error| error.into_inner());
                        if state.working_dir.is_none() {
                            state.working_dir = Some(dir.clone());
                        }
                    }
                    self.record_workspace_visit(dir, false);
                }
                let ready = restored.is_some() || has_target_session;
                if ready {
                    self.ensure_owned_chat();
                }
                // Read local configuration, not a remote model catalog, for
                // the first frame. The live model actor confirms/replaces it.
                let configuration = crate::config::config();
                let configured = &configuration.provider;
                let initial_model = (!has_target_session).then(|| {
                    hidden_pool_models_to_display_names(
                        configured.default_model.iter().cloned().collect(),
                    )
                    .into_iter()
                    .next()
                    .unwrap_or_default()
                });
                let provider_label = crate::alphacode_base::auth::lifecycle::provider_display_label(
                    configured.default_provider.as_deref(),
                );
                // Snapshot-delta negotiation: pick the highest version
                // both sides speak and reset the delta bases, so the
                // first status/live frames after (re)connect are full.
                // No common version (or a legacy client that advertises
                // none) keeps plain full snapshots.
                let snapshot_delta_version = self
                    .snapshot_delta
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .negotiate(&request.snapshot_delta_versions);
                json!({
                    "ok": true,
                    "action": "subscribe",
                    "subscribed": ready,
                    "needs_workspace": !ready,
                    "working_dir": restored,
                    "model": initial_model,
                    "provider": provider_label,
                    "snapshot_delta_version": snapshot_delta_version,
                })
            }
            "dictate" => match self.submit_dictate().await {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "dictate", "error": format!("{error:#}")})
                }
            },
            "dictation_start" => match self.start_gui_dictation().await {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "dictation_start", "error": format!("{error:#}")})
                }
            },
            "dictation_stop" => match self.stop_gui_dictation().await {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "dictation_stop", "error": format!("{error:#}")})
                }
            },
            "dictation_poll" => match self.poll_gui_dictation() {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "dictation_poll", "error": format!("{error:#}")})
                }
            },
            "input" => {
                match self
                    .submit_input(
                        request
                            .input_request_id
                            .as_deref()
                            .or(request.request_id.as_deref())
                            .unwrap_or(""),
                        request.prompt.as_deref().unwrap_or(""),
                    )
                    .await
                {
                    Ok(()) => json!({"ok": true, "action": "input", "sent": true}),
                    Err(error) => {
                        json!({"ok": false, "action": "input", "error": format!("{error:#}")})
                    }
                }
            }
            "prompt" => {
                let selected = request.session_id.as_deref().unwrap_or(OWN_CHAT);
                let result = async {
                    if let Some(model) = request.model.as_deref() {
                        self.submit_model(Some(selected), model).await?;
                    }
                    if let Some(effort) = request.effort.as_deref() {
                        self.submit_effort(Some(selected), effort).await?;
                    }
                    self.submit_with_images(
                        selected,
                        request.prompt.as_deref().unwrap_or(""),
                        request.request_id.as_deref(),
                        request.images,
                    )
                    .await
                }
                .await;
                match result {
                    Ok(()) => {
                        json!({"ok": true, "action": "prompt", "sent": true, "session_id": request.session_id})
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "prompt", "session_id": request.session_id, "error": format!("{error:#}")})
                    }
                }
            }
            "model" => {
                match self
                    .submit_model_selection(
                        request.session_id.as_deref(),
                        request.model.as_deref().unwrap_or(""),
                        request.value.as_ref(),
                    )
                    .await
                {
                    Ok(()) => {
                        json!({"ok": true, "action": "model", "model": self.model, "provider": self.provider, "selected_session_id": request.session_id})
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "model", "error": format!("{error:#}")})
                    }
                }
            }
            "effort" => {
                match self
                    .submit_effort(
                        request.session_id.as_deref(),
                        request.effort.as_deref().unwrap_or(""),
                    )
                    .await
                {
                    Ok(()) => {
                        json!({"ok": true, "action": "effort", "effort": self.effort, "selected_session_id": request.session_id})
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "effort", "error": format!("{error:#}")})
                    }
                }
            }
            "cancel" => match self.submit_cancel(request.session_id.as_deref()).await {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "cancel", "error": format!("{error:#}")})
                }
            },
            "queue_steer" => match self
                .queue_steer(
                    request.session_id.as_deref(),
                    request.prompt.as_deref().unwrap_or_default(),
                    request.images.clone(),
                )
                .await
            {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "queue_steer", "error": format!("{error:#}")})
                }
            },
            "clear_steers" => match self.clear_steers(request.session_id.as_deref()).await {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "clear_steers", "error": format!("{error:#}")})
                }
            },
            "rename" => {
                match self
                    .submit_rename(request.session_id.as_deref(), request.title.as_deref())
                    .await
                {
                    Ok(value) => value,
                    Err(error) => {
                        json!({"ok": false, "action": "rename", "error": format!("{error:#}")})
                    }
                }
            }
            "archive" => {
                let saved = request.saved.unwrap_or(true);
                match self
                    .submit_archive(
                        request.session_id.as_deref(),
                        request.title.as_deref(),
                        saved,
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(error) => {
                        json!({"ok": false, "action": "archive", "error": format!("{error:#}")})
                    }
                }
            }
            "sessions" => {
                match self
                    .list_stored_sessions(request.limit.unwrap_or(0) as usize)
                    .await
                {
                    // Wrapped under `stored` so it can never be confused with
                    // the live `sessions` array returned by `status`.
                    Ok(value) => json!({"ok": true, "action": "sessions", "stored": value}),
                    Err(error) => {
                        json!({"ok": false, "action": "sessions", "error": format!("{error:#}")})
                    }
                }
            }
            "new_chat" => match self.submit_new_chat(request.working_dir.as_deref()).await {
                Ok(value) => value,
                Err(error) => {
                    json!({"ok": false, "action": "new_chat", "error": format!("{error:#}")})
                }
            },
            "resume_chat" => {
                let target_id = request.session_id.as_deref().unwrap_or("");
                match self.resume_stored_chat(target_id).await {
                    Ok(value) => {
                        let resumed_dir = self
                            .owned
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .working_dir
                            .clone();
                        if let Some(dir) = resumed_dir {
                            self.record_workspace_visit(&dir, true);
                        }
                        self.gui_state.last_session_id = Some(target_id.to_string());
                        if let Err(err) = save_gui_state(&self.gui_state) {
                            eprintln!("[gui] failed to save GUI state after chat resume: {err:#}");
                        }
                        value
                    }
                    Err(error) => {
                        json!({"ok": false, "action": "resume_chat", "error": format!("{error:#}")})
                    }
                }
            }
            "delete_chat" => {
                match self
                    .delete_stored_chat(request.session_id.as_deref().unwrap_or(""))
                    .await
                {
                    Ok(value) => value,
                    Err(error) => {
                        json!({"ok": false, "action": "delete_chat", "error": format!("{error:#}")})
                    }
                }
            }
            "gui_state_get" => self.gui_state_get(),
            "gui_state_set" => self.gui_state_set(&request),
            "pick_folder" => {
                let initial_dir = request
                    .working_dir
                    .as_deref()
                    .and_then(normalize_existing_dir)
                    .or_else(|| {
                        self.owned
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .working_dir
                            .as_deref()
                            .and_then(normalize_existing_dir)
                    })
                    .or_else(|| {
                        self.gui_state
                            .active_workspace
                            .as_deref()
                            .and_then(normalize_existing_dir)
                    })
                    .or_else(|| {
                        self.gui_state
                            .last_working_dir
                            .as_deref()
                            .and_then(normalize_existing_dir)
                    })
                    .or_else(|| {
                        std::env::var_os("ALPHACODE_GUI_LAUNCH_DIR")
                            .and_then(|dir| normalize_existing_dir(&dir.to_string_lossy()))
                    });
                pick_folder(initial_dir).await
            }
            "workspace_select" => self.workspace_select(&request),
            "workspace_add" | "workspaces_add" => self.workspace_add(&request),
            "workspace_remove" => self.workspace_remove(&request),
            "workspace_pin" => self.workspace_pin(&request),
            "workspace_collapse" => self.workspace_collapse(&request),
            "reveal_path" => {
                self.reveal_path_in_os(request.path.as_deref().or(request.working_dir.as_deref()))
                    .await
            }
            "open_path" => {
                self.open_path_in_os(request.path.as_deref().or(request.working_dir.as_deref()))
                    .await
            }
            "capabilities" => {
                self.runtime_capabilities(request.session_id.as_deref())
                    .await
            }
            "mcp_probe" => self.mcp_probe(&request).await,
            "mcp_save" => self.mcp_save(&request).await,
            "mcp_remove" => self.mcp_remove(&request).await,
            "mcp_set_enabled" => self.mcp_set_enabled(&request).await,
            "transcript" => self.transcript(request.session_id.as_deref()).await,
            "diff" => {
                self.diff(
                    request.working_dir.as_deref(),
                    request.session_id.as_deref(),
                )
                .await
            }
            "files" => {
                self.list_files(
                    request.working_dir.as_deref(),
                    request.session_id.as_deref(),
                    request.query.as_deref(),
                )
                .await
            }
            "read_file" => {
                self.read_file(
                    request.path.as_deref(),
                    request.working_dir.as_deref(),
                    request.session_id.as_deref(),
                )
                .await
            }
            "preview_media" => self.preview_media(&request).await,
            "workspace_file_metadata" => self.workspace_file_metadata(&request).await,
            "download_workspace_file" => self.download_workspace_file(&request).await,
            "write_file" => self.write_file(&request).await,
            "create_file" => self.create_file(&request).await,
            "save_upload" => self.save_upload(&request).await,
            "discard_upload" => self.discard_upload(&request).await,
            "create_dir" => self.create_dir(&request).await,
            "delete_path" => self.delete_path(&request).await,
            "rename_path" => self.rename_path(&request).await,
            "git_action" => self.git_action(&request).await,
            "shell_exec" => self.shell_exec(&request).await,
            "slash_commands" => self.slash_commands_list(),
            "slash_command" => self.execute_slash_command(&request).await,
            "doctor" => self.doctor().await,
            "usage" => self.usage().await,
            "memory" => self.memory(&request).await,
            "config_get" => self.config_get().await,
            "config_set" => self.config_set(&request).await,
            "copy_session" => self.copy_session(request.session_id.as_deref()).await,
            "run_tool" => self.run_tool(&request, false).await,
            "run_recon" => self.run_tool(&request, true).await,
            "schedule" => self.schedule_action(&request).await,
            _ => json!({"ok": false, "error": "Unknown or unsupported bridge action"}),
        }
    }
}
