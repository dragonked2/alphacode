//! Subagents.
use super::*;

pub(in crate::alphacode_tui::tui::app) fn current_subagent_model_summary(app: &App) -> String {
    match app.session.subagent_model.as_deref() {
        Some(model) => format!("fixed {}", model),
        None => format!("inherit current ({})", app.provider.model()),
    }
}

pub(super) fn derive_subagent_description(prompt: &str) -> String {
    let words: Vec<&str> = prompt.split_whitespace().take(4).collect();
    if words.is_empty() {
        "Manual subagent".to_string()
    } else {
        words.join(" ")
    }
}

pub(in crate::alphacode_tui::tui::app) fn parse_manual_subagent_spec(
    rest: &str,
) -> Result<ManualSubagentSpec, String> {
    let mut iter = rest.split_whitespace().peekable();
    let mut subagent_type = "general".to_string();
    let mut model = None;
    let mut session_id = None;
    let mut prompt_tokens = Vec::new();

    while let Some(token) = iter.next() {
        match token {
            "--type" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "Missing value for --type.".to_string())?;
                subagent_type = value.to_string();
            }
            "--model" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "Missing value for --model.".to_string())?;
                model = Some(value.to_string());
            }
            "--continue" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "Missing value for --continue.".to_string())?;
                session_id = Some(value.to_string());
            }
            flag if flag.starts_with("--") => {
                return Err(format!("Unknown flag {}.", flag));
            }
            prompt_start => {
                prompt_tokens.push(prompt_start.to_string());
                prompt_tokens.extend(iter.map(str::to_string));
                break;
            }
        }
    }

    let prompt = prompt_tokens.join(" ").trim().to_string();
    if prompt.is_empty() {
        return Err("Missing prompt. Add text after /subagent.".to_string());
    }

    Ok(ManualSubagentSpec {
        subagent_type,
        model,
        session_id,
        prompt,
    })
}

pub(super) fn launch_manual_subagent(app: &mut App, spec: ManualSubagentSpec) {
    // The deprecated direct "subagent" tool is intentionally not in the
    // registry (`subagent_tool_is_not_registered`), so executing a fabricated
    // tool call only answered "Unknown tool: subagent". A manual subagent is
    // a real piece of orchestration: fork the current session, stage the task
    // as its first submission, and run it in its own terminal window.
    let description = derive_subagent_description(&spec.prompt);
    let label = format!("{} subagent", spec.subagent_type);
    let title = format!("Subagent: {description}");
    // `--continue <session_id>` resumptions need the server-side spawn (the
    // child continues another session's transcript), which the local fork
    // path cannot provide; surface that honestly instead of failing silently.
    if let Some(resume) = spec.session_id.as_deref() {
        app.push_display_message(DisplayMessage::error(format!(
            "Continuing session {resume} in a subagent requires a server session; \
             start the server and call /subagent from a remote client."
        )));
        return;
    }

    app.subagent_status = Some("starting subagent".to_string());
    match super::super::commands_review::launch_manual_subagent_session_local(
        app,
        format!(
            "Subagent task (manual /subagent, type `{}`):\n\n{}",
            spec.subagent_type, spec.prompt
        ),
        Some(title),
        spec.model.clone(),
        label,
    ) {
        Ok(true) => {
            app.subagent_status = Some("running subagent".to_string());
        }
        Ok(false) => {
            app.subagent_status = Some("subagent staged for manual resume".to_string());
        }
        Err(error) => {
            app.subagent_status = None;
            app.push_display_message(DisplayMessage::error(format!(
                "Subagent launch failed: {error:#}"
            )));
        }
    }
}

pub(super) fn handle_subagent_model_command(app: &mut App, trimmed: &str) -> bool {
    if !trimmed.starts_with("/subagent-model") {
        return false;
    }

    if app.is_remote {
        app.push_display_message(DisplayMessage::error(
            "/subagent-model requires a live alphacode server connection in remote mode."
                .to_string(),
        ));
        return true;
    }

    let rest = trimmed
        .strip_prefix("/subagent-model")
        .unwrap_or_default()
        .trim();

    if rest.is_empty() || matches!(rest, "show" | "status") {
        app.push_display_message(DisplayMessage::system(format!(
            "Subagent model for this session: {}\n\nUse /subagent-model <name> to pin a model, or /subagent-model inherit to use the current model.",
            current_subagent_model_summary(app)
        )));
        return true;
    }

    if matches!(rest, "inherit" | "reset" | "clear") {
        app.session.subagent_model = None;
        let _ = app.session.save();
        app.push_display_message(DisplayMessage::system(format!(
            "Subagent model reset to inherit the current model ({}).",
            app.provider.model()
        )));
        app.set_status_notice("Subagent model: inherit");
        return true;
    }

    app.session.subagent_model = Some(rest.to_string());
    let _ = app.session.save();
    app.push_display_message(DisplayMessage::system(format!(
        "Subagent model pinned to {} for this session.",
        rest
    )));
    app.set_status_notice(format!("Subagent model → {}", rest));
    true
}

pub(super) fn handle_subagent_command(app: &mut App, trimmed: &str) -> bool {
    if !trimmed.starts_with("/subagent") || trimmed.starts_with("/subagent-model") {
        return false;
    }

    if app.is_remote {
        app.push_display_message(DisplayMessage::error(
            "/subagent requires a live alphacode server connection in remote mode.".to_string(),
        ));
        return true;
    }

    let rest = trimmed.strip_prefix("/subagent").unwrap_or_default().trim();
    if rest.is_empty() {
        app.push_display_message(DisplayMessage::error(
            "Usage: /subagent [--type <kind>] [--model <name>] [--continue <session_id>] <prompt>"
                .to_string(),
        ));
        return true;
    }

    match parse_manual_subagent_spec(rest) {
        Ok(spec) => launch_manual_subagent(app, spec),
        Err(error) => {
            app.push_display_message(DisplayMessage::error(format!(
                "{}\nUsage: /subagent [--type <kind>] [--model <name>] [--continue <session_id>] <prompt>",
                error
            )));
        }
    }
    true
}

pub(super) fn parse_agents_target(
    raw: &str,
) -> Option<crate::alphacode_tui::tui::AgentModelTarget> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "swarm" | "agent" | "agents" | "subagent" | "subagents" => {
            Some(crate::alphacode_tui::tui::AgentModelTarget::Swarm)
        }
        "review" | "reviewer" | "code-review" | "codereview" => {
            Some(crate::alphacode_tui::tui::AgentModelTarget::Review)
        }
        "judge" | "judging" | "execution-judge" | "autojudge" => {
            Some(crate::alphacode_tui::tui::AgentModelTarget::Judge)
        }
        "memory" | "memories" | "sidecar" => {
            Some(crate::alphacode_tui::tui::AgentModelTarget::Memory)
        }
        "ambient" => Some(crate::alphacode_tui::tui::AgentModelTarget::Ambient),
        _ => None,
    }
}

pub(super) fn file_has_nonblank_content(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .map(|content| !content.trim().is_empty())
        .unwrap_or(false)
}

pub(super) fn ensure_swarm_prompt_edit_path(
    working_dir: Option<&str>,
    alphacode_dir: &std::path::Path,
) -> std::io::Result<PathBuf> {
    let project_dir = match working_dir {
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir()?,
    };
    let project_path = project_dir.join(".alphacode").join("swarm-prompt.md");
    if file_has_nonblank_content(&project_path) {
        return Ok(project_path);
    }

    let global_path = alphacode_dir.join("swarm-prompt.md");
    if file_has_nonblank_content(&global_path) {
        return Ok(global_path);
    }

    std::fs::create_dir_all(alphacode_dir)?;
    let contents = format!("{}\n", crate::prompt::DEFAULT_SWARM_PROMPT.trim());
    std::fs::write(&global_path, contents)?;
    Ok(global_path)
}

pub(in crate::alphacode_tui::tui::app) fn handle_swarm_prompt_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if trimmed != "/swarm-prompt"
        && trimmed != "/swarm-prompt edit"
        && trimmed != "/swarm-prompt open"
    {
        if trimmed.starts_with("/swarm-prompt ") {
            app.push_display_message(DisplayMessage::error("Usage: /swarm-prompt".to_string()));
            return true;
        }
        return false;
    }

    let alphacode_dir = match crate::storage::alphacode_dir() {
        Ok(path) => path,
        Err(error) => {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to locate the Alphacode config directory: {}",
                error
            )));
            return true;
        }
    };
    let path =
        match ensure_swarm_prompt_edit_path(app.session.working_dir.as_deref(), &alphacode_dir) {
            Ok(path) => path,
            Err(error) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to prepare the swarm prompt file: {}",
                    error
                )));
                return true;
            }
        };

    let default_editor = if cfg!(target_os = "windows") {
        "notepad".to_string()
    } else {
        "nano".to_string()
    };
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or(default_editor);
    let mut parts = editor.split_whitespace();
    let Some(bin) = parts.next() else {
        app.push_display_message(DisplayMessage::error(
            "$VISUAL/$EDITOR is empty; cannot open the swarm prompt.".to_string(),
        ));
        return true;
    };
    let extra: Vec<&str> = parts.collect();
    match std::process::Command::new(bin)
        .args(&extra)
        .arg(&path)
        .spawn()
    {
        Ok(_) => {
            app.push_display_message(DisplayMessage::system(format!(
                "Opening the active swarm routing prompt in {}:\n{}\n\nChanges apply after restarting or reloading Alphacode because running agent tool registries cache the prompt.",
                editor,
                path.display()
            )));
            app.set_status_notice("Opened swarm prompt");
        }
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Failed to launch editor '{}' for {}: {}",
            editor,
            path.display(),
            error
        ))),
    }
    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_agents_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if !trimmed.starts_with("/agents") {
        return false;
    }

    let rest = trimmed.strip_prefix("/agents").unwrap_or_default().trim();
    if rest.is_empty() {
        app.open_agents_picker();
        return true;
    }

    let Some(target) = parse_agents_target(rest) else {
        app.push_display_message(DisplayMessage::error(
            "Usage: /agents or /agents <swarm|review|judge|memory|ambient>".to_string(),
        ));
        return true;
    };

    app.open_agent_model_picker(target);
    true
}
