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

impl Bridge {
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

        if matches!(cmd.as_str(), "/compact" | "/clear" | "/cls" | "/rewind")
            && !self.is_owned_selected(request.session_id.as_deref())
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
            _ => json!({
                "ok": false,
                "action": "slash_command",
                "command": cmd,
                "error": format!("`{cmd}` is not available in the GUI, so it was not sent to the model. Use a supported GUI command, run it in the TUI, or rephrase as a normal message."),
            }),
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
