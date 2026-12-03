//! Session commands for the remote composer.
use super::*;

pub(super) async fn handle(
    app: &mut App,
    remote: &mut RemoteConnection,
    trimmed: &str,
) -> Result<bool> {
    if trimmed == "/resume" || trimmed == "/sessions" || trimmed == "/session" {
        app.open_session_picker();
        app.record_keybinding_slow(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::Resume,
        );
        return Ok(true);
    }

    if trimmed == "/active" {
        app.open_active_sessions_picker();
        return Ok(true);
    }

    if trimmed == "/save" || trimmed.starts_with("/save ") {
        let label = trimmed.strip_prefix("/save").unwrap_or_default().trim();
        let label = if label.is_empty() {
            None
        } else {
            Some(label.to_string())
        };
        if let Err(e) = persist_remote_session_metadata(app, |session| {
            session.mark_saved(label.clone());
        }) {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to save session: {}",
                e
            )));
            return Ok(true);
        }
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        if app.memory_enabled
            && let Err(err) = remote.trigger_memory_extraction().await
        {
            crate::logging::info(&format!(
                "Failed to trigger memory extraction for saved remote session: {}",
                err
            ));
        }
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
        return Ok(true);
    }

    if trimmed == "/unsave" {
        if let Err(e) = persist_remote_session_metadata(app, |session| {
            session.unmark_saved();
        }) {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to save session: {}",
                e
            )));
            return Ok(true);
        }
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        let name = app.session.display_name().to_string();
        app.push_display_message(DisplayMessage::system(format!(
            "Removed bookmark from session {}.",
            name,
        )));
        app.set_status_notice("Bookmark removed");
        return Ok(true);
    }

    if trimmed == "/rename" || trimmed.starts_with("/rename ") {
        let title = trimmed.strip_prefix("/rename").unwrap_or_default().trim();
        if title.is_empty() {
            app.push_display_message(DisplayMessage::error(
                "Usage: /rename <session name> or /rename --clear".to_string(),
            ));
            return Ok(true);
        }

        if title == "--clear" {
            remote.rename_session(None).await?;
            app.set_status_notice("Clearing session name...");
            return Ok(true);
        }

        remote.rename_session(Some(title.to_string())).await?;
        app.set_status_notice("Renaming session...");
        return Ok(true);
    }

    if trimmed == "/transfer" {
        if app.pending_transfer_request {
            app.push_display_message(DisplayMessage::system(
                "A transfer is already pending.".to_string(),
            ));
            app.set_status_notice("Transfer already pending");
            return Ok(true);
        }

        app.pending_split_label = Some("Transfer".to_string());
        if app.is_processing {
            let pause_message = app_mod::commands::transfer_pause_message();
            let pause_display = pause_message.clone();
            match remote
                .soft_interrupt(pause_message, Vec::new(), false)
                .await
            {
                Ok(request_id) => {
                    app.track_pending_soft_interrupt(request_id, pause_display);
                    app.pending_transfer_request = true;
                    app.push_display_message(DisplayMessage::system(
                                    "Queued /transfer. The current session will be asked to pause, then the compacted handoff will open in a new window."
                                        .to_string(),
                                ));
                    app.set_status_notice("Transfer queued after current turn");
                }
                Err(error) => {
                    app.pending_split_label = None;
                    app.push_display_message(DisplayMessage::error(format!(
                        "Failed to queue transfer pause: {}",
                        error
                    )));
                    app.set_status_notice("Transfer queue failed");
                }
            }
        } else {
            app.push_display_message(DisplayMessage::system("Preparing transfer...".to_string()));
            begin_remote_split_launch(app, "Transfer");
            if let Err(error) = remote.transfer().await {
                finish_remote_split_launch(app);
                app.pending_split_label = None;
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to launch transfer session: {}",
                    error
                )));
                app.set_status_notice("Transfer launch failed");
            }
        }
        return Ok(true);
    }

    if handle_workspace_command(app, remote, trimmed).await? {
        return Ok(true);
    }

    if trimmed == "/commit"
        || trimmed == "/commit-push"
        || trimmed == "/commit-and-push"
        || trimmed == "/fast-release"
        || trimmed == "/remote-release"
        || trimmed == "/cut-release"
        || trimmed == "/commit-push-release"
        || trimmed == "/triage"
        || trimmed.starts_with("/triage ")
    {
        let is_triage = trimmed == "/triage" || trimmed.starts_with("/triage ");
        let is_fast_release = matches!(
            trimmed,
            "/fast-release" | "/cut-release" | "/commit-push-release"
        );
        let is_remote_release = trimmed == "/remote-release";
        let is_push = trimmed != "/commit";
        let prompt = if is_triage {
            app_mod::commands::build_triage_prompt(
                trimmed.strip_prefix("/triage").unwrap_or_default(),
            )
        } else if is_fast_release {
            app_mod::commands::build_fast_release_prompt()
        } else if is_remote_release {
            app_mod::commands::build_remote_release_prompt()
        } else if is_push {
            app_mod::commands::build_commit_push_prompt()
        } else {
            app_mod::commands::build_commit_prompt()
        };
        let launch_notice = |interrupted: bool| {
            if is_triage {
                app_mod::commands::triage_launch_notice(interrupted)
            } else if is_fast_release {
                app_mod::commands::fast_release_launch_notice(interrupted)
            } else if is_remote_release {
                app_mod::commands::remote_release_launch_notice(interrupted)
            } else if is_push {
                app_mod::commands::commit_push_launch_notice(interrupted)
            } else {
                app_mod::commands::commit_launch_notice(interrupted)
            }
        };
        let cmd_label = if is_triage {
            "/triage"
        } else if is_fast_release {
            "/fast-release"
        } else if is_remote_release {
            "/remote-release"
        } else if is_push {
            "/commit-push"
        } else {
            "/commit"
        };
        if app.is_processing {
            app.push_display_message(DisplayMessage::system(launch_notice(true)));
            match remote
                .soft_interrupt(prompt.clone(), Vec::new(), false)
                .await
            {
                Ok(request_id) => {
                    app.track_pending_soft_interrupt(request_id, prompt);
                    app.set_status_notice(format!("Interrupting for {}...", cmd_label));
                }
                Err(error) => {
                    app.push_display_message(DisplayMessage::error(format!(
                        "Failed to start {}: {}",
                        cmd_label, error
                    )));
                    app.set_status_notice(format!("{} failed", cmd_label));
                }
            }
        } else {
            app.push_display_message(DisplayMessage::system(launch_notice(false)));
            input_dispatch::begin_remote_send(
                app,
                remote,
                prompt,
                Vec::new(),
                false,
                None,
                false,
                0,
            )
            .await?;
        }
        return Ok(true);
    }

    if trimmed == "/compact" {
        app.push_display_message(DisplayMessage::system(
            "Requesting compaction...".to_string(),
        ));
        remote.compact().await?;
        return Ok(true);
    }

    if trimmed == "/compact mode" || trimmed == "/compact mode status" {
        let mode = app
            .remote_compaction_mode
            .clone()
            .unwrap_or(crate::config::CompactionMode::Reactive);
        app.push_display_message(DisplayMessage::system(format!(
                        "Compaction mode: {}\nAvailable: reactive, proactive, semantic\nUse /compact mode <mode> to change it for this session.",
                        mode.as_str()
                    )));
        return Ok(true);
    }

    if let Some(mode_str) = trimmed.strip_prefix("/compact mode ") {
        let mode_str = mode_str.trim();
        let Some(mode) = crate::config::CompactionMode::parse(mode_str) else {
            app.push_display_message(DisplayMessage::error(
                "Usage: /compact mode <reactive|proactive|semantic>".to_string(),
            ));
            return Ok(true);
        };
        remote.set_compaction_mode(mode).await?;
        return Ok(true);
    }

    Ok(false)
}
