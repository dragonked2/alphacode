//! Chat lifecycle.
use super::*;

impl Bridge {
    pub(super) fn resolve_workspace_dir(
        &self,
        custom_dir: Option<&str>,
        selected: Option<&str>,
    ) -> PathBuf {
        custom_dir
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                selected
                    .filter(|id| *id != OWN_CHAT)
                    .and_then(|id| self.sessions.get(id))
                    .and_then(|session| session.working_dir.clone())
                    .map(PathBuf::from)
            })
            .or_else(|| {
                self.owned
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .working_dir
                    .clone()
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
    }
}

impl Bridge {
    pub(super) fn replace_owned_chat(&mut self, mut chat: OwnedChat) {
        chat.live_notify = self
            .owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .live_notify
            .clone();
        self.owned = Arc::new(Mutex::new(chat));
        if let Some(sender) = &self.owned_watch {
            sender.send_replace(Arc::clone(&self.owned));
        }
    }
}

impl Bridge {
    /// Whether the current owned chat holds a live conversation worth
    /// keeping alive in the background: a turn is running in it, it is
    /// attached to a daemon session, or its worker connection is open.
    fn current_chat_is_live(&self) -> bool {
        let state = self.owned.lock().unwrap_or_else(|error| error.into_inner());
        state.busy
            || state.session_id.is_some()
            || self
                .prompt_tx
                .as_ref()
                .is_some_and(|sender| !sender.is_closed())
    }

    /// Move the current owned chat into the background, keeping its worker
    /// and daemon connection alive so a running turn continues while the
    /// user looks at another chat. A chat that never connected is simply
    /// released, as before. `protect` names a parked chat that must not be
    /// evicted (the one the caller is about to re-activate).
    pub(super) fn park_current_chat(&mut self, protect: Option<&str>) -> Result<()> {
        if !self.current_chat_is_live() {
            self.prompt_tx = None;
            self.input_tx = None;
            self.cancel_tx = None;
            self.control_tx = None;
            return Ok(());
        }
        if self.parked_chats.len() >= MAX_PARKED_CHATS {
            // Release the oldest idle parked chat; its session persists on
            // disk and can still be resumed cold afterwards.
            let evict = self.parked_chats.iter().position(|parked| {
                let state = parked
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                !state.busy && state.session_id.as_deref() != protect
            });
            match evict {
                Some(index) => {
                    self.parked_chats.remove(index);
                }
                None => bail!(
                    "Every background chat is still working. Wait for one to finish, or cancel it, before opening another chat"
                ),
            }
        }
        let parked = ParkedChat {
            state: Arc::clone(&self.owned),
            prompt_tx: self.prompt_tx.take(),
            input_tx: self.input_tx.take(),
            cancel_tx: self.cancel_tx.take(),
            control_tx: self.control_tx.take(),
        };
        self.parked_chats.push(parked);
        Ok(())
    }

    pub(super) fn take_parked_chat(&mut self, session_id: &str) -> Option<ParkedChat> {
        let index = self.parked_chats.iter().position(|parked| {
            parked
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .session_id
                .as_deref()
                == Some(session_id)
        })?;
        Some(self.parked_chats.remove(index))
    }

    pub(super) fn parked_chat_busy(&self, session_id: &str) -> Option<bool> {
        self.parked_chats
            .iter()
            .find(|parked| {
                parked
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .session_id
                    .as_deref()
                    == Some(session_id)
            })
            .map(|parked| {
                parked
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .busy
            })
    }

    /// Make a parked chat the active owned chat again. Returns whether its
    /// worker is still alive; when it is not, the chat state is adopted but
    /// the caller must restart the worker (which reconnects to the same
    /// daemon session), and a turn left marked as running is cleared —
    /// the connection that owned it is gone, so it cannot still be running.
    pub(super) fn adopt_parked_chat(&mut self, parked: ParkedChat) -> bool {
        let worker_alive = parked
            .prompt_tx
            .as_ref()
            .is_some_and(|sender| !sender.is_closed());
        {
            let mut state = parked
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.live_notify = self
                .owned
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .live_notify
                .clone();
            if !worker_alive && state.busy {
                state.busy = false;
                state.live_thinking.active = false;
                state.input_request = None;
                state.turn_started_at = None;
                state.turn_started_epoch_ms = None;
                state.api_call_started_at = None;
                state.detail = "Reconnected. Ready for your next task.".to_string();
            }
            state.notify_live_change();
        }
        self.owned = parked.state;
        if let Some(sender) = &self.owned_watch {
            sender.send_replace(Arc::clone(&self.owned));
        }
        self.prompt_tx = parked.prompt_tx;
        self.input_tx = parked.input_tx;
        self.cancel_tx = parked.cancel_tx;
        self.control_tx = parked.control_tx;
        self.runtime_for = None;
        worker_alive
    }
}

impl Bridge {
    pub(super) fn has_valid_owned_workspace(&self) -> bool {
        self.owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .working_dir
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .is_some_and(|d| {
                let path = Path::new(d);
                path.is_dir() && !is_program_install_dir(path)
            })
    }
}

impl Bridge {
    pub(super) fn ensure_owned_chat(&mut self) {
        if self
            .prompt_tx
            .as_ref()
            .is_some_and(|sender| !sender.is_closed())
        {
            return;
        }
        if !self.has_valid_owned_workspace() {
            return;
        }
        self.start_owned_chat(None);
    }
}

impl Bridge {
    pub(super) async fn ensure_owned_ready(&mut self) -> Result<()> {
        if !self.has_valid_owned_workspace() {
            bail!("Open a project folder first");
        }
        self.ensure_owned_chat();
        if self
            .owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session_id
            .is_none()
        {
            self.send_owned_control(OwnedControl::Ready).await?;
        }
        Ok(())
    }
}

impl Bridge {
    pub(super) fn start_owned_chat(&mut self, client: Option<BridgeSocketClient>) {
        let (tx, rx) = mpsc::channel(1);
        let (input_tx, input_rx) = mpsc::channel(1);
        let (cancel_tx, cancel_rx) = mpsc::channel(1);
        let (control_tx, control_rx) = mpsc::channel(8);
        self.prompt_tx = Some(tx);
        self.input_tx = Some(input_tx);
        self.cancel_tx = Some(cancel_tx);
        self.control_tx = Some(control_tx);
        let state = Arc::clone(&self.owned);
        tokio::spawn(async move {
            if let Err(error) = run_owned_chat(
                Arc::clone(&state),
                rx,
                input_rx,
                cancel_rx,
                control_rx,
                client,
            )
            .await
            {
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                state.finish_turn("Connection interrupted", Some(format!("{error:#}")));
            }
        });
    }
}

impl Bridge {
    pub(super) async fn submit_dictate(&self) -> Result<Value> {
        let run = crate::dictation::run_configured().await?;
        Ok(
            json!({"ok": true, "text": display_text(&run.text, MAX_PROMPT_BYTES), "mode": format!("{:?}", run.mode).to_lowercase()}),
        )
    }
}

/// Default total budget for one desktop command round-trip. Callers with
/// a tighter (poll) or looser (MCP reload) budget wrap or pass their own;
/// the point is that no caller can wait forever on a daemon that accepted
/// the connection and then went silent.
pub(super) const DESKTOP_OUTPUT_DEFAULT_BUDGET: Duration = Duration::from_secs(10);

impl Bridge {
    pub(super) async fn desktop_output(
        &self,
        action: &str,
        selected: Option<&str>,
        value: Option<&str>,
    ) -> Result<Value> {
        self.desktop_output_within(action, selected, value, DESKTOP_OUTPUT_DEFAULT_BUDGET)
            .await
    }

    /// [`Self::desktop_output`] with a caller budget covering connect,
    /// command send, and the whole wait for the matching response —
    /// unrelated events on the connection do not extend it.
    pub(super) async fn desktop_output_within(
        &self,
        action: &str,
        selected: Option<&str>,
        value: Option<&str>,
        budget: Duration,
    ) -> Result<Value> {
        let deadline = Instant::now() + budget;
        let remaining = |deadline: Instant| {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or_else(|| anyhow::anyhow!("Timed out waiting for desktop command `{action}`"))
        };
        let owned_id = self
            .owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session_id
            .clone();
        let id = match selected {
            Some(id) if id != OWN_CHAT => Some(id.to_string()),
            _ => owned_id,
        };
        let socket = selected
            .filter(|id| *id != OWN_CHAT)
            .and_then(|id| self.sessions.get(id))
            .and_then(|session| session.socket.clone())
            .unwrap_or_else(crate::server::socket_path);
        let mut client =
            tokio::time::timeout(remaining(deadline)?, Client::connect_with_path(socket))
                .await
                .map_err(|_| {
                    anyhow::anyhow!("Timed out waiting for desktop command `{action}`")
                })??;
        let request_id = tokio::time::timeout(
            remaining(deadline)?,
            client.desktop_command(action, id.as_deref(), value),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Timed out waiting for desktop command `{action}`"))??;
        loop {
            let event = tokio::time::timeout(remaining(deadline)?, client.read_event())
                .await
                .map_err(|_| {
                    anyhow::anyhow!("Timed out waiting for desktop command `{action}`")
                })??;
            match event {
                ServerEvent::DebugResponse { id, ok, output } if id == request_id => {
                    if !ok {
                        bail!(output);
                    }
                    return serde_json::from_str(&output).context("Invalid desktop response");
                }
                ServerEvent::Error { id, message, .. } if id == request_id => bail!(message),
                _ => {}
            }
        }
    }
}

impl Bridge {
    pub(super) async fn selected_reply(&self, selected: Option<&str>) -> Option<String> {
        if self.is_owned_selected(selected) {
            return None;
        }
        let id = selected.filter(|id| *id != OWN_CHAT)?;
        let value = tokio::time::timeout(
            Duration::from_millis(1200),
            self.desktop_output("history", Some(id), None),
        )
        .await
        .ok()?
        .ok()?;
        // Render the whole conversation, not just the last assistant turn.
        //
        // This used to `.rev().find(assistant)`, so the desktop showed only the
        // most recent answer while the terminal showed every exchange. After a
        // multi-step task ("search subdomains", then "search for bugs") the GUI
        // looked like earlier results had vanished (issue #38). Build the same
        // role-labelled transcript the terminal renders, keeping the most recent
        // messages when the conversation exceeds the reply budget.
        let messages = value.get("messages")?.as_array()?;
        let mut conversation = String::new();
        for message in messages {
            let role = match message.get("role").and_then(Value::as_str) {
                Some("user") => "You",
                Some("assistant") => "AlphaCode",
                _ => continue,
            };
            let Some(body) = message.get("content").and_then(Value::as_str) else {
                continue;
            };
            if body.trim().is_empty() {
                continue;
            }
            append_reply(
                &mut conversation,
                &format!("{role}\n{}\n\n", display_text(body, 8000)),
            );
        }
        (!conversation.trim().is_empty())
            .then(|| display_text(conversation.trim_end(), MAX_REPLY_BYTES))
    }
}

impl Bridge {
    pub(super) async fn submit_model(&mut self, selected: Option<&str>, model: &str) -> Result<()> {
        self.submit_model_selection(selected, model, None).await
    }
}

impl Bridge {
    pub(super) async fn submit_model_selection(
        &mut self,
        selected: Option<&str>,
        model: &str,
        route: Option<&Value>,
    ) -> Result<()> {
        let model = model.trim();
        if model.is_empty() || model.len() > 256 {
            bail!("Model name is invalid");
        }
        // The picker shows the product label for the free pool, so a selection
        // arrives as that label rather than as a routable model id. Translate it
        // back before the request leaves the bridge; otherwise the gateway is
        // asked for a model named after our own UI copy and the switch fails.
        let model = crate::alphacode_app_core::agent::free_pool_rotation::resolve_free_pool_model_selection(model)
            .unwrap_or(model);
        let target = if self.is_owned_selected(selected) {
            self.ensure_owned_ready().await?;
            Some(OWN_CHAT)
        } else {
            selected
        };
        let result = if let Some(route) = route {
            let (provider, method): (String, String) =
                serde_json::from_value(route.clone()).context("Invalid model route")?;
            let selection = serde_json::to_string(&(model, provider, method))?;
            self.desktop_output("model_route", target, Some(&selection))
                .await?
        } else {
            self.desktop_output("model", target, Some(model)).await?
        };
        self.last_runtime_probe = None;
        if let Some(provider) = result.get("provider").and_then(Value::as_str) {
            self.provider = provider.to_string();
        }
        // The server answers with the resolved model id, which for a free-pool
        // selection is the raw internal name. Re-apply the display mapping so a
        // successful switch does not flip the picker back to that name.
        self.model = hidden_pool_models_to_display_names(vec![
            result
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(model)
                .to_string(),
        ])
        .into_iter()
        .next()
        .unwrap_or_default();
        Ok(())
    }
}

impl Bridge {
    pub(super) async fn submit_effort(
        &mut self,
        selected: Option<&str>,
        effort: &str,
    ) -> Result<()> {
        let effort = effort.trim().to_lowercase();
        if effort.is_empty() || effort.len() > 32 {
            bail!("Reasoning effort is invalid");
        }
        let target = if self.is_owned_selected(selected) {
            self.ensure_owned_ready().await?;
            Some(OWN_CHAT)
        } else {
            selected
        };
        let result = self.desktop_output("effort", target, Some(&effort)).await?;
        self.last_runtime_probe = None;
        self.effort = result
            .get("effort")
            .and_then(Value::as_str)
            .unwrap_or(&effort)
            .to_string();
        Ok(())
    }
}

impl Bridge {
    /// Build the request payload the debug socket expects for a "session has a
    /// local connection" target, or `None` for the GUI-owned chat.
    pub(super) fn is_owned(selected: Option<&str>) -> bool {
        selected
            .map(str::trim)
            .is_none_or(|id| id.is_empty() || id == OWN_CHAT)
    }
}

impl Bridge {
    pub(super) fn is_owned_selected(&self, selected: Option<&str>) -> bool {
        if Self::is_owned(selected) {
            return true;
        }
        let target = selected.map(str::trim).unwrap_or("");
        let owned_id = self
            .owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session_id
            .clone();
        !target.is_empty() && owned_id.as_deref() == Some(target)
    }
}

impl Bridge {
    /// Cancel the in-flight generation for the selected chat.
    ///
    /// This mirrors the terminal's Esc: it fires the session's cancel signal
    /// through the standard `Cancel` request, so the running turn stops for
    /// real instead of only clearing the desktop's spinner.
    pub(super) async fn submit_cancel(&mut self, selected: Option<&str>) -> Result<Value> {
        if self.is_owned_selected(selected) {
            let busy = self
                .owned
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .busy;
            if !busy {
                return Ok(
                    json!({"ok": true, "cancelled": false, "detail": "No active GUI turn to cancel"}),
                );
            }
            let sender = self
                .cancel_tx
                .as_ref()
                .context("The chat is not connected yet")?;
            sender
                .send(())
                .await
                .context("The chat connection closed before cancellation")?;
            {
                let mut owned = self.owned.lock().unwrap_or_else(|error| error.into_inner());
                owned.detail = "Cancelling the current turn…".to_string();
                owned.live_status_detail = Some(owned.detail.clone());
                owned.notify_live_change();
            }
            return Ok(json!({"ok": true, "cancelled": true}));
        }

        let result = self.desktop_output("cancel", selected, None).await?;
        Ok(
            json!({"ok": true, "cancelled": result.get("cancelled").and_then(Value::as_bool).unwrap_or(false)}),
        )
    }
}

impl Bridge {
    /// Rename the selected chat (works for live sessions AND stored sessions on disk).
    pub(super) async fn submit_rename(
        &mut self,
        selected: Option<&str>,
        title: Option<&str>,
    ) -> Result<Value> {
        let normalized = title.map(str::trim).filter(|title| !title.is_empty());
        if let Some(title) = normalized
            && title.chars().count() > 120
        {
            bail!("Session title must be 120 characters or fewer");
        }
        let owned_id = self
            .owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session_id
            .clone();
        let targets_owned = self.is_owned_selected(selected);
        let is_live = targets_owned || selected.is_some_and(|id| self.sessions.contains_key(id));

        if is_live {
            let target = if targets_owned {
                Some(OWN_CHAT)
            } else {
                selected
            };
            let result = self.desktop_output("rename", target, normalized).await?;
            let display_title = result
                .get("display_title")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| normalized.map(str::to_string));
            if targets_owned {
                self.owned
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .title = display_title.clone();
            }
            let db_target_id = if targets_owned {
                owned_id
            } else {
                selected.map(str::to_string)
            };
            if let Some(sid) = db_target_id.filter(|s| !s.is_empty() && s != OWN_CHAT) {
                let custom = normalized.map(|_| display_title.as_deref().unwrap_or_default());
                if let Ok(db) = db::GuiDb::open_default()
                    && let Err(err) = db.set_chat_title(&sid, display_title.as_deref(), custom)
                {
                    eprintln!("[gui] failed to persist a chat title: {err:#}");
                }
            }
            crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
            return Ok(json!({"ok": true, "detail": result}));
        }

        let Some(id) = selected.map(str::trim).filter(|id| !id.is_empty()) else {
            bail!("Select a chat to rename");
        };
        let id_owned = id.to_string();
        let next_title = normalized.map(str::to_string);
        let display_title = tokio::task::spawn_blocking(move || -> Result<String> {
            let mut session = crate::session::Session::load(&id_owned)?;
            session.rename_title(next_title);
            let final_title = session.display_title_or_name().to_string();
            session.save()?;
            if let Ok(db) = db::GuiDb::open_default()
                && let Err(err) = db.upsert_chat_from_session(&session)
            {
                eprintln!("[gui] failed to index renamed chat: {err:#}");
            }
            Ok(final_title)
        })
        .await??;
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        Ok(json!({"ok": true, "detail": {"display_title": display_title}}))
    }
}

impl Bridge {
    /// Bookmark/unbookmark ("archive") the selected chat (works for live sessions AND stored sessions on disk).
    pub(super) async fn submit_archive(
        &mut self,
        selected: Option<&str>,
        label: Option<&str>,
        saved: bool,
    ) -> Result<Value> {
        let label = label.map(str::trim).filter(|label| !label.is_empty());
        if label.is_some_and(|label| label.chars().count() > 60) {
            bail!("Saved-chat labels must be 60 characters or fewer");
        }
        let owned_id = self
            .owned
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session_id
            .clone();
        let targets_owned = self.is_owned_selected(selected);
        let is_live = targets_owned || selected.is_some_and(|id| self.sessions.contains_key(id));

        if is_live {
            let target = if targets_owned {
                Some(OWN_CHAT)
            } else {
                selected
            };
            let result = self
                .desktop_output(if saved { "save" } else { "unsave" }, target, label)
                .await?;
            if targets_owned {
                self.owned
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .saved = saved;
            }
            let db_target_id = if targets_owned {
                owned_id
            } else {
                selected.map(str::to_string)
            };
            if let Some(sid) = db_target_id.filter(|s| !s.is_empty() && s != OWN_CHAT)
                && let Ok(db) = db::GuiDb::open_default()
                && let Err(err) = db.set_chat_saved(&sid, saved, label)
            {
                eprintln!("[gui] failed to persist a chat saved flag: {err:#}");
            }
            crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
            return Ok(json!({"ok": true, "saved": saved, "detail": result}));
        }

        let Some(id) = selected.map(str::trim).filter(|id| !id.is_empty()) else {
            bail!("Select a chat to bookmark");
        };
        let id_owned = id.to_string();
        let label_owned = label.map(str::to_string);
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut session = crate::session::Session::load(&id_owned)?;
            if saved {
                session.mark_saved(label_owned);
            } else {
                session.unmark_saved();
            }
            session.save()?;
            if let Ok(db) = db::GuiDb::open_default()
                && let Err(err) = db.upsert_chat_from_session(&session)
            {
                eprintln!("[gui] failed to index saved-state change for chat: {err:#}");
            }
            Ok(())
        })
        .await??;
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        Ok(json!({"ok": true, "saved": saved}))
    }
}

impl Bridge {
    /// Canonical on-disk session index, identical to the CLI session picker.
    pub(super) async fn list_stored_sessions(&mut self, limit: usize) -> Result<Value> {
        let pinned_chats: HashSet<String> = self.gui_state.pinned_chats.iter().cloned().collect();
        let output = tokio::task::spawn_blocking(move || {
            if let Ok(base) = crate::storage::alphacode_dir()
                && let Ok(db) = db::GuiDb::open_default()
                && let Err(err) = db.sync_sessions_index(&base.join("sessions"))
            {
                eprintln!("[gui] failed to sync the session index: {err:#}");
            }
            session_index::desktop_session_index()
        })
        .await
        .context("Could not load saved chats")?;
        let mut value = output;
        let mut truncated = false;
        if let Some(sessions) = value.get_mut("sessions").and_then(Value::as_array_mut) {
            let total = sessions.len();
            if limit > 0 && total > limit {
                sessions.truncate(limit);
                truncated = true;
            }
            for row in sessions.iter_mut() {
                if let Some(id) = row.get("id").and_then(Value::as_str).map(str::to_string) {
                    let is_pinned = pinned_chats.contains(&id);
                    row["pinned"] = json!(is_pinned);
                }
            }
            self.stored_ids = sessions
                .iter()
                .filter_map(|row| {
                    let id = row.get("id")?.as_str()?;
                    let native = row.get("source")?.as_str()? == "alphacode";
                    (native
                        && !id.is_empty()
                        && id
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')))
                    .then(|| id.to_string())
                })
                .collect();
        }
        if truncated {
            value["truncated"] = json!(true);
        }
        Ok(value)
    }
}

impl Bridge {
    /// Replace the companion conversation with a fresh session.
    pub(super) async fn submit_new_chat(&mut self, working_dir: Option<&str>) -> Result<Value> {
        let prev_working_dir = {
            let state = self.owned.lock().unwrap_or_else(|error| error.into_inner());
            state.working_dir.clone()
        };
        // A running turn no longer traps the user in this chat: the current
        // conversation is parked, and its worker keeps the connection (and
        // the turn) alive in the background while the new chat opens. Give
        // the new worker its own state so a late disconnect from the parked
        // chat cannot overwrite the new chat.
        self.park_current_chat(None)?;
        let explicit_dir = working_dir
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
            .map(str::to_string);
        let normalized_dir = if let Some(ref dir) = explicit_dir {
            if let Some(existing) = normalize_existing_dir(dir) {
                if is_program_install_dir(Path::new(&existing)) {
                    None
                } else {
                    self.record_workspace_visit(&existing, true);
                    Some(existing)
                }
            } else if is_program_install_dir(Path::new(dir)) {
                None
            } else {
                Some(dir.clone())
            }
        } else {
            self.gui_state
                .active_workspace
                .clone()
                .or(prev_working_dir)
                .or_else(|| self.gui_state.last_working_dir.clone())
                .and_then(|d| normalize_existing_dir(&d))
                .filter(|d| !is_program_install_dir(Path::new(d)))
        };
        self.replace_owned_chat(OwnedChat {
            detail: "New chat ready. Send a prompt to begin.".to_string(),
            working_dir: normalized_dir.clone(),
            ..OwnedChat::default()
        });
        // Warm the session while a connected desktop user composes.
        if self.owned_watch.is_some() {
            self.ensure_owned_chat();
        }
        self.runtime_for = None;
        Ok(json!({
            "ok": true,
            "action": "new_chat",
            "new_chat": true,
            "session_id": OWN_CHAT,
            "working_dir": normalized_dir,
        }))
    }
}

impl Bridge {
    fn sync_resumed_chat_workspace(&mut self, session_id: &str, working_dir: Option<&str>) {
        let sid = session_id.trim();
        if !sid.is_empty() && sid != OWN_CHAT {
            self.gui_state.last_session_id = Some(sid.to_string());
        }
        if let Some(dir) = working_dir.and_then(normalize_existing_dir)
            && !user_home_dir_or_install(Path::new(&dir))
        {
            self.record_workspace_last_chat(&dir, sid);
            self.record_workspace_visit(&dir, true);
        } else if let Err(err) = save_gui_state(&self.gui_state) {
            eprintln!("[gui] failed to save GUI state after resuming chat {sid}: {err:#}");
        }
    }

    pub(super) async fn resume_stored_chat(&mut self, id: &str) -> Result<Value> {
        let id = id.trim();
        // A chat that is still live in the background is re-activated, not
        // reloaded: its worker never disconnected, so an in-flight turn and
        // the live state are exactly where the user left them. The chat
        // being left is parked in turn, busy or not.
        if self.parked_chat_busy(id).is_some() {
            self.park_current_chat(Some(id))?;
            let parked = self
                .take_parked_chat(id)
                .context("The background chat closed before it could be reopened")?;
            if !self.adopt_parked_chat(parked) {
                self.ensure_owned_chat();
            }
            let adopted_dir = self
                .owned
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .working_dir
                .clone();
            self.sync_resumed_chat_workspace(id, adopted_dir.as_deref());
            return Ok(json!({
                "ok": true,
                "action": "resume_chat",
                "session_id": id,
                "resumed_live": true,
                "working_dir": adopted_dir,
            }));
        }
        // Re-selecting the chat that is already open is not an error: nothing needs reloading. If its
        // worker has gone away (an idle connection that dropped), reconnect it to the same session.
        let (already_open, current_dir) = {
            let owned = self.owned.lock().unwrap_or_else(|error| error.into_inner());
            (
                owned.session_id.as_deref() == Some(id),
                owned.working_dir.clone(),
            )
        };
        if already_open && !id.is_empty() {
            self.ensure_owned_chat();
            self.sync_resumed_chat_workspace(id, current_dir.as_deref());
            return Ok(json!({
                "ok": true,
                "action": "resume_chat",
                "session_id": id,
                "resumed_live": true,
                "working_dir": current_dir,
            }));
        }
        let on_disk = is_safe_session_id(id) && crate::session::session_exists(id);
        // A session the daemon still lists as live is not refused here: the daemon decides who may attach
        // (it allows a session nobody is using, and answers a real conflict with a retry hint). Refusing on
        // this list made a chat that had sat idle or been evicted impossible to reopen.
        if !self.stored_ids.contains(id) && !on_disk {
            bail!("Select a local AlphaCode chat from saved history to resume it");
        }

        let id = id.to_string();
        let (mut restored, transcript_json) = tokio::task::spawn_blocking(move || {
            let session = crate::session::Session::load(&id)?;
            let working_dir = session.working_dir.clone();
            if let Some(path) = &working_dir
                && !std::path::Path::new(path).is_dir()
            {
                bail!("The saved workspace is unavailable: {path}");
            }
            let transcript_json = build_stored_transcript_json(&session);
            let mut transcript = String::new();
            let history = crate::session::render_messages(&session);
            let count = history.len();
            for message in history.into_iter().skip(count.saturating_sub(40)) {
                let role = match message.role.as_str() {
                    "user" => "You",
                    "assistant" => "AlphaCode",
                    _ => "Session",
                };
                let body = display_text(&message.content, 4000);
                if !body.trim().is_empty() {
                    append_reply(&mut transcript, &format!("{role}\n{body}\n\n"));
                }
            }
            Ok::<_, anyhow::Error>((
                OwnedChat {
                    session_id: Some(id),
                    working_dir,
                    title: Some(session.display_title_or_name().to_string()),
                    saved: session.saved,
                    transcript,
                    detail: "Resumed chat. Ready for your next task.".to_string(),
                    ..OwnedChat::default()
                },
                transcript_json,
            ))
        })
        .await
        .context("Could not read the saved chat")??;
        let working_dir = restored
            .working_dir
            .clone()
            .or_else(|| self.gui_state.active_workspace.clone())
            .or_else(|| self.gui_state.last_working_dir.clone());
        let (client, session_id) =
            connect_owned_chat(working_dir.clone(), restored.session_id.take()).await?;
        let resumed_id = session_id.clone();
        restored.session_id = Some(session_id);
        restored.working_dir = working_dir.clone();

        // Keep the previous conversation available until the daemon confirms
        // that the new connection is attached to the requested session. Then
        // park it instead of dropping its connection, so a turn still
        // running in it continues in the background.
        self.park_current_chat(None)?;
        self.replace_owned_chat(restored);
        self.runtime_for = None;
        self.start_owned_chat(Some(client));
        self.sync_resumed_chat_workspace(&resumed_id, working_dir.as_deref());
        Ok(json!({
            "ok": true,
            "transcript": transcript_json,
            "working_dir": working_dir,
        }))
    }
}

impl Bridge {
    pub(super) async fn send_owned_control(
        &mut self,
        build: impl FnOnce(oneshot::Sender<Result<Value, String>>) -> OwnedControl,
    ) -> Result<Value> {
        self.ensure_owned_chat();
        let sender = self
            .control_tx
            .as_ref()
            .filter(|tx| !tx.is_closed())
            .context("AlphaCode GUI session control channel unavailable")?;
        let (tx, rx) = oneshot::channel();
        sender
            .send(build(tx))
            .await
            .context("AlphaCode GUI session closed before control command could be delivered")?;
        let result = tokio::time::timeout(Duration::from_secs(20), rx)
            .await
            .context("Session control command timed out")?
            .context("Session control channel closed")?;
        result.map_err(anyhow::Error::msg)
    }
}

impl Bridge {
    pub(super) async fn submit_input(&mut self, request_id: &str, input: &str) -> Result<()> {
        if input.len() > MAX_PROMPT_BYTES {
            bail!("Command input is too long");
        }
        let sender = self
            .input_tx
            .as_ref()
            .filter(|sender| !sender.is_closed())
            .context("Command connection closed; your input was not sent")?;
        {
            let mut state = self.owned.lock().unwrap_or_else(|error| error.into_inner());
            if state
                .input_request
                .as_ref()
                .is_none_or(|request| request.request_id != request_id)
            {
                bail!("This command-input request has expired; your input was not sent");
            }
            // Consume the request before enqueueing. Duplicate or stale input
            // must never become the next chat prompt, especially passwords.
            state.input_request = None;
            state.detail = "Sending command input…".to_string();
        }
        let (accepted, confirmation) = oneshot::channel();
        sender
            .send(DesktopCommandAnswer {
                request_id: request_id.to_owned(),
                content: input.to_string(),
                accepted,
            })
            .await
            .context("Command connection closed; your input was not sent")?;
        confirmation
            .await
            .context("Command connection closed before input was confirmed")?
            .map_err(anyhow::Error::msg)?;
        Ok(())
    }
}

impl Bridge {
    pub(super) async fn submit(
        &mut self,
        session_id: &str,
        prompt: &str,
        client_prompt_id: Option<&str>,
    ) -> Result<()> {
        self.submit_with_images(session_id, prompt, client_prompt_id, Vec::new())
            .await
    }
}

impl Bridge {
    /// Queue a steering message into the selected chat's running turn.
    ///
    /// This is the desktop counterpart of the CLI's interleave send: the
    /// message goes to the server's per-session soft-interrupt queue and
    /// the model receives it at the turn's next safe point. It is *not* a
    /// second queue model — the server's queue, its persistence, and its
    /// injection points are shared with the CLI. Only the companion chat
    /// can be steered this way; other sessions are not live in this
    /// process.
    pub(super) async fn queue_steer(
        &mut self,
        session_id: Option<&str>,
        prompt: &str,
        images: Vec<(String, String)>,
    ) -> Result<Value> {
        if prompt.trim().is_empty() || prompt.len() > MAX_SUBMIT_PROMPT_BYTES {
            bail!(
                "Enter a steering message between 1 byte and {} bytes",
                MAX_SUBMIT_PROMPT_BYTES
            );
        }
        validate_prompt_images(&images)?;
        if !self.is_owned_selected(session_id) {
            bail!("Steering is available for the active chat while it is working");
        }
        self.send_owned_control(|reply| OwnedControl::QueueSteer {
            content: prompt.to_string(),
            images,
            reply,
        })
        .await
    }

    /// Install the dispatch policy (`/mode` sticky mode or a custom
    /// agent's one-shot restriction) in the daemon session. Only the
    /// owned chat has a control channel; other sessions get an honest
    /// error from the caller instead of a policy that never lands.
    pub(super) async fn set_dispatch_policy(
        &mut self,
        mode: Option<String>,
        allowed_tools: Option<Vec<String>>,
        one_shot: bool,
        clear: bool,
    ) -> Result<Value> {
        self.send_owned_control(|reply| OwnedControl::SetDispatchPolicy {
            mode,
            allowed_tools,
            one_shot,
            clear,
            reply,
        })
        .await
    }

    /// Remove every steering message still waiting in the server queue
    /// (the protocol clears the whole queue, as it does for the CLI).
    pub(super) async fn clear_steers(&mut self, session_id: Option<&str>) -> Result<Value> {
        if !self.is_owned_selected(session_id) {
            bail!("Steering is available for the active chat while it is working");
        }
        self.send_owned_control(|reply| OwnedControl::ClearSteers { reply })
            .await
    }
}

/// The image rules shared by prompt submission and steering: up to six
/// PNG/JPEG/WebP images, valid base64, at most ~4 MiB in total.
pub(super) fn validate_prompt_images(images: &[(String, String)]) -> Result<()> {
    const MAX_ENCODED_IMAGE_BYTES: usize = (4usize * 1024 * 1024).div_ceil(3) * 4 + 24;
    if images.len() > 6
        || images.iter().any(|(mime, data)| {
            !matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
                || data.is_empty()
                || !data
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
        })
        || images.iter().map(|(_, data)| data.len()).sum::<usize>() > MAX_ENCODED_IMAGE_BYTES
    {
        bail!("Attach up to six PNG, JPEG, or WebP images totaling at most 4 MiB");
    }
    Ok(())
}

impl Bridge {
    pub(super) async fn submit_with_images(
        &mut self,
        session_id: &str,
        prompt: &str,
        client_prompt_id: Option<&str>,
        images: Vec<(String, String)>,
    ) -> Result<()> {
        if prompt.trim().is_empty() || prompt.len() > MAX_SUBMIT_PROMPT_BYTES {
            bail!(
                "Enter a prompt between 1 byte and {} bytes",
                MAX_SUBMIT_PROMPT_BYTES
            );
        }
        validate_prompt_images(&images)?;
        let target_id = session_id.trim();
        if !self.is_owned_selected(Some(target_id))
            && !self.sessions.contains_key(target_id)
            && is_safe_session_id(target_id)
            && (self.stored_ids.contains(target_id) || crate::session::session_exists(target_id))
        {
            self.resume_stored_chat(target_id).await?;
        }
        if self.is_owned_selected(Some(target_id)) {
            if !images.is_empty() {
                self.ensure_owned_ready().await?;
                let capabilities = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.desktop_output("input_capabilities", Some(OWN_CHAT), None),
                )
                .await
                .context("Timed out checking the selected model's image support")??;
                if capabilities["supports_image_input"].as_bool() == Some(false) {
                    bail!(
                        "The selected model does not accept images. Switch to an image-capable model before sending."
                    );
                }
            }
            {
                let mut state = self.owned.lock().unwrap_or_else(|error| error.into_inner());
                if state.busy {
                    bail!("AlphaCode chat is still working; wait for its response");
                }
                let has_open_workspace = state
                    .working_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .is_some_and(|d| {
                        let path = Path::new(d);
                        path.is_dir() && !is_program_install_dir(path)
                    });
                if !has_open_workspace {
                    bail!("Open a project folder first before sending a message");
                }
                // Rotate the previous turn into `transcript` and clear live state
                // BEFORE `Ack` so an in-between `status` poll can never return
                // the previous reply as the active turn's `live_reply`.
                let previous = std::mem::take(&mut state.reply);
                state.reply_segments.clear();
                state.reply_segments_bytes = 0;
                state.reply_boundary_pending = false;
                if !previous.is_empty() {
                    append_reply(&mut state.transcript, &previous);
                    append_reply(&mut state.transcript, "\n\n");
                }
                // Steering messages injected during the previous turn join
                // the record here, between that turn and this prompt — the
                // closest linear placement; the server's own history keeps
                // their exact mid-turn position.
                for steer in std::mem::take(&mut state.injected_steers) {
                    append_reply(&mut state.transcript, &format!("You\n{steer}\n\n"));
                }
                append_reply(
                    &mut state.transcript,
                    &format!("You\n{prompt}\n\nAlphaCode\n"),
                );
                state.prompt_pre_recorded = true;
                state.turn_seq = state.turn_seq.saturating_add(1);
                state.client_prompt_id = client_prompt_id.map(str::to_owned);
                state.busy = true;
                state.error = None;
                state.live_thinking = LiveThinking::default();
                state.live_tools.clear();
                state.side_pane_images.clear();
                state.generated_images.clear();
                state.mark_turn_started();
                state.api_call_started_at = Some(Instant::now());
                state.detail = "Connecting to AlphaCode…".to_string();
                state.notify_live_change();
            }
            self.ensure_owned_chat();
            let (accepted, confirmation) = oneshot::channel();
            let Some(sender) = self.prompt_tx.as_ref() else {
                self.owned
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .fail_prompt_delivery("AlphaCode GUI connection unavailable".into());
                bail!("AlphaCode GUI connection unavailable");
            };
            // Enqueue + delivery confirmation share one total budget
            // (the owned-chat ack wait itself is 15s). Without it, a
            // wedged connection task left this call — and the GUI's busy
            // state — hanging forever.
            const PROMPT_DELIVERY_BUDGET: Duration = Duration::from_secs(20);
            let sender = sender.clone();
            let content = prompt.to_string();
            let delivery = tokio::time::timeout(PROMPT_DELIVERY_BUDGET, async move {
                if sender
                    .send(DesktopInput {
                        content,
                        images,
                        accepted,
                    })
                    .await
                    .is_err()
                {
                    return Err(
                        "AlphaCode GUI connection closed; your prompt was not sent".to_string(),
                    );
                }
                match confirmation.await {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(
                        "Connection closed before prompt delivery could be confirmed; check the chat before retrying"
                            .to_string(),
                    ),
                }
            })
            .await;
            match delivery {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    self.owned
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .fail_prompt_delivery(error.clone());
                    bail!(error)
                }
                Err(_elapsed) => {
                    // Unknown, not failed: the prompt may be running.
                    // Do not clear busy blindly — that invites a duplicate
                    // submission; mark it unconfirmed and let the turn's
                    // terminal event reconcile the state.
                    let message =
                        "Delivery could not be confirmed in time; check the chat before retrying";
                    crate::logging::warn(&format!(
                        "gui prompt delivery unconfirmed after {PROMPT_DELIVERY_BUDGET:?}; \
                         leaving busy state for reconciliation"
                    ));
                    self.owned
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .mark_prompt_delivery_unknown(message.into());
                    bail!(message)
                }
            }
            return Ok(());
        }
        if !images.is_empty() {
            bail!(
                "Image attachments are available in desktop chats. Open a new GUI chat to attach images."
            );
        }
        tokio::time::timeout(
            Duration::from_secs(8),
            self.desktop_output("prompt", Some(target_id), Some(prompt)),
        )
        .await
        .context("Delivery could not be confirmed. Check the session before retrying")??;
        Ok(())
    }
}
