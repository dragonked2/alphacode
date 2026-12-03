//! Runtime commands for the remote composer.
use super::*;

pub(super) async fn handle(
    app: &mut App,
    remote: &mut RemoteConnection,
    trimmed: &str,
) -> Result<bool> {
    if app_mod::commands_copy::handle_remote_copy_command(app, remote, trimmed).await {
        return Ok(true);
    }

    if let Some(topic) = trimmed
        .strip_prefix("/help ")
        .or_else(|| trimmed.strip_prefix("/? "))
    {
        if let Some(help) = app.command_help(topic) {
            app.push_display_message(DisplayMessage::system(help));
        } else {
            app.push_display_message(DisplayMessage::error(
                app_mod::commands::unknown_command_message(app, topic),
            ));
        }
        return Ok(true);
    }

    if trimmed == "/help" || trimmed == "/?" || trimmed == "/commands" {
        app.open_help();
        return Ok(true);
    }

    if app_mod::commands::handle_dictation_command(app, trimmed) {
        return Ok(true);
    }

    if handle_remote_rewind_command(app, remote, trimmed).await? {
        return Ok(true);
    }

    if trimmed == "/reload" {
        let client_needs_reload = app.has_newer_binary();
        let server_needs_reload = app.remote_server_has_update.unwrap_or(client_needs_reload);

        if !client_needs_reload && !server_needs_reload {
            app.push_display_message(DisplayMessage::system(
                "No newer binary found. Nothing to reload.".to_string(),
            ));
            return Ok(true);
        }

        if server_needs_reload {
            app.append_reload_message("Reloading server with newer binary...");
            remote.reload().await?;
        }

        if client_needs_reload {
            app.push_display_message(DisplayMessage::system(
                "Reloading client with newer binary...".to_string(),
            ));
            let session_id = app.reload_handoff_session_id();
            app.save_input_for_reload(&session_id);
            app.reload_requested = Some(session_id);
            app.should_quit = true;
        }
        return Ok(true);
    }

    if trimmed == "/client-reload" {
        app.push_display_message(DisplayMessage::system("Reloading client...".to_string()));
        let session_id = app.reload_handoff_session_id();
        app.save_input_for_reload(&session_id);
        app.reload_requested = Some(session_id);
        app.should_quit = true;
        return Ok(true);
    }

    if trimmed == "/server-reload" {
        app.append_reload_message("Reloading server...");
        remote.reload().await?;
        return Ok(true);
    }

    if trimmed == "/continue" || trimmed == "/resumeall" || trimmed == "/resume-all" {
        app.push_display_message(DisplayMessage::system(
            "Continuing all interrupted sessions...".to_string(),
        ));
        match remote.resume_all_sessions().await {
            Ok(_) => app.set_status_notice("Continuing interrupted sessions..."),
            Err(error) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to continue sessions: {}",
                    error
                )));
                app.set_status_notice("Continue all failed");
            }
        }
        return Ok(true);
    }

    if trimmed == "/rebuild" {
        let session_id = app
            .remote_session_id
            .clone()
            .unwrap_or_else(|| crate::id::new_id("ses"));
        app.start_background_client_rebuild(session_id);
        return Ok(true);
    }

    if trimmed == "/update" {
        handle_remote_update_command(app, remote).await?;
        return Ok(true);
    }

    if trimmed == "/quit" {
        crate::telemetry::end_session_with_reason(
            app.provider.name(),
            &app.provider.model(),
            crate::telemetry::SessionEndReason::NormalExit,
        );
        // In remote mode the shared server owns session lifecycle persistence.
        // Exiting this client should not overwrite the server's session file.
        app.should_quit = true;
        return Ok(true);
    }

    if app_mod::model_context::is_refresh_model_list_command(trimmed) {
        app.pending_remote_model_refresh_snapshot = Some((
            app.remote_available_entries.clone(),
            app.remote_model_options.clone(),
        ));
        super::super::super::local::handle_ui_activity(
            app,
            crate::bus::UiActivity::catalog(
                app.remote_session_id
                    .clone()
                    .or_else(|| Some(app.session.id.clone())),
                "Model List Refresh Started\n\nAsked the remote server to refresh the provider model catalog. Alphacode will show the discovered model and route changes when the server responds.",
                Some("Refreshing model list..."),
            ),
        );
        match remote.refresh_models().await {
            Ok(()) => app.set_status_notice("Refreshing model list..."),
            Err(error) => {
                app.pending_remote_model_refresh_snapshot = None;
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to refresh model list: {}",
                    error
                )));
                app.set_status_notice("Model list refresh failed");
            }
        }
        return Ok(true);
    }

    if trimmed == "/model"
        || trimmed == "/models"
        || trimmed == "/set model"
        || trimmed == "/set models"
    {
        let _ = remote.refresh_models().await;
        // `refresh_models` re-queries providers and pushes the
        // result over the bus, where oversized frames get
        // downgraded to names-only. Also request the catalog
        // directly so the picker gets real route expansion even
        // when the bus push is downgraded and no usable local
        // catalog cache exists (otherwise every row is a
        // placeholder "remote-catalog" entry).
        let _ = remote.request_model_catalog().await;
        app.set_status_notice("Refreshing model catalog...");
        app.open_model_picker();
        return Ok(true);
    }

    if app_mod::commands::handle_usage_command(app, trimmed) {
        return Ok(true);
    }

    if app_mod::commands::handle_agents_command(app, trimmed) {
        return Ok(true);
    }

    if trimmed.starts_with("/subagent-model") {
        let rest = trimmed
            .strip_prefix("/subagent-model")
            .unwrap_or_default()
            .trim();
        if rest.is_empty() || matches!(rest, "show" | "status") {
            let current_model = app
                .remote_provider_model
                .clone()
                .unwrap_or_else(|| app.provider.model());
            let summary = match app.session.subagent_model.as_deref() {
                Some(model) => format!("fixed {}", model),
                None => format!("inherit current ({})", current_model),
            };
            app.push_display_message(DisplayMessage::system(format!(
                            "Subagent model for this session: {}\n\nUse /subagent-model <name> to pin a model, or /subagent-model inherit to use the current model.",
                            summary
                        )));
            return Ok(true);
        }
        if matches!(rest, "inherit" | "reset" | "clear") {
            let current_model = app
                .remote_provider_model
                .clone()
                .unwrap_or_else(|| app.provider.model());
            remote.set_subagent_model(None).await?;
            app.session.subagent_model = None;
            app.push_display_message(DisplayMessage::system(format!(
                "Subagent model reset to inherit the current model ({}).",
                current_model
            )));
            app.set_status_notice("Subagent model: inherit");
            return Ok(true);
        }
        remote.set_subagent_model(Some(rest.to_string())).await?;
        app.session.subagent_model = Some(rest.to_string());
        app.push_display_message(DisplayMessage::system(format!(
            "Subagent model pinned to {} for this session.",
            rest
        )));
        app.set_status_notice(format!("Subagent model → {}", rest));
        return Ok(true);
    }

    if trimmed.starts_with("/subagent") {
        let rest = trimmed.strip_prefix("/subagent").unwrap_or_default().trim();
        if rest.is_empty() {
            app.push_display_message(DisplayMessage::error(
                            "Usage: /subagent [--type <kind>] [--model <name>] [--continue <session_id>] <prompt>",
                        ));
            return Ok(true);
        }
        match app_mod::commands::parse_manual_subagent_spec(rest) {
            Ok(spec) => {
                remote
                    .run_subagent(spec.prompt, spec.subagent_type, spec.model, spec.session_id)
                    .await?;
                app.subagent_status = Some("starting subagent".to_string());
                app.set_status_notice("Running subagent");
            }
            Err(error) => {
                app.push_display_message(DisplayMessage::error(format!(
                                "{}\nUsage: /subagent [--type <kind>] [--model <name>] [--continue <session_id>] <prompt>",
                                error
                            )));
            }
        }
        return Ok(true);
    }

    // `/model <name>` and its `/set model <name>` alias are the same
    // request and must reach the server through the same path.
    //
    // The alias used to fall through this chain into
    // `dispatch_local_command` -> `handle_model_command`, which calls
    // `app.provider.set_model(...)`. In remote mode `app.provider` is
    // `InertRuntimeProvider`, which deliberately implements no live
    // provider surface, so that call hit the `Provider` trait default
    // and every remote client saw "This provider does not support
    // model switching" for a model it could switch to fine. The
    // failure was reported for the alias only because the alias was
    // the only one that was never forwarded.
    if let Some(model_name) = trimmed
        .strip_prefix("/model ")
        .or_else(|| trimmed.strip_prefix("/set model "))
        .or_else(|| trimmed.strip_prefix("/set models "))
    {
        let model_name = model_name.trim();
        if model_name.is_empty() {
            app.push_display_message(DisplayMessage::error(
                "Usage: /model <name>  (alias: /set model <name>)",
            ));
            return Ok(true);
        }
        app.upstream_provider = None;
        remote.set_model(model_name).await?;
        app.remote_model_switch_in_flight = true;
        return Ok(true);
    }

    Ok(false)
}
