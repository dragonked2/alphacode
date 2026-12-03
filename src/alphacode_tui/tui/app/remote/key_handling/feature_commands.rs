//! Feature commands for the remote composer.
use super::*;

pub(super) async fn handle(
    app: &mut App,
    remote: &mut RemoteConnection,
    trimmed: &str,
) -> Result<bool> {
    if trimmed == "/effort" {
        let current = app.remote_reasoning_effort.as_deref();
        let label = current
            .map(app_mod::effort_display_label)
            .unwrap_or("default");
        let (provider_name, provider_model) = app.remote_effort_identity();
        let efforts = app_mod::inferred_reasoning_efforts(
            provider_name.as_deref(),
            provider_model.as_deref(),
        );
        if efforts.is_empty() {
            app.push_display_message(DisplayMessage::system(
                "Reasoning effort not available for this provider.".to_string(),
            ));
            return Ok(true);
        }
        let list: Vec<String> = efforts
            .iter()
            .map(|e| {
                if Some(*e) == current {
                    format!("{} <- current", app_mod::effort_display_label(e))
                } else {
                    app_mod::effort_display_label(e).to_string()
                }
            })
            .collect();
        let pending = app
            .remote_requested_reasoning_effort
            .as_ref()
            .map(|(_, effort)| {
                format!(
                    "\nRequested: {} (awaiting server confirmation)",
                    app_mod::effort_display_label(effort)
                )
            })
            .unwrap_or_default();
        app.push_display_message(DisplayMessage::system(format!(
            "Effort: {}{}\nAvailable: {}\nUse /effort <level> or {} to change.",
            label,
            pending,
            list.join(" · "),
            crate::alphacode_tui::tui::keybind::effort_switch_keys_label()
        )));
        return Ok(true);
    }

    if let Some(level) = trimmed.strip_prefix("/effort ") {
        let level = level.trim().to_ascii_lowercase();
        if level.is_empty() {
            app.push_display_message(DisplayMessage::error("Usage: /effort <level>"));
            return Ok(true);
        }
        let request_id = remote.set_reasoning_effort(&level).await?;
        app.note_remote_effort_request(request_id, level.clone());
        app.set_status_notice(format!(
            "Effort: {} (awaiting confirmation)",
            app_mod::effort_display_label(&level)
        ));
        return Ok(true);
    }

    if matches!(trimmed, "/fast default" | "/fast default status") {
        let default_tier = crate::config::Config::load().provider.openai_service_tier;
        let default_enabled = default_tier.as_deref() == Some("priority");
        let default_label = default_tier
            .as_deref()
            .map(app_mod::service_tier_display_label)
            .unwrap_or("Standard");
        app.push_display_message(DisplayMessage::system(app_mod::fast_mode_default_message(
            default_enabled,
            default_label,
        )));
        return Ok(true);
    }

    if let Some(mode) = trimmed.strip_prefix("/fast default ") {
        let mode = mode.trim().to_ascii_lowercase();
        match mode.as_str() {
            "on" => {
                app_mod::auth::save_openai_fast_setting_local(app, true);
                remote.set_service_tier("priority").await?;
            }
            "off" => {
                app_mod::auth::save_openai_fast_setting_local(app, false);
                remote.set_service_tier("off").await?;
            }
            "status" => {
                let default_tier = crate::config::Config::load().provider.openai_service_tier;
                let default_enabled = default_tier.as_deref() == Some("priority");
                let default_label = default_tier
                    .as_deref()
                    .map(app_mod::service_tier_display_label)
                    .unwrap_or("Standard");
                app.push_display_message(DisplayMessage::system(
                    app_mod::fast_mode_default_message(default_enabled, default_label),
                ));
            }
            _ => {
                app.push_display_message(DisplayMessage::error(
                    "Usage: /fast default [on|off|status]",
                ));
            }
        }
        return Ok(true);
    }

    if matches!(trimmed, "/fast" | "/fast status") {
        let current = app.remote_service_tier.as_deref();
        let enabled = current == Some("priority");
        let current_label = current
            .map(app_mod::service_tier_display_label)
            .unwrap_or("Standard");
        let default_tier = crate::config::Config::load().provider.openai_service_tier;
        let default_enabled = default_tier.as_deref() == Some("priority");
        let default_label = default_tier
            .as_deref()
            .map(app_mod::service_tier_display_label)
            .unwrap_or("Standard");
        app.push_display_message(DisplayMessage::system(app_mod::fast_mode_overview_message(
            enabled,
            current_label,
            default_enabled,
            default_label,
        )));
        return Ok(true);
    }

    if let Some(mode) = trimmed.strip_prefix("/fast ") {
        let mode = mode.trim().to_ascii_lowercase();
        let service_tier = match mode.as_str() {
            "on" => "priority",
            "off" => "off",
            "status" => {
                let current = app.remote_service_tier.as_deref();
                let enabled = current == Some("priority");
                let current_label = current
                    .map(app_mod::service_tier_display_label)
                    .unwrap_or("Standard");
                let default_tier = crate::config::Config::load().provider.openai_service_tier;
                let default_enabled = default_tier.as_deref() == Some("priority");
                let default_label = default_tier
                    .as_deref()
                    .map(app_mod::service_tier_display_label)
                    .unwrap_or("Standard");
                app.push_display_message(DisplayMessage::system(
                    app_mod::fast_mode_overview_message(
                        enabled,
                        current_label,
                        default_enabled,
                        default_label,
                    ),
                ));
                return Ok(true);
            }
            _ => {
                app.push_display_message(DisplayMessage::error(
                    "Usage: /fast [on|off|status|default ...]",
                ));
                return Ok(true);
            }
        };
        remote.set_service_tier(service_tier).await?;
        return Ok(true);
    }

    if trimmed == "/transport" {
        let current = app.remote_transport.as_deref().unwrap_or("unknown");
        let transports = ["auto", "https", "websocket"];
        let list: Vec<String> = transports
            .iter()
            .map(|t| {
                if Some(*t) == app.remote_transport.as_deref() {
                    format!("{} <- current", t)
                } else {
                    t.to_string()
                }
            })
            .collect();
        app.push_display_message(DisplayMessage::system(format!(
            "Transport: {}\nAvailable: {}\nUse /transport <mode> to change.",
            current,
            list.join(" · ")
        )));
        return Ok(true);
    }

    if let Some(mode) = trimmed.strip_prefix("/transport ") {
        let mode = mode.trim();
        if mode.is_empty() {
            app.push_display_message(DisplayMessage::error("Usage: /transport <mode>"));
            return Ok(true);
        }
        remote.set_transport(mode).await?;
        return Ok(true);
    }

    if crate::alphacode_tui::tui::app::auth::handle_account_command_remote(app, trimmed, remote)
        .await?
    {
        return Ok(true);
    }

    if trimmed == "/autoreview" || trimmed == "/autoreview status" {
        app.push_display_message(DisplayMessage::system(
            app_mod::commands::autoreview_status_message(app),
        ));
        return Ok(true);
    }

    if trimmed == "/autojudge" || trimmed == "/autojudge status" {
        app.push_display_message(DisplayMessage::system(
            app_mod::commands::autojudge_status_message(app),
        ));
        return Ok(true);
    }

    if trimmed == "/autoreview on" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Autoreview, true)
            .await?;
        app.set_autoreview_feature_enabled(true);
        app.set_status_notice("Autoreview: ON");
        app.push_display_message(DisplayMessage::system(
            "Autoreview enabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/autoreview off" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Autoreview, false)
            .await?;
        app.set_autoreview_feature_enabled(false);
        app.set_status_notice("Autoreview: OFF");
        app.push_display_message(DisplayMessage::system(
            "Autoreview disabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/autoreview now" {
        let parent_session_id = app_mod::commands::current_feedback_target_session_id(app);
        app_mod::commands::queue_review_spawn_remote(
            app,
            "Autoreview",
            parent_session_id.clone(),
            app_mod::commands::build_autoreview_startup_message(&parent_session_id),
            crate::config::config().autoreview.model.clone(),
            None,
        );
        if app.is_processing {
            app.set_status_notice("Autoreview queued");
        } else {
            app.pending_split_request = false;
            begin_remote_split_launch(app, "Autoreview");
            if let Err(error) = remote.split().await {
                finish_remote_split_launch(app);
                app.pending_split_startup_message = None;
                app.pending_split_parent_session_id = None;
                app.pending_split_prompt = None;
                app.pending_split_model_override = None;
                app.pending_split_provider_key_override = None;
                app.pending_split_label = None;
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to launch autoreview session: {}",
                    error
                )));
                app.set_status_notice("Autoreview launch failed");
            }
        }
        return Ok(true);
    }

    if trimmed == "/autojudge on" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Autojudge, true)
            .await?;
        app.set_autojudge_feature_enabled(true);
        app.set_status_notice("Autojudge: ON");
        app.push_display_message(DisplayMessage::system(
            "Autojudge enabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/autojudge off" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Autojudge, false)
            .await?;
        app.set_autojudge_feature_enabled(false);
        app.set_status_notice("Autojudge: OFF");
        app.push_display_message(DisplayMessage::system(
            "Autojudge disabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/autojudge now" {
        let parent_session_id = app_mod::commands::current_feedback_target_session_id(app);
        app_mod::commands::queue_review_spawn_remote(
            app,
            "Autojudge",
            parent_session_id.clone(),
            app_mod::commands::build_autojudge_startup_message(&parent_session_id),
            crate::config::config().autojudge.model.clone(),
            None,
        );
        if app.is_processing {
            app.set_status_notice("Autojudge queued");
        } else {
            app.pending_split_request = false;
            begin_remote_split_launch(app, "Autojudge");
            if let Err(error) = remote.split().await {
                finish_remote_split_launch(app);
                app.pending_split_startup_message = None;
                app.pending_split_parent_session_id = None;
                app.pending_split_prompt = None;
                app.pending_split_model_override = None;
                app.pending_split_provider_key_override = None;
                app.pending_split_label = None;
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to launch autojudge session: {}",
                    error
                )));
                app.set_status_notice("Autojudge launch failed");
            }
        }
        return Ok(true);
    }

    if trimmed == "/review" {
        let (model_override, provider_key_override) =
            app_mod::commands::preferred_one_shot_review_override()
                .map(|(model, provider_key)| (Some(model), Some(provider_key)))
                .unwrap_or_else(|| (crate::config::config().autoreview.model.clone(), None));
        let parent_session_id = app_mod::commands::current_feedback_target_session_id(app);
        app_mod::commands::queue_review_spawn_remote(
            app,
            "Review",
            parent_session_id.clone(),
            app_mod::commands::build_review_startup_message(&parent_session_id),
            model_override,
            provider_key_override,
        );
        if app.is_processing {
            app.set_status_notice("Review queued");
        } else {
            app.pending_split_request = false;
            begin_remote_split_launch(app, "Review");
            if let Err(error) = remote.split().await {
                finish_remote_split_launch(app);
                app.pending_split_startup_message = None;
                app.pending_split_parent_session_id = None;
                app.pending_split_prompt = None;
                app.pending_split_model_override = None;
                app.pending_split_provider_key_override = None;
                app.pending_split_label = None;
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to launch review session: {}",
                    error
                )));
                app.set_status_notice("Review launch failed");
            }
        }
        return Ok(true);
    }

    if trimmed == "/judge" {
        let (model_override, provider_key_override) =
            app_mod::commands::preferred_one_shot_review_override()
                .map(|(model, provider_key)| (Some(model), Some(provider_key)))
                .unwrap_or_else(|| (crate::config::config().autojudge.model.clone(), None));
        let parent_session_id = app_mod::commands::current_feedback_target_session_id(app);
        app_mod::commands::queue_review_spawn_remote(
            app,
            "Judge",
            parent_session_id.clone(),
            app_mod::commands::build_judge_startup_message(&parent_session_id),
            model_override,
            provider_key_override,
        );
        if app.is_processing {
            app.set_status_notice("Judge queued");
        } else {
            app.pending_split_request = false;
            begin_remote_split_launch(app, "Judge");
            if let Err(error) = remote.split().await {
                finish_remote_split_launch(app);
                app.pending_split_startup_message = None;
                app.pending_split_parent_session_id = None;
                app.pending_split_prompt = None;
                app.pending_split_model_override = None;
                app.pending_split_provider_key_override = None;
                app.pending_split_label = None;
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to launch judge session: {}",
                    error
                )));
                app.set_status_notice("Judge launch failed");
            }
        }
        return Ok(true);
    }

    if trimmed.starts_with("/autoreview ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /autoreview [on|off|status|now]".to_string(),
        ));
        return Ok(true);
    }

    if trimmed.starts_with("/autojudge ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /autojudge [on|off|status|now]".to_string(),
        ));
        return Ok(true);
    }

    if trimmed.starts_with("/review ") {
        app.push_display_message(DisplayMessage::error("Usage: /review".to_string()));
        return Ok(true);
    }

    if trimmed.starts_with("/judge ") {
        app.push_display_message(DisplayMessage::error("Usage: /judge".to_string()));
        return Ok(true);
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
        return Ok(true);
    }

    if trimmed == "/memory" {
        let new_state = !app.memory_enabled;
        remote
            .set_feature(crate::protocol::FeatureToggle::Memory, new_state)
            .await?;
        app.set_memory_feature_enabled(new_state);
        let label = if new_state { "ON" } else { "OFF" };
        app.set_status_notice(format!("Memory: {}", label));
        app.push_display_message(DisplayMessage::system(format!(
            "Memory feature {} for this session.",
            if new_state { "enabled" } else { "disabled" }
        )));
        return Ok(true);
    }

    if trimmed == "/memory on" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Memory, true)
            .await?;
        app.set_memory_feature_enabled(true);
        app.set_status_notice("Memory: ON");
        app.push_display_message(DisplayMessage::system(
            "Memory feature enabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/memory off" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Memory, false)
            .await?;
        app.set_memory_feature_enabled(false);
        app.set_status_notice("Memory: OFF");
        app.push_display_message(DisplayMessage::system(
            "Memory feature disabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed.starts_with("/memory ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /memory [on|off|status]".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/clear" {
        remote.clear().await?;
        app.clear_provider_messages();
        app.clear_display_messages();
        app.queued_messages.clear();
        app.pasted_contents.clear();
        app.pending_images.clear();
        app.remote_side_pane_images.clear();
        app.invalidate_side_pane_images_signature();
        app.clear_streaming_render_state();
        app.clear_live_usage_state();
        // Full transcript discard: diagrams and side panel pages
        // are both orphaned (same rationale as
        // reset_current_session; side panel is #605).
        crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
        super::super::super::commands_review::clear_side_panel_for_new_session(app);
        app.is_processing = false;
        app.status = ProcessingStatus::Idle;
        app.set_status_notice("Session cleared");
        return Ok(true);
    }

    if trimmed == "/fork" || trimmed == "/split" {
        app.push_display_message(DisplayMessage::system("Forking session...".to_string()));
        remote.split().await?;
        return Ok(true);
    }

    if trimmed == "/btw" || trimmed.starts_with("/btw ") || trimmed.starts_with("/fork ") {
        let prompt = trimmed
            .strip_prefix("/btw")
            .or_else(|| trimmed.strip_prefix("/fork"))
            .unwrap_or_default()
            .trim();
        if prompt.is_empty() {
            app.push_display_message(DisplayMessage::error("Usage: /btw <question>".to_string()));
            return Ok(true);
        }
        let prepared = input::PreparedInput {
            raw_input: prompt.to_string(),
            expanded: prompt.to_string(),
            images: vec![],
            pastes: input::PasteBuffer::default(),
        };
        route_prepared_input_to_new_remote_session(app, remote, prepared).await?;
        return Ok(true);
    }

    if trimmed == "/observe"
        || trimmed == "/observe on"
        || trimmed == "/observe off"
        || trimmed == "/observe status"
        || trimmed == "/todo"
        || trimmed == "/todos"
        || trimmed == "/todos card"
        || trimmed == "/todos panel"
        || trimmed == "/todos on"
        || trimmed == "/todos off"
        || trimmed == "/todos status"
        || trimmed == "/splitview"
        || trimmed == "/splitview on"
        || trimmed == "/splitview off"
        || trimmed == "/splitview status"
        || trimmed == "/split-view"
        || trimmed == "/split-view on"
        || trimmed == "/split-view off"
        || trimmed == "/split-view status"
    {
        let _ = app_mod::commands::handle_session_command(app, trimmed);
        return Ok(true);
    }

    if app_mod::commands::handle_test_command(app, trimmed) {
        return Ok(true);
    }

    if app_mod::commands::handle_disabled_mission_command(app, trimmed) {
        return Ok(true);
    }

    if app_mod::commands::handle_goals_command(app, trimmed) {
        return Ok(true);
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
        return Ok(true);
    }

    if trimmed == "/swarm on" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Swarm, true)
            .await?;
        app.set_swarm_feature_enabled(true);
        app.set_status_notice("Swarm: ON");
        app.push_display_message(DisplayMessage::system(
            "Swarm feature enabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed == "/swarm off" {
        remote
            .set_feature(crate::protocol::FeatureToggle::Swarm, false)
            .await?;
        app.set_swarm_feature_enabled(false);
        app.set_status_notice("Swarm: OFF");
        app.push_display_message(DisplayMessage::system(
            "Swarm feature disabled for this session.".to_string(),
        ));
        return Ok(true);
    }

    if trimmed.starts_with("/swarm ") {
        app.push_display_message(DisplayMessage::error(
            "Usage: /swarm [on|off|status]".to_string(),
        ));
        return Ok(true);
    }

    Ok(false)
}
