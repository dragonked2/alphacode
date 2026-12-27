//! Sessions.
use super::*;

pub(super) fn handle_btw_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/btw" && !trimmed.starts_with("/btw ") {
        return false;
    }

    let question = trimmed.strip_prefix("/btw").unwrap_or_default().trim();
    if question.is_empty() {
        app.push_display_message(DisplayMessage::error("Usage: /btw <question>".to_string()));
        return true;
    }

    fork_session_with_prompt_local(app, Some(question));
    true
}

/// `/fork [prompt]` and `/split`: fork the current session into a new window.
/// With a prompt, the forked session starts by answering it.
pub(super) fn handle_fork_command(app: &mut App, trimmed: &str) -> bool {
    let rest = if trimmed == "/fork" || trimmed == "/split" {
        ""
    } else if let Some(rest) = trimmed.strip_prefix("/fork ") {
        rest
    } else {
        return false;
    };

    let prompt = rest.trim();
    fork_session_with_prompt_local(app, (!prompt.is_empty()).then_some(prompt));
    true
}

/// Fork the current session (like `/split`) and, when given, deliver `prompt`
/// as the first message of the forked session. Shared by `/btw <question>`,
/// `/fork [prompt]`, and `/split`.
pub(in crate::alphacode_tui::tui::app) fn fork_session_with_prompt_local(
    app: &mut App,
    prompt: Option<&str>,
) {
    let staged = prompt.map(|prompt| (prompt.to_string(), Vec::new()));
    if let Err(error) = launch_forked_session_local(app, staged) {
        app.push_display_message(DisplayMessage::error(format!(
            "Failed to fork session: {}",
            error
        )));
        app.set_status_notice("Fork failed");
    }
}

pub(super) fn load_catchup_candidates(
    app: &App,
) -> Vec<crate::alphacode_tui::tui::session_picker::SessionInfo> {
    let current_session_id = active_session_id(app);
    // Catch Up is an explicit refresh: a session may have finished since the
    // picker cached its list. Do not hide newly completed work until its TTL.
    crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
    crate::alphacode_tui::tui::session_picker::load_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|session| session.id != current_session_id && session.needs_catchup)
        .collect()
}

pub(super) fn handle_catchup_command(app: &mut App, trimmed: &str) -> bool {
    if !trimmed.starts_with("/catchup") {
        return false;
    }
    if !app.is_remote {
        app.push_display_message(DisplayMessage::error(
            "/catchup currently requires a connected shared server session.".to_string(),
        ));
        return true;
    }

    let rest = trimmed.strip_prefix("/catchup").unwrap_or_default().trim();
    match rest {
        "" | "list" | "show" => {
            app.open_catchup_picker();
            true
        }
        "next" => {
            if app.is_processing {
                app.set_status_notice("Finish current work before Catch Up");
                return true;
            }
            let candidates = load_catchup_candidates(app);
            let total = candidates.len();
            let Some(target) = candidates.first() else {
                app.push_display_message(DisplayMessage::system(
                    "No sessions currently need catch up.".to_string(),
                ));
                app.set_status_notice("Catch Up: none waiting");
                return true;
            };

            let source_session_id = active_session_id(app);
            let target_name = crate::id::extract_session_name(&target.id)
                .map(|name| name.to_string())
                .unwrap_or_else(|| target.id.clone());
            app.queue_catchup_resume(
                target.id.clone(),
                Some(source_session_id),
                Some((1, total)),
                true,
            );
            app.push_display_message(DisplayMessage::system(format!(
                "Queued Catch Up for {}.",
                target_name,
            )));
            app.set_status_notice(format!("Catch Up → {}", target_name));
            true
        }
        _ => {
            app.push_display_message(DisplayMessage::error(
                "Usage: /catchup [next|list]".to_string(),
            ));
            true
        }
    }
}

pub(super) fn handle_back_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/back" {
        return false;
    }
    if !app.is_remote {
        app.push_display_message(DisplayMessage::error(
            "/back currently requires a connected shared server session.".to_string(),
        ));
        return true;
    }
    if app.is_processing {
        app.set_status_notice("Finish current work before going back");
        return true;
    }
    let Some(target) = app.pop_catchup_return_target() else {
        app.push_display_message(DisplayMessage::system(
            "No previous Catch Up session is available.".to_string(),
        ));
        app.set_status_notice("Back: empty");
        return true;
    };

    let target_name = crate::id::extract_session_name(&target)
        .map(|name| name.to_string())
        .unwrap_or_else(|| target.clone());
    app.queue_catchup_resume(target, None, None, false);
    app.push_display_message(DisplayMessage::system(format!(
        "Queued return to {}.",
        target_name,
    )));
    app.set_status_notice(format!("Back → {}", target_name));
    true
}

pub(super) fn transcript_opened_message(path: &std::path::Path) -> String {
    format!("Opened transcript file:\n\n  {}", path.display())
}

pub(super) fn transcript_path_message(path: &std::path::Path) -> String {
    format!("Transcript file:\n\n  {}", path.display())
}

pub(super) fn handle_transcript_command(app: &mut App, trimmed: &str) -> bool {
    if trimmed != "/transcript" && trimmed != "/transcript path" {
        if trimmed.starts_with("/transcript ") {
            app.push_display_message(DisplayMessage::error(
                "Usage: /transcript or /transcript path".to_string(),
            ));
            return true;
        }
        return false;
    }

    let session_id = active_session_id(app);
    let path = match crate::session::session_path(&session_id) {
        Ok(path) => path,
        Err(error) => {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to resolve transcript path: {}",
                error
            )));
            return true;
        }
    };

    if !app.is_remote && app.session.id == session_id {
        let _ = app.session.save();
    }

    if trimmed == "/transcript path" {
        app.push_display_message(DisplayMessage::system(transcript_path_message(&path)));
        app.set_status_notice("Transcript path");
        return true;
    }

    match super::super::helpers::open_path_or_url_detached(&path) {
        Ok(()) => {
            app.push_display_message(DisplayMessage::system(transcript_opened_message(&path)));
            app.set_status_notice("Transcript opened");
        }
        Err(error) => app.push_display_message(DisplayMessage::error(format!(
            "Failed to open transcript file {}: {}",
            path.display(),
            error
        ))),
    }

    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_git_status_completed(
    app: &mut App,
    completed: GitStatusCompleted,
) {
    if completed.session_id != active_session_id(app) {
        return;
    }

    match completed.result {
        Ok(message) => {
            app.push_display_message(DisplayMessage::system(message));
            app.set_status_notice("Git status");
        }
        Err(error) => app.push_display_message(DisplayMessage::error(error)),
    }
}

pub(in crate::alphacode_tui::tui::app) fn handle_session_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if handle_subagent_model_command(app, trimmed)
        || app.handle_hotkeys_command(trimmed)
        || app.handle_terminal_setup_command(trimmed)
        || handle_subagent_command(app, trimmed)
        || handle_observe_command(app, trimmed)
        || handle_todos_view_command(app, trimmed)
        || super::super::commands_overnight::handle_overnight_command(app, trimmed)
        || super::super::split_view::handle_split_view_command(app, trimmed)
        || handle_btw_command(app, trimmed)
        || handle_fork_command(app, trimmed)
        || handle_transcript_command(app, trimmed)
        || handle_git_command(app, trimmed)
        || handle_catchup_command(app, trimmed)
        || handle_back_command(app, trimmed)
        || handle_autoreview_command_local(app, trimmed)
        || handle_autojudge_command_local(app, trimmed)
        || handle_review_command_local(app, trimmed)
        || handle_judge_command_local(app, trimmed)
        || handle_selfdev_command(app, trimmed)
    {
        return true;
    }

    if trimmed == "/commit" {
        handle_commit_command_local(app);
        return true;
    }

    if trimmed == "/commit-push" || trimmed == "/commit-and-push" {
        handle_commit_push_command_local(app);
        return true;
    }

    if matches!(
        trimmed,
        "/fast-release" | "/cut-release" | "/commit-push-release"
    ) {
        handle_fast_release_command_local(app);
        return true;
    }

    if trimmed == "/remote-release" {
        handle_remote_release_command_local(app);
        return true;
    }

    // After `/remote-release`: the parser claims only `/remote` + whitespace/end.
    if super::super::commands_remote::handle_remote_command(app, trimmed) {
        return true;
    }

    if trimmed == "/triage" || trimmed.starts_with("/triage ") {
        let rest = trimmed.strip_prefix("/triage").unwrap_or_default();
        handle_triage_command_local(app, rest);
        return true;
    }

    if trimmed == "/resume" || trimmed == "/sessions" || trimmed == "/session" {
        app.open_session_picker();
        app.record_keybinding_slow(super::super::shortcut_hints::LearnableAction::Resume);
        return true;
    }

    if trimmed == "/active" {
        app.open_active_sessions_picker();
        return true;
    }

    if let Some(command) = parse_plan_command(trimmed) {
        handle_plan_command_local(app, command);
        return true;
    }

    if let Some(command) = parse_improve_command(trimmed) {
        match command {
            Ok(command) => handle_improve_command_local(app, command),
            Err(error) => app.push_display_message(DisplayMessage::error(error)),
        }
        return true;
    }

    if let Some(command) = parse_refactor_command(trimmed) {
        match command {
            Ok(command) => handle_refactor_command_local(app, command),
            Err(error) => app.push_display_message(DisplayMessage::error(error)),
        }
        return true;
    }

    if trimmed == "/clear" {
        reset_current_session(app);
        return true;
    }

    if trimmed == "/cls" || trimmed == "/clear-view" {
        app.clear_view_keep_context();
        return true;
    }

    if trimmed == "/save" || trimmed.starts_with("/save ") {
        let label = trimmed.strip_prefix("/save").unwrap_or_default().trim();
        let label = if label.is_empty() {
            None
        } else {
            Some(label.to_string())
        };
        app.session.mark_saved(label.clone());
        if let Err(e) = app.session.save() {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to save session: {}",
                e
            )));
            return true;
        }
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        app.trigger_save_memory_extraction();
        let name = app.session.display_name().to_string();
        let msg = if let Some(ref lbl) = app.session.save_label {
            format!(
                "📌 Session {} saved as \"{}\". It will appear at the top of /resume.",
                name, lbl,
            )
        } else {
            format!(
                "📌 Session {} saved. It will appear at the top of /resume.",
                name,
            )
        };
        app.push_display_message(DisplayMessage::system(msg));
        app.set_status_notice("Session saved");
        return true;
    }

    if trimmed == "/unsave" {
        app.session.unmark_saved();
        if let Err(e) = app.session.save() {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to save session: {}",
                e
            )));
            return true;
        }
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        let name = app.session.display_name().to_string();
        app.push_display_message(DisplayMessage::system(format!(
            "Removed bookmark from session {}.",
            name,
        )));
        app.set_status_notice("Bookmark removed");
        return true;
    }

    if trimmed == "/rename" || trimmed.starts_with("/rename ") {
        let title = trimmed.strip_prefix("/rename").unwrap_or_default().trim();
        if title.is_empty() {
            app.push_display_message(DisplayMessage::error(
                "Usage: /rename <session name> or /rename --clear".to_string(),
            ));
            return true;
        }

        if title == "--clear" {
            app.session.rename_title(None);
            if let Err(e) = app.session.save() {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to clear session name: {}",
                    e
                )));
                return true;
            }
            crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
            app.update_terminal_title();
            let name = app.session.display_title_or_name().to_string();
            app.push_display_message(DisplayMessage::system(format!(
                "Cleared custom name. Session title is now {}.",
                name,
            )));
            app.set_status_notice("Session name cleared");
            return true;
        }

        app.session.rename_title(Some(title.to_string()));
        if let Err(e) = app.session.save() {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to rename session: {}",
                e
            )));
            return true;
        }
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        app.update_terminal_title();
        app.push_display_message(DisplayMessage::system(format!(
            "Renamed session to {}.",
            title,
        )));
        app.set_status_notice("Session renamed");
        return true;
    }

    if trimmed == "/memory status" {
        let default_enabled = crate::config::config().features.memory;
        app.push_display_message(DisplayMessage::system(format!(
            "Memory feature: {} (config default: {})",
            if app.memory_enabled {
                "enabled"
            } else {
                "disabled"
            },
            if default_enabled {
                "enabled"
            } else {
                "disabled"
            }
        )));
        return true;
    }

    if trimmed == "/memory" {
        let new_state = !app.memory_enabled;
        app.set_memory_feature_enabled(new_state);
        let label = if new_state { "ON" } else { "OFF" };
        app.set_status_notice(format!("Memory: {}", label));
        app.push_display_message(DisplayMessage::system(format!(
            "Memory feature {} for this session.",
            if new_state { "enabled" } else { "disabled" }
        )));
        return true;
    }

    if trimmed == "/memory on" {
        app.set_memory_feature_enabled(true);
        app.set_status_notice("Memory: ON");
        app.push_display_message(DisplayMessage::system(
            "Memory feature enabled for this session.".to_string(),
        ));
        return true;
    }

    if trimmed == "/memory off" {
        app.set_memory_feature_enabled(false);
        app.set_status_notice("Memory: OFF");
        app.push_display_message(DisplayMessage::system(
            "Memory feature disabled for this session.".to_string(),
        ));
        return true;
    }

    if trimmed.starts_with("/memory ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /memory [on|off|status]".to_string(),
        ));
        return true;
    }

    if handle_test_command(app, trimmed) {
        return true;
    }

    if trimmed == "/undo" {
        // Undo the last turn: rewind (conversation + checkpointed files +
        // todo state) to just before the last user message. `/rewind undo`
        // reverses it.
        let roles: Vec<String> = crate::session::render_messages(&app.session)
            .into_iter()
            .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
            .map(|m| m.role)
            .collect();
        let target = roles
            .iter()
            .rposition(|role| role == "user")
            .filter(|last_user| *last_user >= 1);
        match target {
            Some(n) => return handle_session_command(app, &format!("/rewind {n}")),
            None => {
                app.push_display_message(DisplayMessage::system(
                    "Nothing to undo: there is no earlier turn to step back to. Use /clear to start over."
                        .to_string(),
                ));
                return true;
            }
        }
    }

    if trimmed == "/goal" || trimmed.starts_with("/goal ") {
        let rest = trimmed.strip_prefix("/goal").unwrap_or_default().trim();
        if rest.is_empty() {
            let plan = crate::todo::load_plan(&app.session.id).unwrap_or_default();
            let todos = crate::todo::load_todos(&app.session.id).unwrap_or_default();
            let done = todos.iter().filter(|t| t.status == "completed").count();
            let text = match plan
                .user_intention
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty())
            {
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
            };
            app.push_display_message(DisplayMessage::system(text));
        } else {
            app.queued_messages.push(format!(
                "Set the session goal to: {rest}\nRecord it as the session intention and write a concise todo list with `todo` covering the concrete steps to reach it. Do not start executing yet; confirm the goal and list."
            ));
            if app.is_processing {
                app.push_display_message(DisplayMessage::system(
                    "Queued /goal; it will run after the current turn.".to_string(),
                ));
            } else {
                app.pending_queued_dispatch = true;
            }
        }
        return true;
    }

    if handle_disabled_mission_command(app, trimmed) {
        return true;
    }

    if handle_goals_command(app, trimmed) {
        return true;
    }

    if trimmed == "/swarm" || trimmed == "/swarm status" {
        let default_enabled = crate::config::config().features.swarm;
        app.push_display_message(DisplayMessage::system(format!(
            "Swarm feature: {} (config default: {})",
            if app.swarm_enabled {
                "enabled"
            } else {
                "disabled"
            },
            if default_enabled {
                "enabled"
            } else {
                "disabled"
            }
        )));
        return true;
    }

    if trimmed == "/swarm on" {
        app.set_swarm_feature_enabled(true);
        app.set_status_notice("Swarm: ON");
        app.push_display_message(DisplayMessage::system(
            "Swarm feature enabled for this session.".to_string(),
        ));
        return true;
    }

    if trimmed == "/swarm off" {
        app.set_swarm_feature_enabled(false);
        app.set_status_notice("Swarm: OFF");
        app.push_display_message(DisplayMessage::system(
            "Swarm feature disabled for this session.".to_string(),
        ));
        return true;
    }

    if trimmed.starts_with("/swarm ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /swarm [on|off|status]".to_string(),
        ));
        return true;
    }

    if trimmed == "/rewind undo" {
        let Some(snapshot) = app.rewind_undo_snapshot.take() else {
            app.push_display_message(DisplayMessage::system("No rewind to undo.".to_string()));
            return true;
        };

        let current_count = app.session.rewind_target_count();
        let restored = snapshot.visible_message_count.saturating_sub(current_count);
        app.session.replace_messages(snapshot.messages);
        // Files back alongside the transcript (no-op when the rewind
        // restored none).
        let file_report = crate::tool::code_intel::checkpoint::undo_last_restore(&app.session.id);
        // Restore the todo state captured at the rewind point alongside the
        // messages, so undo returns the plan to its pre-rewind contents.
        if let Some(todo_state) = &snapshot.todo_state {
            let _ = crate::todo::restore_session_state(&app.session.id, todo_state);
        }
        app.provider_session_id = snapshot.provider_session_id;
        app.session.provider_session_id = snapshot.session_provider_session_id;
        app.session.updated_at = chrono::Utc::now();
        let provider_messages = app.session.messages_for_provider_uncached();
        app.replace_provider_messages(provider_messages);

        app.clear_display_messages();
        // Drop any streaming mermaid preview tied to the transcript being
        // replaced (defensive: submit_input's commit already clears it on the
        // slash-command path, but direct callers must not leak the slot).
        // ACTIVE_DIAGRAMS deliberately survives: undo RESTORES messages whose
        // diagrams are already registered, and the body-cache prefix reuse in
        // ui_prepare.rs means re-rendered-identical messages do not re-run the
        // mermaid path (and so would never re-register if we cleared here).
        app.clear_streaming_render_state();
        for rendered in crate::session::render_messages(&app.session) {
            app.push_display_message(DisplayMessage {
                role: rendered.role,
                content: rendered.content,
                tool_calls: rendered.tool_calls,
                duration_secs: None,
                title: None,
                tool_data: rendered.tool_data,
            });
        }

        let _ = app.session.save();
        app.push_display_message(DisplayMessage::system(format!(
            "✓ Undid rewind. Restored {} message{}{}.",
            restored,
            if restored == 1 { "" } else { "s" },
            if file_report.is_empty() {
                String::new()
            } else {
                format!("; {}", file_report.summary())
            }
        )));
        return true;
    }

    if trimmed == "/rewind" {
        // Number the same rendered transcript entries `/rewind N` targets so
        // the printed numbers always match what a rewind actually does
        // (issue #432).
        let rendered_targets: Vec<_> = crate::session::render_messages(&app.session)
            .into_iter()
            .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
            .collect();
        if rendered_targets.is_empty() {
            app.push_display_message(DisplayMessage::system(
                "No messages in conversation.".to_string(),
            ));
            return true;
        }

        let mut history = String::from("Conversation history:\n\n");
        for (i, msg) in rendered_targets.iter().enumerate() {
            let role_str = match msg.role.as_str() {
                "user" => "👤 User",
                "assistant" => "🤖 Assistant",
                _ => "💬 Message",
            };
            let content = msg.content.replace('\n', " ");
            let preview = crate::util::truncate_str(content.trim(), 80);
            history.push_str(&format!("  {} {} - {}\n", i + 1, role_str, preview));
        }
        history.push_str("\nUse /rewind N to rewind to message N (removes all messages after). After rewinding, use /rewind undo to restore the removed messages.");

        app.push_display_message(DisplayMessage::system(history));
        return true;
    }

    if let Some(num_str) = trimmed.strip_prefix("/rewind ") {
        let num_str = num_str.trim();
        let targets = app.session.rewind_target_stored_indices();
        let visible_count = targets.len();
        match num_str.parse::<usize>() {
            Ok(n) if n > 0 && n <= visible_count => {
                let removed = visible_count - n;
                app.rewind_undo_snapshot = Some(LocalRewindUndoSnapshot {
                    messages: app.session.messages.clone(),
                    provider_session_id: app.provider_session_id.clone(),
                    session_provider_session_id: app.session.provider_session_id.clone(),
                    visible_message_count: visible_count,
                    todo_state: crate::todo::load_session_state(&app.session.id).ok(),
                });
                app.session.truncate_messages(targets[n - 1] + 1);
                // Restore files edited by the rewound-away turns.
                let file_report =
                    crate::tool::code_intel::checkpoint::restore_to_message(&app.session.id, n);
                let provider_messages = app.session.messages_for_provider_uncached();
                app.replace_provider_messages(provider_messages);
                app.session.updated_at = chrono::Utc::now();

                app.clear_display_messages();
                // Same defensive preview clear as /rewind undo above.
                // ACTIVE_DIAGRAMS survives here too: messages BEFORE the
                // rewind point are retained, and body-cache prefix reuse
                // (ui_prepare.rs build_body_from_base) skips re-rendering
                // them, so clearing the registry would orphan the pinned
                // pane / margin widget for diagrams that are still in the
                // transcript. Diagrams from rewound-away messages leak until
                // eviction (ACTIVE_DIAGRAMS_MAX) - a pinned, known tradeoff
                // (tests/swarm_plan_graph_inline.rs).
                app.clear_streaming_render_state();
                for rendered in crate::session::render_messages(&app.session) {
                    app.push_display_message(DisplayMessage {
                        role: rendered.role,
                        content: rendered.content,
                        tool_calls: rendered.tool_calls,
                        duration_secs: None,
                        title: None,
                        tool_data: rendered.tool_data,
                    });
                }

                app.provider_session_id = None;
                app.session.provider_session_id = None;
                let _ = app.session.save();

                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Rewound to message {}. Removed {} message{}{}. Undo anytime with /rewind undo.",
                    n,
                    removed,
                    if removed == 1 { "" } else { "s" },
                    if file_report.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", file_report.summary())
                    }
                )));
            }
            Ok(n) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Invalid message number: {}. Valid range: 1-{}",
                    n, visible_count
                )));
            }
            Err(_) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Usage: /rewind N where N is a message number (1-{})",
                    visible_count
                )));
            }
        }
        return true;
    }

    if let Some(command) = parse_poke_command(trimmed) {
        match command {
            Err(error) => app.push_display_message(DisplayMessage::error(error)),
            Ok(PokeCommand::Status) => {
                app.push_display_message(DisplayMessage::system(poke_status_message(app)));
            }
            Ok(PokeCommand::Off) => {
                let cleared = disable_auto_poke(app);
                app.set_status_notice("Poke: OFF");
                app.push_display_message(DisplayMessage::system(poke_disabled_message(cleared)));
            }
            Ok(PokeCommand::Trigger | PokeCommand::On) => {
                activate_auto_poke_local(app);
            }
        }

        return true;
    }

    if trimmed == "/transfer" {
        if app.is_remote {
            app.push_display_message(DisplayMessage::error(
                "/transfer requires an active connected session in remote mode.".to_string(),
            ));
        } else {
            handle_transfer_command_local(app);
        }
        return true;
    }

    if trimmed.starts_with("/transfer ") {
        app.push_display_message(DisplayMessage::error("Usage: /transfer".to_string()));
        return true;
    }

    false
}
