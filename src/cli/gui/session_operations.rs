//! Session operations.
use super::*;
use serde::Deserialize;

fn push_transcript_tail(
    rows: &mut std::collections::VecDeque<Value>,
    row: Value,
    count: &mut usize,
) {
    *count = count.saturating_add(1);
    if rows.len() == 40 {
        rows.pop_front();
    }
    rows.push_back(row);
}

pub(super) fn extract_thinking_from_stored_message(
    session: &crate::session::Session,
    stored_index: Option<usize>,
) -> Option<String> {
    let idx = stored_index?;
    let msg = session.messages.get(idx)?;
    let mut parts = Vec::new();
    for block in &msg.content {
        match block {
            crate::message::ContentBlock::Reasoning { text }
            | crate::message::ContentBlock::ReasoningTrace { text }
            | crate::message::ContentBlock::AnthropicThinking { thinking: text, .. } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            }
            crate::message::ContentBlock::OpenAIReasoning { summary, .. } => {
                for s in summary {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

/// Whether the stored message behind a rendered tool row recorded a failure.
fn stored_tool_result_failed(
    session: &crate::session::Session,
    stored_index: Option<usize>,
) -> bool {
    let Some(message) = stored_index.and_then(|idx| session.messages.get(idx)) else {
        return false;
    };
    message.content.iter().any(|block| {
        matches!(
            block,
            crate::message::ContentBlock::ToolResult {
                is_error: Some(true),
                ..
            }
        )
    })
}

pub(super) fn build_stored_transcript_json(session: &crate::session::Session) -> Value {
    let history = crate::session::render_messages(session);
    // A tool's output is stored as its own row, but it belongs to the assistant turn that called
    // the tool. Fold each one into that turn's `tools` so the desktop shows it inside the tool card
    // and never as a message the user appears to have sent.
    let mut rows: std::collections::VecDeque<Value> = std::collections::VecDeque::with_capacity(40);
    let mut count = 0;
    for message in history {
        if message.role == "tool" {
            let call = message.tool_data.as_ref();
            let failed = stored_tool_result_failed(session, message.stored_index);
            let mut entry = json!({
                "id": call.map(|c| c.id.clone()).unwrap_or_default(),
                "name": call.map(|c| c.name.clone()).unwrap_or_else(|| "tool".to_string()),
                "args": call.map(|c| c.input.clone()).unwrap_or(Value::Null),
                "result": display_text(&message.content, 4000),
                "status": if failed { "error" } else { "done" },
            });
            let owner = rows
                .back_mut()
                .filter(|row| row["role"] == "assistant")
                .and_then(|row| row["tools"].as_array_mut());
            match owner {
                Some(tools) => {
                    // Fill the first placeholder the turn announced by name; otherwise add one.
                    if let Some(slot) = tools
                        .iter_mut()
                        .find(|t| t["id"].as_str().is_none_or(str::is_empty))
                    {
                        if entry["name"] == "tool"
                            && let Some(name) = slot["name"].as_str()
                        {
                            entry["name"] = json!(name);
                        }
                        *slot = entry;
                    } else {
                        tools.push(entry);
                    }
                }
                None => push_transcript_tail(
                    &mut rows,
                    json!({"role": "assistant", "text": "", "tools": [entry]}),
                    &mut count,
                ),
            }
            continue;
        }
        let thinking = if message.role == "assistant" {
            extract_thinking_from_stored_message(session, message.stored_index)
                .map(|t| display_text(&t, MAX_THINKING_BYTES))
        } else {
            None
        };
        let tools: Vec<Value> = message
            .tool_calls
            .iter()
            .map(|name| json!({"name": name}))
            .collect();
        let mut row = json!({
            "role": message.role,
            "text": display_text(&message.content, 4000),
            "tools": tools,
        });
        if let Some(thinking_text) = thinking
            && !thinking_text.trim().is_empty()
        {
            row["thinking"] = json!(thinking_text);
        }
        push_transcript_tail(&mut rows, row, &mut count);
    }
    let messages: Vec<Value> = rows.into_iter().collect();
    json!({"message_count": count, "messages": messages})
}

pub(super) fn is_safe_session_id(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty()
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
}

pub(super) async fn load_stored_transcript_response(id: &str) -> Value {
    let stored_id = id.to_string();
    let result = tokio::task::spawn_blocking(move || {
        let session = crate::session::Session::load(&stored_id)?;
        Ok::<_, anyhow::Error>(build_stored_transcript_json(&session))
    })
    .await;
    match result {
        Ok(Ok(transcript)) => json!({"ok": true, "session_id": id, "transcript": transcript}),
        Ok(Err(error)) => {
            json!({"ok": false, "error": format!("Could not load saved chat: {error:#}")})
        }
        Err(error) => {
            json!({"ok": false, "error": format!("Could not load saved chat: {error}")})
        }
    }
}

pub(crate) fn session_state(processing: bool, status: &str) -> &'static str {
    let status = status.trim();
    // Server member-status vocabulary (see the swarm/server status sets):
    // terminal failures are "failed" / "stopped" / "crashed", a user-cancelled
    // turn reports "interrupted" via `turn_terminal_event`, and a live turn
    // may be "running_stale" / "queued" / "busy". Mapping "crashed" or
    // "interrupted" to "ready" presented a dead/interrupted session as
    // normally idle, and "running_stale" / "queued" as not working at all.
    if [
        "error",
        "failed",
        "blocked",
        "waiting",
        "needs_input",
        "cancelled",
        "interrupted",
        "crashed",
        "stopped",
        "timeout",
    ]
    .iter()
    .any(|known| status.eq_ignore_ascii_case(known))
    {
        "attention"
    } else if processing
        || [
            "running",
            "working",
            "processing",
            "running_stale",
            "queued",
            "busy",
        ]
        .iter()
        .any(|known| status.eq_ignore_ascii_case(known))
    {
        "working"
    } else {
        "ready"
    }
}

pub(super) async fn server_sessions(
    _debug_socket: PathBuf,
    socket: PathBuf,
) -> Result<Vec<CompanionSession>> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct SessionRow {
        session_id: String,
        working_dir: Option<String>,
        friendly_name: Option<String>,
        is_processing: Option<bool>,
        status: Option<String>,
        detail: Option<String>,
        saved: Option<bool>,
    }

    let mut client = Client::connect_with_path(socket.clone()).await?;
    let request_id = client.desktop_command("sessions", None, None).await?;
    loop {
        match client.read_event().await? {
            ServerEvent::DebugResponse { id, ok, output } if id == request_id => {
                if !ok {
                    bail!("{output}");
                }
                let sessions: Vec<SessionRow> = serde_json::from_str(&output)?;
                return Ok(sessions
                    .into_iter()
                    .filter_map(|session| {
                        let id = session.session_id;
                        if id.is_empty() {
                            return None;
                        }
                        let directory = session
                            .working_dir
                            .as_deref()
                            .and_then(|path| std::path::Path::new(path).file_name())
                            .and_then(|name| name.to_str());
                        let title = session
                            .friendly_name
                            .as_deref()
                            .filter(|name| !name.trim().is_empty())
                            .or(directory)
                            .unwrap_or(&id);
                        Some(CompanionSession {
                            title: display_text(title, 80),
                            state: session_state(
                                session.is_processing.unwrap_or(false),
                                session.status.as_deref().unwrap_or(""),
                            )
                            .to_string(),
                            detail: display_text(
                                session.detail.as_deref().unwrap_or("Ready for a prompt"),
                                240,
                            ),
                            working_dir: session.working_dir,
                            saved: session.saved.unwrap_or(false),
                            id,
                            socket: Some(socket.clone()),
                        })
                    })
                    .collect());
            }
            ServerEvent::Error { message, .. } => bail!("{message}"),
            _ => {}
        }
    }
}

impl Bridge {
    /// Conversation transcript for the selected chat.
    pub(super) async fn transcript(&self, selected: Option<&str>) -> Value {
        let Some(id) = selected.filter(|id| *id != OWN_CHAT) else {
            return json!({"ok": false, "error": "Transcript is only available for server sessions"});
        };
        if !self.sessions.contains_key(id)
            && (self.stored_ids.contains(id)
                || (is_safe_session_id(id) && crate::session::session_exists(id)))
        {
            return load_stored_transcript_response(id).await;
        }
        let result = match tokio::time::timeout(
            Duration::from_millis(2000),
            self.desktop_output("history", Some(id), None),
        )
        .await
        {
            Ok(Ok(mut output)) => {
                let history_value = output
                    .get_mut("messages")
                    .map(std::mem::take)
                    .unwrap_or_default();
                match history_value {
                    Value::Array(mut history) => {
                        let count = history.len();
                        drop(history.drain(..count.saturating_sub(40)));
                        match history
                            .into_iter()
                            .map(serde_json::from_value::<crate::protocol::HistoryMessage>)
                            .collect::<Result<Vec<_>, _>>()
                        {
                            Ok(history) => {
                                let messages: Vec<_> = history
                                    .into_iter()
                                    .map(|message| {
                                        json!({
                                            "role": message.role,
                                            "text": display_text(&message.content, 4000),
                                            "tools": message.tool_calls.unwrap_or_default()
                                        })
                                    })
                                    .collect();
                                json!({"message_count": count, "messages": messages})
                            }
                            Err(_) => json!({"error": "Malformed transcript response"}),
                        }
                    }
                    _ => json!({"error": "Malformed transcript response"}),
                }
            }
            Ok(Err(error)) => json!({"error": format!("{error:#}")}),
            Err(_) => json!({"error": "Transcript request timed out"}),
        };
        json!({"ok": true, "session_id": id, "transcript": result})
    }
}

impl Bridge {
    pub(super) async fn copy_session(&self, selected: Option<&str>) -> Value {
        let target_id = match selected.filter(|id| *id != OWN_CHAT) {
            Some(id) => Some(id.to_string()),
            None => self
                .owned
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_id
                .clone(),
        };

        if let Some(ref sid) = target_id {
            // 1) Try live export from the owned socket when matching the owned session.
            let is_owned_sid = self
                .owned
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_id
                .as_deref()
                == Some(sid.as_str());
            if is_owned_sid && let Some(tx) = self.control_tx.as_ref().filter(|tx| !tx.is_closed())
            {
                let (reply_tx, reply_rx) = oneshot::channel();
                if tx
                    .send(OwnedControl::GetSessionTranscript {
                        session_id: sid.clone(),
                        reply: reply_tx,
                    })
                    .await
                    .is_ok()
                    && let Ok(Ok(Ok(Some(text)))) =
                        tokio::time::timeout(Duration::from_secs(4), reply_rx).await
                {
                    let lines = text.lines().count();
                    return json!({
                        "ok": true,
                        "action": "copy_session",
                        "session_id": sid,
                        "markdown": text,
                        "lines": lines,
                    });
                }
            }

            // 2) Try on-disk Session::load().clipboard_transcript().
            let sid_clone = sid.clone();
            if let Ok(Ok(Some(text))) = tokio::task::spawn_blocking(move || {
                let session = crate::session::Session::load(&sid_clone)?;
                Ok::<_, anyhow::Error>(session.clipboard_transcript())
            })
            .await
            {
                let lines = text.lines().count();
                return json!({
                    "ok": true,
                    "action": "copy_session",
                    "session_id": sid,
                    "markdown": text,
                    "lines": lines,
                });
            }
        }

        // 3) Fallback to current in-memory owned transcript + reply.
        let owned = self.owned.lock().unwrap_or_else(|e| e.into_inner());
        let mut md = String::new();
        let title = owned.title.as_deref().unwrap_or("AlphaCode Session");
        if !owned.transcript.trim().is_empty() || !owned.reply.trim().is_empty() {
            md.push_str(&format!("# {title}\n\n"));
            if let Some(sid) = &owned.session_id {
                md.push_str(&format!("Session: {sid}\n\n"));
            }
            if !owned.transcript.is_empty() {
                md.push_str(&owned.transcript);
            }
            if !owned.reply.is_empty() {
                if !md.ends_with('\n') {
                    md.push('\n');
                }
                md.push_str(&owned.reply);
            }
        }
        let lines = md.lines().count();
        json!({
            "ok": true,
            "action": "copy_session",
            "session_id": owned.session_id,
            "markdown": md,
            "lines": lines,
        })
    }
}

impl Bridge {
    pub(super) async fn run_tool(&self, request: &BridgeRequest, is_recon: bool) -> Value {
        let action_name = if is_recon { "run_recon" } else { "run_tool" };
        let tool_name = match request
            .tool
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(name) => name.to_string(),
            None => {
                return json!({
                    "ok": false,
                    "action": action_name,
                    "error": "Tool name is required",
                });
            }
        };

        let workspace = self.resolve_workspace_dir(
            request.working_dir.as_deref(),
            request.session_id.as_deref(),
        );
        let session_id = self
            .owned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_id
            .clone()
            .unwrap_or_else(|| "gui-direct".to_string());

        let mut args = request.args.clone().unwrap_or_else(|| json!({}));
        if !args.is_object() {
            args = json!({});
        }

        let registry = gui_tool_registry().await;
        if is_recon
            && let Some(target) = request
                .target
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
        {
            // One tool's schema from the shared cache — not a full
            // rebuild of every definition to check a single name.
            let defs = super::runtime_context::cached_gui_definitions().await;
            if let Some(def) = defs.get(&tool_name)
                && let Some(props) = def
                    .input_schema
                    .get("properties")
                    .and_then(Value::as_object)
                && let Some(obj) = args.as_object_mut()
            {
                if props.contains_key("domain") && !obj.contains_key("domain") {
                    obj.insert("domain".into(), json!(target));
                } else if props.contains_key("targets") && !obj.contains_key("targets") {
                    obj.insert("targets".into(), json!([target]));
                } else if props.contains_key("url") && !obj.contains_key("url") {
                    obj.insert("url".into(), json!(target));
                } else if props.contains_key("target") && !obj.contains_key("target") {
                    obj.insert("target".into(), json!(target));
                } else if props.contains_key("host") && !obj.contains_key("host") {
                    obj.insert("host".into(), json!(target));
                } else if props.contains_key("hosts") && !obj.contains_key("hosts") {
                    obj.insert("hosts".into(), json!([target]));
                }
            }
        }

        let call_id = format!(
            "gui-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let ctx = crate::alphacode_tool_core::ToolContext {
            session_id,
            message_id: call_id.clone(),
            tool_call_id: call_id,
            working_dir: Some(workspace.clone()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::alphacode_tool_core::ToolExecutionMode::Direct,
        };

        let started = Instant::now();
        match registry.execute(&tool_name, args, ctx).await {
            Ok(out) => json!({
                "ok": true,
                "action": action_name,
                "tool": tool_name,
                "title": out.title,
                "output": display_text(&out.output, 32_000),
                "metadata": out.metadata,
                "images": out.images.iter().map(|image| json!({
                    "media_type": image.media_type,
                    "data": image.data,
                    "label": image.label,
                })).collect::<Vec<_>>(),
                "duration_ms": started.elapsed().as_millis() as u64,
                "working_dir": workspace.display().to_string(),
            }),
            Err(err) => json!({
                "ok": false,
                "action": action_name,
                "tool": tool_name,
                "error": format!("{err:#}"),
                "duration_ms": started.elapsed().as_millis() as u64,
            }),
        }
    }
}

impl Bridge {
    pub(super) async fn schedule_action(&self, request: &BridgeRequest) -> Value {
        let op = request
            .op
            .as_deref()
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        let target_id = request.id.clone();
        tokio::task::spawn_blocking(move || {
            let mut manager = match crate::alphacode_app_core::ambient::AmbientManager::new() {
                Ok(m) => m,
                Err(err) => {
                    return json!({
                        "ok": false,
                        "action": "schedule",
                        "error": format!("{err:#}"),
                    });
                }
            };
            match op.as_str() {
                "cancel" | "delete" => {
                    let Some(id) = target_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                        return json!({"ok": false, "action": "schedule", "error": "Schedule id is required"});
                    };
                    match manager.cancel_schedule(id) {
                        Ok(removed) => json!({
                            "ok": true,
                            "action": "schedule",
                            "op": "cancel",
                            "id": id,
                            "removed": removed.is_some(),
                        }),
                        Err(err) => json!({"ok": false, "action": "schedule", "error": format!("{err:#}")}),
                    }
                }
                "pause" | "resume" => {
                    let Some(id) = target_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                        return json!({"ok": false, "action": "schedule", "error": "Schedule id is required"});
                    };
                    let paused = op == "pause";
                    match manager.pause_schedule(id, paused) {
                        Ok(updated) => json!({
                            "ok": true,
                            "action": "schedule",
                            "op": op,
                            "id": id,
                            "updated": updated.is_some(),
                        }),
                        Err(err) => json!({"ok": false, "action": "schedule", "error": format!("{err:#}")}),
                    }
                }
                _ => {
                    let items: Vec<Value> = manager
                        .queue()
                        .items()
                        .iter()
                        .map(|item| {
                            json!({
                                "id": item.id,
                                "scheduled_for": item.scheduled_for.to_rfc3339(),
                                "repeat_every_minutes": item.repeat_every_minutes.map(|v| v.get()),
                                "paused": item.paused,
                                "context": item.context,
                                "task_description": item.task_description,
                                "priority": format!("{:?}", item.priority).to_ascii_lowercase(),
                                "working_dir": item.working_dir,
                                "created_by_session": item.created_by_session,
                            })
                        })
                        .collect();
                    json!({
                        "ok": true,
                        "action": "schedule",
                        "op": "list",
                        "enabled": crate::alphacode_app_core::ambient::AmbientManager::is_enabled(),
                        "state": manager.state(),
                        "items": items,
                    })
                }
            }
        })
        .await
        .unwrap_or_else(|err| json!({"ok": false, "action": "schedule", "error": format!("{err}")}))
    }
}

impl Bridge {
    pub(super) fn slash_commands_list(&self) -> Value {
        let mut seen = HashSet::new();
        let mut commands: Vec<Value> = Vec::new();
        // Advertise only commands the GUI backend implements. Advertising
        // the full TUI registry sent most commands to the model as plain
        // prompt text, including maintainer release commands.
        for (name, help) in crate::alphacode_tui::tui::app::registered_gui_command_entries() {
            if seen.insert(name.to_string()) {
                commands.push(json!({
                    "name": name,
                    "help": help,
                    "kind": super::slash_commands::gui_slash_command_kind(name),
                }));
            }
        }
        for (name, help) in [
            (
                "/doctor",
                "Run local diagnostics and recon tool availability checks",
            ),
            ("/schedule", "List and manage scheduled ambient tasks"),
        ] {
            if seen.insert(name.to_string()) {
                commands.push(json!({
                    "name": name,
                    "help": help,
                    "kind": super::slash_commands::gui_slash_command_kind(name),
                }));
            }
        }
        // Custom slash commands are implemented by the GUI backend
        // (prompt-template dispatch), so they are advertised too.
        for command in crate::extensibility::load_custom_commands(None) {
            let name = format!("/{}", command.name);
            if seen.insert(name.clone()) {
                commands.push(json!({
                    "name": name,
                    "help": command.description,
                    "kind": "prompt_template",
                }));
            }
        }
        json!({
            "ok": true,
            "action": "slash_commands",
            "commands": commands,
        })
    }
}
