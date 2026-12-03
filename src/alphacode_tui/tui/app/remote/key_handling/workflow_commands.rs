//! Workflow commands for the remote composer.
use super::*;

pub(super) async fn handle(
    app: &mut App,
    remote: &mut RemoteConnection,
    trimmed: &str,
) -> Result<bool> {
    if app.pending_login.is_some() {
        app.input = trimmed.to_string();
        app.cursor_pos = app.input.len();
        app.submit_input();
        return Ok(true);
    }

    if trimmed == "/z" || trimmed == "/zz" || trimmed == "/zzz" {
        use crate::alphacode_tui::provider::copilot::PremiumMode;
        let current = app.provider.premium_mode();

        if trimmed == "/z" {
            app.provider.set_premium_mode(PremiumMode::Normal);
            let _ = remote.set_premium_mode(PremiumMode::Normal as u8).await;
            let _ = crate::config::Config::set_copilot_premium(None);
            app.set_status_notice("Premium: normal");
            app.push_display_message(DisplayMessage::system(
                "Premium request mode reset to normal. (saved to config)".to_string(),
            ));
            return Ok(true);
        }

        let mode = if trimmed == "/zzz" {
            PremiumMode::Zero
        } else {
            PremiumMode::OnePerSession
        };
        if current == mode {
            app.provider.set_premium_mode(PremiumMode::Normal);
            let _ = remote.set_premium_mode(PremiumMode::Normal as u8).await;
            let _ = crate::config::Config::set_copilot_premium(None);
            app.set_status_notice("Premium: normal");
            app.push_display_message(DisplayMessage::system(
                "Premium request mode reset to normal. (saved to config)".to_string(),
            ));
        } else {
            app.provider.set_premium_mode(mode);
            let _ = remote.set_premium_mode(mode as u8).await;
            let config_val = match mode {
                PremiumMode::Zero => "zero",
                PremiumMode::OnePerSession => "one",
                PremiumMode::Normal => "normal",
            };
            let _ = crate::config::Config::set_copilot_premium(Some(config_val));
            let label = match mode {
                PremiumMode::OnePerSession => "one premium per session",
                PremiumMode::Zero => "zero premium requests",
                PremiumMode::Normal => "normal",
            };
            app.set_status_notice(format!("Premium: {}", label));
            app.push_display_message(DisplayMessage::system(format!(
                "Premium mode: {}. Toggle off with /z. (saved to config)",
                label,
            )));
        }
        return Ok(true);
    }

    if let Some(command) = app_mod::commands::parse_poke_command(trimmed) {
        match command {
            Err(error) => app.push_display_message(DisplayMessage::error(error)),
            Ok(app_mod::commands::PokeCommand::Status) => {
                app.push_display_message(DisplayMessage::system(
                    app_mod::commands::poke_status_message(app),
                ));
            }
            Ok(app_mod::commands::PokeCommand::Off) => {
                let cleared = app_mod::commands::disable_auto_poke(app);
                app.set_status_notice("Poke: OFF");
                app.push_display_message(DisplayMessage::system(
                    app_mod::commands::poke_disabled_message(cleared),
                ));
            }
            Ok(app_mod::commands::PokeCommand::Trigger)
            | Ok(app_mod::commands::PokeCommand::On) => {
                match app_mod::commands::activate_auto_poke(app) {
                    app_mod::commands::PokeActivation::EnabledNoIncomplete => {
                        app.push_display_message(DisplayMessage::system(
                            app_mod::commands::poke_enabled_without_incomplete_message(),
                        ));
                    }
                    app_mod::commands::PokeActivation::Queued => {
                        app.push_display_message(DisplayMessage::system(
                            app_mod::commands::poke_queued_display_message(),
                        ));
                    }
                    app_mod::commands::PokeActivation::SendNow {
                        incomplete_count,
                        poke_msg,
                    } => {
                        app.push_display_message(DisplayMessage::system(
                            app_mod::commands::poke_triggered_display_message(incomplete_count),
                        ));

                        let _ =
                            begin_remote_send(app, remote, poke_msg, vec![], true, None, true, 0)
                                .await;
                        app.visible_turn_started = Some(Instant::now());
                    }
                }
            }
        }
        return Ok(true);
    }

    if let Some(command) = app_mod::commands::parse_plan_command(trimmed) {
        let prompt = app_mod::commands::build_plan_prompt(command.goal.as_deref());
        if app.is_processing {
            remote.cancel_with_reason("slash_plan").await?;
            app.set_status_notice("Interrupting for /plan...");
            app.push_display_message(DisplayMessage::system(
                app_mod::commands::plan_launch_notice(command.goal.as_deref(), true),
            ));
            app.queued_messages.push(prompt);
        } else {
            app.push_display_message(DisplayMessage::system(
                app_mod::commands::plan_launch_notice(command.goal.as_deref(), false),
            ));
            let _ = begin_remote_send(app, remote, prompt, vec![], true, None, true, 0).await;
        }
        return Ok(true);
    }

    if let Some(command) = app_mod::commands::parse_improve_command(trimmed) {
        match command {
            Err(error) => app.push_display_message(DisplayMessage::error(error)),
            Ok(app_mod::commands::ImproveCommand::Resume) => {
                let session_id = app
                    .remote_session_id
                    .clone()
                    .unwrap_or_else(|| app.session.id.clone());
                let todos = crate::todo::load_todos(&session_id).unwrap_or_default();
                let incomplete: Vec<_> = todos
                    .iter()
                    .filter(|todo| todo.status != "completed" && todo.status != "cancelled")
                    .collect();

                let mode = app
                    .improve_mode
                    .or_else(|| {
                        app.session
                            .improve_mode
                            .map(app_mod::commands::restore_improve_mode)
                    })
                    .filter(|mode| mode.is_improve());
                let Some(mode) = mode else {
                    app.push_display_message(DisplayMessage::system(
                                    "No saved improve run found for this session. Use /improve or /improve plan to start one."
                                        .to_string(),
                                ));
                    return Ok(true);
                };

                persist_remote_session_metadata(app, |session| {
                    session.improve_mode = Some(app_mod::commands::session_improve_mode_for(mode));
                })?;
                app.improve_mode = Some(mode);
                let prompt = app_mod::commands::build_improve_resume_prompt(mode, &incomplete);

                if app.is_processing {
                    remote.cancel_with_reason("slash_improve_resume").await?;
                    app.set_status_notice("Interrupting for /improve resume...");
                    app.push_display_message(DisplayMessage::system(format!(
                        "♻️ Interrupting and resuming {}...",
                        mode.status_label()
                    )));
                    app.queued_messages.push(prompt);
                } else {
                    app.push_display_message(DisplayMessage::system(format!(
                        "♻️ Resuming {}...",
                        mode.status_label()
                    )));
                    let _ =
                        begin_remote_send(app, remote, prompt, vec![], true, None, true, 0).await;
                }
            }
            Ok(app_mod::commands::ImproveCommand::Status) => {
                app.push_display_message(DisplayMessage::system(
                    app_mod::commands::format_improve_status(app),
                ));
            }
            Ok(app_mod::commands::ImproveCommand::Stop) => {
                let session_id = app
                    .remote_session_id
                    .clone()
                    .unwrap_or_else(|| app.session.id.clone());
                let todos = crate::todo::load_todos(&session_id).unwrap_or_default();
                let has_incomplete = todos
                    .iter()
                    .any(|todo| todo.status != "completed" && todo.status != "cancelled");

                let active_improve_mode = app
                    .improve_mode
                    .or_else(|| {
                        app.session
                            .improve_mode
                            .map(app_mod::commands::restore_improve_mode)
                    })
                    .filter(|mode| mode.is_improve());

                if active_improve_mode.is_none() && !app.is_processing && !has_incomplete {
                    app.push_display_message(DisplayMessage::system(
                        "No active improve loop to stop. Use /improve to start one.".to_string(),
                    ));
                    return Ok(true);
                }

                persist_remote_session_metadata(app, |session| {
                    session.improve_mode = None;
                })?;
                app.improve_mode = None;
                let stop_prompt = app_mod::commands::improve_stop_prompt();
                if app.is_processing {
                    remote.cancel_with_reason("slash_improve_stop").await?;
                    app.set_status_notice("Interrupting for /improve stop...");
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::improve_stop_notice(true),
                    ));
                    app.queued_messages.push(stop_prompt);
                } else {
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::improve_stop_notice(false),
                    ));
                    let _ =
                        begin_remote_send(app, remote, stop_prompt, vec![], true, None, true, 0)
                            .await;
                }
            }
            Ok(app_mod::commands::ImproveCommand::Run { plan_only, focus }) => {
                let mode = app_mod::commands::improve_mode_for(plan_only);
                persist_remote_session_metadata(app, |session| {
                    session.improve_mode = Some(app_mod::commands::session_improve_mode_for(mode));
                })?;
                app.improve_mode = Some(mode);
                let prompt = app_mod::commands::build_improve_prompt(plan_only, focus.as_deref());
                if app.is_processing {
                    remote.cancel_with_reason("slash_improve_run").await?;
                    app.set_status_notice(if plan_only {
                        "Interrupting for /improve plan..."
                    } else {
                        "Interrupting for /improve..."
                    });
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::improve_launch_notice(plan_only, focus.as_deref(), true),
                    ));
                    app.queued_messages.push(prompt);
                } else {
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::improve_launch_notice(
                            plan_only,
                            focus.as_deref(),
                            false,
                        ),
                    ));

                    let _ =
                        begin_remote_send(app, remote, prompt, vec![], true, None, true, 0).await;
                }
            }
        }
        return Ok(true);
    }

    if let Some(command) = app_mod::commands::parse_refactor_command(trimmed) {
        match command {
            Err(error) => app.push_display_message(DisplayMessage::error(error)),
            Ok(app_mod::commands::RefactorCommand::Resume) => {
                let session_id = app
                    .remote_session_id
                    .clone()
                    .unwrap_or_else(|| app.session.id.clone());
                let todos = crate::todo::load_todos(&session_id).unwrap_or_default();
                let incomplete: Vec<_> = todos
                    .iter()
                    .filter(|todo| todo.status != "completed" && todo.status != "cancelled")
                    .collect();

                let mode = app
                    .improve_mode
                    .or_else(|| {
                        app.session
                            .improve_mode
                            .map(app_mod::commands::restore_improve_mode)
                    })
                    .filter(|mode| mode.is_refactor());
                let Some(mode) = mode else {
                    app.push_display_message(DisplayMessage::system(
                                    "No saved refactor run found for this session. Use /refactor or /refactor plan to start one."
                                        .to_string(),
                                ));
                    return Ok(true);
                };

                persist_remote_session_metadata(app, |session| {
                    session.improve_mode = Some(app_mod::commands::session_improve_mode_for(mode));
                })?;
                app.improve_mode = Some(mode);
                let prompt = app_mod::commands::build_refactor_resume_prompt(mode, &incomplete);

                if app.is_processing {
                    remote.cancel_with_reason("slash_refactor_resume").await?;
                    app.set_status_notice("Interrupting for /refactor resume...");
                    app.push_display_message(DisplayMessage::system(format!(
                        "♻️ Interrupting and resuming {}...",
                        mode.status_label()
                    )));
                    app.queued_messages.push(prompt);
                } else {
                    app.push_display_message(DisplayMessage::system(format!(
                        "♻️ Resuming {}...",
                        mode.status_label()
                    )));
                    let _ =
                        begin_remote_send(app, remote, prompt, vec![], true, None, true, 0).await;
                }
            }
            Ok(app_mod::commands::RefactorCommand::Status) => {
                app.push_display_message(DisplayMessage::system(
                    app_mod::commands::format_refactor_status(app),
                ));
            }
            Ok(app_mod::commands::RefactorCommand::Stop) => {
                let session_id = app
                    .remote_session_id
                    .clone()
                    .unwrap_or_else(|| app.session.id.clone());
                let todos = crate::todo::load_todos(&session_id).unwrap_or_default();
                let has_incomplete = todos
                    .iter()
                    .any(|todo| todo.status != "completed" && todo.status != "cancelled");

                let active_refactor_mode = app
                    .improve_mode
                    .or_else(|| {
                        app.session
                            .improve_mode
                            .map(app_mod::commands::restore_improve_mode)
                    })
                    .filter(|mode| mode.is_refactor());

                if active_refactor_mode.is_none() && !app.is_processing && !has_incomplete {
                    app.push_display_message(DisplayMessage::system(
                        "No active refactor loop to stop. Use /refactor to start one.".to_string(),
                    ));
                    return Ok(true);
                }

                persist_remote_session_metadata(app, |session| {
                    session.improve_mode = None;
                })?;
                app.improve_mode = None;
                let stop_prompt = app_mod::commands::refactor_stop_prompt();
                if app.is_processing {
                    remote.cancel_with_reason("slash_refactor_stop").await?;
                    app.set_status_notice("Interrupting for /refactor stop...");
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::refactor_stop_notice(true),
                    ));
                    app.queued_messages.push(stop_prompt);
                } else {
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::refactor_stop_notice(false),
                    ));
                    let _ =
                        begin_remote_send(app, remote, stop_prompt, vec![], true, None, true, 0)
                            .await;
                }
            }
            Ok(app_mod::commands::RefactorCommand::Run { plan_only, focus }) => {
                let mode = app_mod::commands::refactor_mode_for(plan_only);
                persist_remote_session_metadata(app, |session| {
                    session.improve_mode = Some(app_mod::commands::session_improve_mode_for(mode));
                })?;
                app.improve_mode = Some(mode);
                let prompt = app_mod::commands::build_refactor_prompt(plan_only, focus.as_deref());
                if app.is_processing {
                    remote.cancel_with_reason("slash_refactor_run").await?;
                    app.set_status_notice(if plan_only {
                        "Interrupting for /refactor plan..."
                    } else {
                        "Interrupting for /refactor..."
                    });
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::refactor_launch_notice(
                            plan_only,
                            focus.as_deref(),
                            true,
                        ),
                    ));
                    app.queued_messages.push(prompt);
                } else {
                    app.push_display_message(DisplayMessage::system(
                        app_mod::commands::refactor_launch_notice(
                            plan_only,
                            focus.as_deref(),
                            false,
                        ),
                    ));

                    let _ =
                        begin_remote_send(app, remote, prompt, vec![], true, None, true, 0).await;
                }
            }
        }
        return Ok(true);
    }

    Ok(false)
}
