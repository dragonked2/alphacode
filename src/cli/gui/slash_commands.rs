//! Slash commands.
use super::*;

/// Every slash command the GUI backend implements, with its kind.
/// `prompt_template` commands intentionally dispatch a crafted prompt;
/// the rest act on the session/workspace directly. The GUI may advertise
/// exactly this set (plus GUI-local `/desktop`, handled in the frontend);
/// anything else must produce a clear in-GUI message, never a prompt to
/// the model. Keep in sync with the `gui` flags in the TUI command
/// registry — a contract test below enforces it.
pub(super) const GUI_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/compact", "session"),
    ("/clear", "session"),
    ("/cls", "session"),
    ("/rewind", "session"),
    ("/copy", "info"),
    ("/context", "info"),
    ("/info", "info"),
    ("/usage", "info"),
    ("/memory", "info"),
    ("/doctor", "info"),
    ("/config", "info"),
    ("/git", "info"),
    ("/agents", "info"),
    ("/skills", "info"),
    ("/schedule", "info"),
    ("/fork", "session"),
    ("/split", "session"),
    ("/transfer", "session"),
    ("/model", "session"),
    ("/improve", "prompt_template"),
    ("/refactor", "prompt_template"),
    ("/plan", "prompt_template"),
    ("/test", "prompt_template"),
    ("/fix", "prompt_template"),
    ("/poke", "prompt_template"),
    ("/mode", "session"),
    ("/agent", "prompt_template"),
    ("/goal", "info"),
    ("/todos", "info"),
    ("/diff", "info"),
    ("/undo", "session"),
];

/// Maintainer/release commands: never advertised or executed from the GUI.
pub(super) const GUI_MAINTAINER_COMMANDS: &[&str] = &[
    "/commit-push",
    "/commit-and-push",
    "/fast-release",
    "/cut-release",
    "/commit-push-release",
    "/remote-release",
];

pub(super) fn gui_slash_command_kind(name: &str) -> Option<&'static str> {
    GUI_SLASH_COMMANDS
        .iter()
        .find(|(command, _)| *command == name)
        .map(|(_, kind)| *kind)
}

/// 1-based rewind index that undoes the last user turn: keep everything
/// before the last user message. `None` when that message is the first
/// (undoing it would clear the conversation; that is `/clear`).
pub(super) fn undo_target_index(roles: &[String]) -> Option<usize> {
    let last_user = roles.iter().rposition(|role| role == "user")?;
    // last_user is 0-based; messages before it count = last_user, and the
    // rewind index is that count (keep that many messages).
    (last_user >= 1).then_some(last_user)
}

fn workflow_todos(workflow: &Value) -> Vec<&Value> {
    workflow["todos"]
        .as_array()
        .map(|todos| todos.iter().collect())
        .unwrap_or_default()
}

pub(super) fn format_todos_summary(workflow: &Value) -> String {
    let todos = workflow_todos(workflow);
    if todos.is_empty() {
        return "No todos yet. Ask AlphaCode to plan with todos, or set one with /goal <text>."
            .to_string();
    }
    let done = todos
        .iter()
        .filter(|t| t["status"].as_str() == Some("completed"))
        .count();
    let mut out = format!("Todos {done}/{} done:", todos.len());
    for todo in todos.iter().take(20) {
        let mark = match todo["status"].as_str() {
            Some("completed") => "✓",
            Some("in_progress") => "▶",
            Some("blocked") => "⊘",
            _ => "·",
        };
        out.push_str(&format!(
            "\n{mark} {}",
            todo["content"].as_str().unwrap_or("")
        ));
    }
    if todos.len() > 20 {
        out.push_str(&format!(
            "\n… and {} more (open the workflow panel)",
            todos.len() - 20
        ));
    }
    out
}

pub(super) fn format_goal_summary(workflow: &Value) -> String {
    let intention = workflow["intention"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let todos = workflow_todos(workflow);
    let done = todos
        .iter()
        .filter(|t| t["status"].as_str() == Some("completed"))
        .count();
    match intention {
        Some(goal) if todos.is_empty() => format!("Goal: {goal}"),
        Some(goal) => format!(
            "Goal: {goal}\nProgress: {done}/{} todos done. /todos lists them.",
            todos.len()
        ),
        None if todos.is_empty() => "No goal set. Use /goal <text> to set one.".to_string(),
        None => format!(
            "No goal set ({done}/{} todos done). Use /goal <text> to set one.",
            todos.len()
        ),
    }
}

pub(super) fn format_diff_summary(res: &Value) -> String {
    let status = res["status"].as_str().unwrap_or("");
    let files: Vec<&str> = status
        .split('\0')
        .filter(|entry| entry.len() > 3)
        .map(|entry| &entry[3..])
        .collect();
    if files.is_empty() {
        return "Working tree clean — no changes. Open the Diff tab for details.".to_string();
    }
    let diff = res["diff"].as_str().unwrap_or("");
    let additions = diff
        .lines()
        .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
        .count();
    let deletions = diff
        .lines()
        .filter(|l| l.starts_with('-') && !l.starts_with("---"))
        .count();
    let mut out = format!(
        "{} changed file{} (+{additions} -{deletions}):",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    for file in files.iter().take(15) {
        out.push_str(&format!("\n· {file}"));
    }
    if files.len() > 15 {
        out.push_str(&format!("\n… and {} more", files.len() - 15));
    }
    out.push_str("\nOpen the Diff tab to review or stage changes.");
    out
}

impl Bridge {
    /// Deliver a dispatch policy to the daemon session, or explain
    /// honestly why it cannot land: only the owned chat has a control
    /// channel, so a policy for another session would be a promise
    /// dispatch never sees.
    async fn apply_dispatch_policy(
        &mut self,
        session_id: Option<&str>,
        mode: Option<String>,
        allowed_tools: Option<Vec<String>>,
        one_shot: bool,
        clear: bool,
    ) -> Result<(), String> {
        if !self.is_owned_selected(session_id) {
            return Err(
                "Permission policy can only be applied to the conversation opened \
                 by this desktop window; open it here first, or set \
                 [permissions] mode in config.toml."
                    .to_string(),
            );
        }
        self.ensure_owned_ready()
            .await
            .map_err(|err| format!("{err:#}"))?;
        self.set_dispatch_policy(mode, allowed_tools, one_shot, clear)
            .await
            .map(|_| ())
            .map_err(|err| format!("{err:#}"))
    }

    /// Switch model (when the definition names one), install the
    /// agent's one-shot dispatch restriction, then submit the turn —
    /// in that order, aborting before submission on any failure so
    /// the turn never runs under the wrong model or without its
    /// restriction.
    async fn dispatch_agent_turn(
        &mut self,
        session_id: Option<&str>,
        prompt: &str,
        model: Option<&str>,
        agent: Option<&crate::extensibility::CustomAgent>,
    ) -> Result<(), String> {
        if let Some(model) = model {
            self.submit_model(session_id, model).await.map_err(|err| {
                format!("Model switch to `{model}` failed, so the turn was not sent: {err:#}")
            })?;
        }
        if let Some(agent) = agent
            && agent.restricts_dispatch()
        {
            let (mode, tools) = agent.dispatch_restriction();
            self.apply_dispatch_policy(
                session_id,
                mode.map(|mode| mode.as_str().to_string()),
                tools,
                true,
                false,
            )
            .await?;
        }
        let target_session = session_id.unwrap_or(OWN_CHAT);
        self.submit(target_session, prompt, None)
            .await
            .map_err(|err| format!("{err:#}"))
    }

    pub(super) async fn execute_slash_command(&mut self, request: &BridgeRequest) -> Value {
        let raw = request
            .command
            .as_deref()
            .or(request.prompt.as_deref())
            .unwrap_or("")
            .trim();
        if raw.is_empty() {
            return json!({
                "ok": false,
                "action": "slash_command",
                "error": "Slash command is required",
            });
        }
        let normalized = if raw.starts_with('/') {
            raw.to_string()
        } else {
            format!("/{raw}")
        };
        let mut parts = normalized.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        if GUI_MAINTAINER_COMMANDS.contains(&cmd.as_str()) {
            return json!({
                "ok": false,
                "action": "slash_command",
                "command": cmd,
                "error": format!("`{cmd}` is a maintainer release command and is not available in the GUI. It was not sent to the model."),
            });
        }

        if matches!(
            cmd.as_str(),
            "/compact" | "/clear" | "/cls" | "/rewind" | "/undo"
        ) && !self.is_owned_selected(request.session_id.as_deref())
        {
            return json!({
                "ok": false,
                "action": "slash_command",
                "command": cmd,
                "error": "This action is available only for a conversation opened by this desktop window"
            });
        }

        match cmd.as_str() {
            "/compact" => match self.send_owned_control(OwnedControl::Compact).await {
                Ok(res) => {
                    json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "session", "data": res})
                }
                Err(err) => {
                    json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                }
            },
            "/clear" | "/cls" => match self.send_owned_control(OwnedControl::Clear).await {
                Ok(res) => {
                    json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "session", "data": res})
                }
                Err(err) => {
                    json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                }
            },
            "/rewind" => {
                if rest.eq_ignore_ascii_case("undo") {
                    match self.send_owned_control(OwnedControl::RewindUndo).await {
                        Ok(res) => {
                            json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "session", "data": res})
                        }
                        Err(err) => {
                            json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                        }
                    }
                } else if let Some(idx) = request.message_index.or_else(|| {
                    (!rest.is_empty())
                        .then(|| rest.parse::<usize>().ok())
                        .flatten()
                }) {
                    match self
                        .send_owned_control(|reply| OwnedControl::Rewind {
                            message_index: idx,
                            reply,
                        })
                        .await
                    {
                        Ok(res) => {
                            json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "session", "data": res})
                        }
                        Err(err) => {
                            json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                        }
                    }
                } else {
                    // Bare `/rewind`: list rewindable messages from current session.
                    let sid = self
                        .owned
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .session_id
                        .clone();
                    let messages = if let Some(sid) = sid {
                        tokio::task::spawn_blocking(move || {
                            let session = crate::session::Session::load(&sid)?;
                            let msgs = crate::session::render_messages(&session);
                            Ok::<_, anyhow::Error>(
                                msgs.into_iter()
                                    .filter(|message| matches!(message.role.as_str(), "user" | "assistant") && message.stored_index.is_some())
                                    .enumerate()
                                    .map(|(i, m)| json!({"index": i + 1, "role": m.role, "preview": display_text(&m.content, 200)}))
                                    .collect::<Vec<_>>(),
                            )
                        })
                        .await
                        .context("Could not read rewind points")
                        .and_then(|result| result)
                    } else {
                        Ok(Vec::new())
                    };
                    match messages {
                        Ok(messages) => {
                            json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "rewind_list", "data": {"messages": messages}})
                        }
                        Err(error) => {
                            json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{error:#}")})
                        }
                    }
                }
            }
            "/copy" => {
                let res = self.copy_session(request.session_id.as_deref()).await;
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "copy", "data": res})
            }
            "/context" | "/info" => {
                let snap = self.snapshot(request.session_id.as_deref()).await;
                let caps = self
                    .runtime_capabilities(request.session_id.as_deref())
                    .await;
                json!({
                    "ok": true,
                    "action": "slash_command",
                    "command": cmd,
                    "kind": "info",
                    "data": {
                        "session_id": snap["owned_session_id"],
                        "model": snap["model"],
                        "provider": snap["provider"],
                        "effort": snap["effort"],
                        "git_branch": snap["git_branch"],
                        "token_metrics": snap["token_metrics"],
                        "tools_count": caps["tools"].as_array().map(|a| a.len()).unwrap_or(0),
                        "skills_count": caps["skills"]["skills"].as_array().map(|a| a.len()).unwrap_or(0),
                        "mcp_servers": caps["mcp"]["servers"],
                    },
                })
            }
            "/usage" => {
                let res = self.usage().await;
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "usage", "data": res})
            }
            "/memory" => {
                let mut sub = BridgeRequest {
                    action: "memory".into(),
                    provider: None,
                    auth_method: None,
                    api_key: None,
                    api_base: None,
                    setup_value: None,
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    prompt: None,
                    model: None,
                    effort: None,
                    title: None,
                    working_dir: request.working_dir.clone(),
                    saved: None,
                    limit: None,
                    include_workflow: false,
                    path: None,
                    new_path: None,
                    content: None,
                    git_op: None,
                    message: None,
                    command: None,
                    timeout_ms: None,
                    max_output_bytes: None,
                    tool: None,
                    args: None,
                    target: None,
                    op: Some("list".into()),
                    id: None,
                    category: None,
                    tags: None,
                    scope: Some("project".into()),
                    key: None,
                    value: None,
                    updates: None,
                    label: None,
                    ..BridgeRequest::default()
                };
                if let Some(note) = rest.strip_prefix("save ") {
                    sub.op = Some("save".into());
                    sub.content = Some(note.trim().to_string());
                } else if let Some(del_id) = rest.strip_prefix("delete ") {
                    sub.op = Some("delete".into());
                    sub.id = Some(del_id.trim().to_string());
                }
                let res = self.memory(&sub).await;
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "memory", "data": res})
            }
            "/doctor" => {
                let res = self.doctor().await;
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "doctor", "data": res})
            }
            "/config" => {
                let res = if let Some(kv) = rest.strip_prefix("set ")
                    && let Some((k, v)) = kv.split_once(' ')
                {
                    let val: Value = serde_json::from_str(v.trim())
                        .unwrap_or_else(|_| Value::String(v.trim().to_string()));
                    let mut cfg_req = BridgeRequest {
                        action: "config_set".into(),
                        provider: None,
                        auth_method: None,
                        api_key: None,
                        api_base: None,
                        setup_value: None,
                        request_id: request.request_id.clone(),
                        session_id: request.session_id.clone(),
                        prompt: None,
                        model: None,
                        effort: None,
                        title: None,
                        working_dir: request.working_dir.clone(),
                        saved: None,
                        limit: None,
                        include_workflow: false,
                        path: None,
                        new_path: None,
                        content: None,
                        git_op: None,
                        message: None,
                        command: None,
                        timeout_ms: None,
                        max_output_bytes: None,
                        tool: None,
                        args: None,
                        target: None,
                        op: None,
                        id: None,
                        category: None,
                        tags: None,
                        scope: None,
                        key: Some(k.trim().to_string()),
                        value: Some(val),
                        updates: None,
                        label: None,
                        ..BridgeRequest::default()
                    };
                    let _ = &mut cfg_req;
                    self.config_set(&cfg_req).await
                } else {
                    self.config_get().await
                };
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "config", "data": res})
            }
            "/git" => {
                let res = self
                    .diff(
                        request.working_dir.as_deref(),
                        request.session_id.as_deref(),
                    )
                    .await;
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "git", "data": res})
            }
            "/agents" => {
                let cfg = self.config_get().await;
                let workflow = tokio::time::timeout(
                    Duration::from_millis(1200),
                    self.desktop_output("workflow", request.session_id.as_deref(), None),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(Value::Null);
                json!({
                    "ok": true,
                    "action": "slash_command",
                    "command": cmd,
                    "kind": "agents",
                    "data": {
                        "agents": cfg["agents"],
                        "workflow": workflow,
                    },
                })
            }
            "/skills" => {
                let caps = self
                    .runtime_capabilities(request.session_id.as_deref())
                    .await;
                json!({
                    "ok": caps["ok"],
                    "action": "slash_command",
                    "command": cmd,
                    "kind": "skills",
                    "data": caps["skills"],
                })
            }
            "/schedule" => {
                let mut sched_req = BridgeRequest {
                    action: "schedule".into(),
                    provider: None,
                    auth_method: None,
                    api_key: None,
                    api_base: None,
                    setup_value: None,
                    request_id: request.request_id.clone(),
                    session_id: request.session_id.clone(),
                    prompt: None,
                    model: None,
                    effort: None,
                    title: None,
                    working_dir: request.working_dir.clone(),
                    saved: None,
                    limit: None,
                    include_workflow: false,
                    path: None,
                    new_path: None,
                    content: None,
                    git_op: None,
                    message: None,
                    command: None,
                    timeout_ms: None,
                    max_output_bytes: None,
                    tool: None,
                    args: None,
                    target: None,
                    op: Some("list".into()),
                    id: None,
                    category: None,
                    tags: None,
                    scope: None,
                    key: None,
                    value: None,
                    updates: None,
                    label: None,
                    ..BridgeRequest::default()
                };
                if let Some(id) = rest.strip_prefix("cancel ") {
                    sched_req.op = Some("cancel".into());
                    sched_req.id = Some(id.trim().to_string());
                } else if let Some(id) = rest.strip_prefix("pause ") {
                    sched_req.op = Some("pause".into());
                    sched_req.id = Some(id.trim().to_string());
                } else if let Some(id) = rest.strip_prefix("resume ") {
                    sched_req.op = Some("resume".into());
                    sched_req.id = Some(id.trim().to_string());
                }
                let res = self.schedule_action(&sched_req).await;
                json!({"ok": res["ok"], "action": "slash_command", "command": cmd, "kind": "schedule", "data": res})
            }
            "/fork" | "/split" => match self.send_owned_control(OwnedControl::Split).await {
                Ok(res) => {
                    json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "session", "data": res})
                }
                Err(err) => {
                    json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                }
            },
            "/transfer" => match self.send_owned_control(OwnedControl::Transfer).await {
                Ok(res) => {
                    json!({"ok": true, "action": "slash_command", "command": cmd, "kind": "session", "data": res})
                }
                Err(err) => {
                    json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                }
            },
            "/model" => {
                if rest.is_empty() {
                    json!({
                        "ok": true,
                        "action": "slash_command",
                        "command": cmd,
                        "kind": "model_picker",
                        "data": {
                            "model": self.model,
                            "provider": self.provider,
                            "models": self.models,
                            "model_options": self.model_options,
                        }
                    })
                } else {
                    match self.submit_model(request.session_id.as_deref(), rest).await {
                        Ok(()) => json!({
                            "ok": true,
                            "action": "slash_command",
                            "command": cmd,
                            "kind": "model",
                            "data": {"model": self.model, "provider": self.provider}
                        }),
                        Err(err) => {
                            json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                        }
                    }
                }
            }

            "/goal" | "/todos" => {
                if cmd == "/goal" && !rest.is_empty() {
                    let prompt = format!(
                        "Set the session goal to: {rest}\nRecord it as the session intention and write a concise todo list with `todo` covering the concrete steps to reach it. Do not start executing yet; confirm the goal and list."
                    );
                    let target_session = request.session_id.as_deref().unwrap_or(OWN_CHAT);
                    match self.submit(target_session, &prompt, None).await {
                        Ok(()) => json!({
                            "ok": true, "action": "slash_command", "command": cmd,
                            "kind": "prompt_dispatched",
                            "data": {"sent": true, "prompt": prompt},
                        }),
                        Err(err) => json!({
                            "ok": false, "action": "slash_command", "command": cmd,
                            "error": format!("{err:#}"),
                        }),
                    }
                } else {
                    let workflow = tokio::time::timeout(
                        Duration::from_millis(1200),
                        self.desktop_output("workflow", request.session_id.as_deref(), None),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(Value::Null);
                    let text = if cmd == "/goal" {
                        format_goal_summary(&workflow)
                    } else {
                        format_todos_summary(&workflow)
                    };
                    json!({
                        "ok": true, "action": "slash_command", "command": cmd,
                        "kind": if cmd == "/goal" { "goal" } else { "todos" },
                        "data": text,
                    })
                }
            }
            "/diff" => {
                let res = self
                    .diff(
                        request.working_dir.as_deref(),
                        request.session_id.as_deref(),
                    )
                    .await;
                if res["ok"].as_bool() == Some(true) {
                    json!({
                        "ok": true, "action": "slash_command", "command": cmd,
                        "kind": "diff", "data": format_diff_summary(&res),
                    })
                } else {
                    json!({
                        "ok": false, "action": "slash_command", "command": cmd,
                        "error": res["error"].as_str().unwrap_or("git diff failed"),
                    })
                }
            }
            "/undo" => {
                // Real undo: rewind conversation AND files to just before the
                // last user turn. The agent-side rewind restores checkpointed
                // file bytes and todo state, and `/rewind undo` reverses it.
                let sid = self
                    .owned
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .session_id
                    .clone();
                let target = if let Some(sid) = sid {
                    tokio::task::spawn_blocking(move || {
                        let session = crate::session::Session::load(&sid)?;
                        let roles: Vec<String> = crate::session::render_messages(&session)
                            .into_iter()
                            .filter(|m| {
                                matches!(m.role.as_str(), "user" | "assistant")
                                    && m.stored_index.is_some()
                            })
                            .map(|m| m.role)
                            .collect();
                        Ok::<_, anyhow::Error>(undo_target_index(&roles))
                    })
                    .await
                    .context("Could not read conversation for undo")
                    .and_then(|result| result)
                } else {
                    Ok(None)
                };
                match target {
                    Ok(Some(idx)) => match self
                        .send_owned_control(|reply| OwnedControl::Rewind {
                            message_index: idx,
                            reply,
                        })
                        .await
                    {
                        Ok(res) => json!({
                            "ok": true, "action": "slash_command", "command": cmd,
                            "kind": "session", "data": res,
                        }),
                        Err(err) => json!({
                            "ok": false, "action": "slash_command", "command": cmd,
                            "error": format!("{err:#}"),
                        }),
                    },
                    Ok(None) => json!({
                        "ok": false, "action": "slash_command", "command": cmd,
                        "error": "Nothing to undo: there is no earlier turn to step back to. Use /clear to start over.",
                    }),
                    Err(error) => json!({
                        "ok": false, "action": "slash_command", "command": cmd,
                        "error": format!("{error:#}"),
                    }),
                }
            }
            "/mode" => {
                if rest.is_empty() {
                    let policy = crate::config::config().permissions.policy();
                    json!({
                        "ok": true,
                        "action": "slash_command",
                        "command": cmd,
                        "kind": "permission_mode",
                        "data": {
                            "mode": policy.mode.as_str(),
                            "description": policy.mode.describe(),
                            "modes": ["plan", "build", "ask", "auto", "reset"],
                        },
                    })
                } else if matches!(rest, "reset" | "default" | "clear") {
                    let applied = self
                        .apply_dispatch_policy(
                            request.session_id.as_deref(),
                            None,
                            None,
                            false,
                            true,
                        )
                        .await;
                    match applied {
                        Ok(()) => {
                            crate::alphacode_core::env::remove_var("ALPHACODE_PERMISSION_MODE");
                            crate::config::invalidate_config_cache();
                            json!({
                                "ok": true,
                                "action": "slash_command",
                                "command": cmd,
                                "kind": "permission_mode",
                                "data": {"mode": "reset", "description": "config/env policy for this session"},
                            })
                        }
                        Err(err) => json!({
                            "ok": false,
                            "action": "slash_command",
                            "command": cmd,
                            "error": err,
                        }),
                    }
                } else {
                    match crate::extensibility::PermissionMode::parse(rest) {
                        Ok(mode) => {
                            let applied = self
                                .apply_dispatch_policy(
                                    request.session_id.as_deref(),
                                    Some(mode.as_str().to_string()),
                                    None,
                                    false,
                                    false,
                                )
                                .await;
                            match applied {
                                Ok(()) => {
                                    // For daemons spawned later; the
                                    // dispatch policy request above is
                                    // what reached the running daemon.
                                    // Set only on success so a failed
                                    // apply leaves no half-state.
                                    crate::alphacode_core::env::set_var(
                                        "ALPHACODE_PERMISSION_MODE",
                                        mode.as_str(),
                                    );
                                    crate::config::invalidate_config_cache();
                                    json!({
                                        "ok": true,
                                        "action": "slash_command",
                                        "command": cmd,
                                        "kind": "permission_mode",
                                        "data": {"mode": mode.as_str(), "description": mode.describe(), "enforced_in_dispatch": true},
                                    })
                                }
                                Err(err) => json!({
                                    "ok": false,
                                    "action": "slash_command",
                                    "command": cmd,
                                    "error": err,
                                }),
                            }
                        }
                        Err(err) => json!({
                            "ok": false,
                            "action": "slash_command",
                            "command": cmd,
                            "error": err,
                        }),
                    }
                }
            }
            "/agent" => {
                let project = request.working_dir.as_deref().map(std::path::PathBuf::from);
                if rest.is_empty() || rest == "list" {
                    let agents = crate::extensibility::load_custom_agents(project.as_deref());
                    json!({
                        "ok": true,
                        "action": "slash_command",
                        "command": cmd,
                        "kind": "custom_agents",
                        "data": {
                            "agents": agents.iter().map(|agent| json!({
                                "name": agent.name,
                                "description": agent.description,
                                "model": agent.model,
                                "tools": agent.tools,
                                "permission_mode": agent.permission_mode.map(|m| m.as_str()),
                            })).collect::<Vec<_>>(),
                        },
                    })
                } else {
                    let (name, task) = match rest.split_once(char::is_whitespace) {
                        Some((name, task)) => (name, task.trim()),
                        None => (rest, ""),
                    };
                    match crate::extensibility::find_custom_agent(project.as_deref(), name) {
                        Some(agent) => {
                            let prompt = agent.compose_prompt(task);
                            let model = agent.model.clone().or_else(|| {
                                crate::alphacode_platform::agent_models::AgentModelPrefs::from_map(
                                    crate::config::config().models.clone(),
                                )
                                .by_role
                                .get(&agent.name.to_ascii_lowercase().replace(['-', ' '], "_"))
                                .cloned()
                            });
                            match self
                                .dispatch_agent_turn(
                                    request.session_id.as_deref(),
                                    &prompt,
                                    model.as_deref(),
                                    Some(&agent),
                                )
                                .await
                            {
                                Ok(()) => json!({
                                    "ok": true,
                                    "action": "slash_command",
                                    "command": cmd,
                                    "kind": "prompt_dispatched",
                                    "data": {"sent": true, "agent": agent.name, "prompt": prompt, "model": model, "dispatch_enforced": agent.restricts_dispatch()},
                                }),
                                Err(err) => json!({
                                    "ok": false,
                                    "action": "slash_command",
                                    "command": cmd,
                                    "error": err,
                                }),
                            }
                        }
                        None => json!({
                            "ok": false,
                            "action": "slash_command",
                            "command": cmd,
                            "error": format!("Unknown custom agent '{name}'. Run /agent to list definitions."),
                        }),
                    }
                }
            }
            "/improve" | "/refactor" | "/plan" | "/test" | "/fix" | "/poke" => {
                let prompt = match cmd.as_str() {
                    "/improve" => {
                        let plan_only = rest == "plan" || rest.starts_with("plan ");
                        let focus = rest.strip_prefix("plan ").map(str::trim).or((!plan_only && !rest.is_empty()).then_some(rest));
                        let focus_line = focus.map(|f| format!("\nFocus area: {f}.")).unwrap_or_default();
                        if plan_only {
                            format!("You are entering improvement planning mode for this repository. Inspect the codebase and write a concise ranked todo list using `todo` with the best 3-7 candidate improvements. Do not edit files.{focus_line}")
                        } else {
                            format!("You are entering improvement mode for this repository. Inspect the codebase, write a concise ranked todo list using `todo`, execute the strongest safe improvements, and validate with builds/tests.{focus_line}")
                        }
                    }
                    "/refactor" => {
                        let focus_line = if rest.is_empty() {
                            String::new()
                        } else {
                            format!("\nFocus area: {rest}.")
                        };
                        format!("Run a safe, behavior-preserving refactor loop on this repository. Inspect code smells/duplication, plan with `todo`, make small verified edits, and run tests after each change.{focus_line}")
                    }
                    "/plan" => {
                        let goal_line = if rest.is_empty() {
                            "Goal: produce a concrete, actionable plan for the current task in focus.".to_string()
                        } else {
                            format!("Goal: {rest}")
                        };
                        format!("You are entering planning mode.\n\n{goal_line}\n\nDo NOT implement anything yet or edit files. Read/search freely, then present the plan inside a ```plan ... ``` fenced block with Goal, Scope, Approach, Validation, and Open questions.")
                    }
                    "/test" => {
                        let target = if rest.is_empty() { "the current changes" } else { rest };
                        format!("Run a layered verification pass for {target}. Execute real builds/tests/linters and report exact commands run, outcomes, and any gaps.")
                    }
                    "/fix" => {
                        let target = if rest.is_empty() { "the current issue or interrupted turn" } else { rest };
                        format!("Diagnose and fix {target}. Inspect recent errors/state, identify the root cause, apply the minimal correct fix, and verify with tests.")
                    }
                    "/poke" => {
                        "Continue working on the remaining incomplete todos/tasks in this session and report progress when done.".to_string()
                    }
                    _ => unreachable!(),
                };
                let target_session = request.session_id.as_deref().unwrap_or(OWN_CHAT);
                match self.submit(target_session, &prompt, None).await {
                    Ok(()) => json!({
                        "ok": true,
                        "action": "slash_command",
                        "command": cmd,
                        "kind": "prompt_dispatched",
                        "data": {"sent": true, "prompt": prompt},
                    }),
                    Err(err) => {
                        json!({"ok": false, "action": "slash_command", "command": cmd, "error": format!("{err:#}")})
                    }
                }
            }
            _ => {
                // Custom slash commands (.alphacode/commands,
                // ~/.alphacode/commands) dispatch as prompt templates;
                // anything else stays a clear in-GUI error, never a
                // prompt to the model.
                let project = request.working_dir.as_deref().map(std::path::PathBuf::from);
                match crate::extensibility::find_custom_command(
                    project.as_deref(),
                    cmd.trim_start_matches('/'),
                ) {
                    Some(command) => {
                        let rendered = command.render(rest);
                        let mut model = command.model.clone();
                        let mut agent_def = None;
                        let prompt = match command.agent.as_deref() {
                            Some(agent_name) => {
                                match crate::extensibility::find_custom_agent(
                                    project.as_deref(),
                                    agent_name,
                                ) {
                                    Some(agent) => {
                                        if model.is_none() {
                                            model = agent.model.clone().or_else(|| {
                                                crate::alphacode_platform::agent_models::preferred_named_model(
                                                    &crate::alphacode_platform::cached_catalog(),
                                                    &crate::alphacode_platform::model_prefs(),
                                                    &agent.name,
                                                    None,
                                                )
                                                .map(|resolved| resolved.route_key)
                                            });
                                        }
                                        let prompt = agent.compose_prompt(&rendered);
                                        agent_def = Some(agent);
                                        prompt
                                    }
                                    None => {
                                        return json!({
                                            "ok": false,
                                            "action": "slash_command",
                                            "command": cmd,
                                            "error": format!("Custom command {cmd} references unknown agent '{agent_name}'."),
                                        });
                                    }
                                }
                            }
                            None => rendered,
                        };
                        match self
                            .dispatch_agent_turn(
                                request.session_id.as_deref(),
                                &prompt,
                                model.as_deref(),
                                agent_def.as_ref(),
                            )
                            .await
                        {
                            Ok(()) => json!({
                                "ok": true,
                                "action": "slash_command",
                                "command": cmd,
                                "kind": "prompt_dispatched",
                                "data": {"sent": true, "custom_command": command.name, "prompt": prompt, "model": model},
                            }),
                            Err(err) => json!({
                                "ok": false,
                                "action": "slash_command",
                                "command": cmd,
                                "error": err,
                            }),
                        }
                    }
                    None => json!({
                        "ok": false,
                        "action": "slash_command",
                        "command": cmd,
                        "error": format!("`{cmd}` is not available in the GUI, so it was not sent to the model. Use a supported GUI command, run it in the TUI, or rephrase as a normal message."),
                    }),
                }
            }
        }
    }
}

#[cfg(test)]
mod gui_slash_contract_tests {
    use super::*;

    #[test]
    fn advertised_gui_commands_match_registry_flags() {
        // /doctor and /schedule are GUI-only (not in the TUI registry);
        // /split is a hidden TUI alias of /fork. Everything else the GUI
        // implements must be flagged `gui` in the registry, and every
        // flagged command must be implemented here.
        let flagged: Vec<&str> = crate::alphacode_tui::tui::app::registered_gui_command_entries()
            .map(|(name, _)| name)
            .collect();
        for name in &flagged {
            assert!(
                gui_slash_command_kind(name).is_some(),
                "{name} is flagged gui in the registry but has no GUI backend handler"
            );
        }
        for (name, _) in GUI_SLASH_COMMANDS {
            if matches!(*name, "/doctor" | "/schedule" | "/split") {
                continue;
            }
            assert!(
                flagged.contains(name),
                "{name} is implemented in the GUI backend but not flagged gui in the registry, so it would never be advertised"
            );
        }
        for name in GUI_MAINTAINER_COMMANDS {
            assert!(
                gui_slash_command_kind(name).is_none(),
                "maintainer command {name} must never be GUI-supported"
            );
            assert!(
                !flagged.contains(name),
                "maintainer command {name} must never be advertised in the GUI"
            );
        }
    }
}
