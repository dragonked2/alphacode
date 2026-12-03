//! Model selection.
use super::*;

pub(in crate::alphacode_tui::tui::app) fn handle_model_command(
    app: &mut App,
    trimmed: &str,
) -> bool {
    if is_refresh_model_list_command(trimmed) {
        let session_id = app
            .active_client_session_id()
            .unwrap_or(app.session.id.as_str())
            .to_string();
        crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
            crate::bus::UiActivity::catalog(
                Some(session_id.clone()),
                crate::message::format_model_refresh_progress_markdown(
                    "Starting provider model catalog refresh",
                    Some(5),
                ),
                Some("Refreshing model list..."),
            ),
        ));
        app.set_status_notice("Refreshing model list...");
        let provider = app.provider.clone();

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let result =
                    refresh_model_catalog_with_progress(provider, session_id.clone()).await;
                crate::bus::Bus::global().publish(crate::bus::BusEvent::ModelRefreshCompleted(
                    crate::bus::ModelRefreshCompleted { session_id, result },
                ));
            });
        } else {
            std::thread::spawn(move || {
                let result = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(refresh_model_catalog_with_progress(
                        provider,
                        session_id.clone(),
                    )),
                    Err(error) => Err(error.to_string()),
                };
                crate::bus::Bus::global().publish(crate::bus::BusEvent::ModelRefreshCompleted(
                    crate::bus::ModelRefreshCompleted { session_id, result },
                ));
            });
        }
        return true;
    }

    if trimmed == "/model" || trimmed == "/models" {
        app.record_keybinding_slow(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::ModelSwitch,
        );
        app.open_model_picker();
        return true;
    }

    // /set model is an alias for /model
    if trimmed == "/set model" || trimmed == "/set models" {
        app.record_keybinding_slow(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::ModelSwitch,
        );
        app.open_model_picker();
        return true;
    }

    if let Some(model_name) = trimmed
        .strip_prefix("/set model ")
        .or_else(|| trimmed.strip_prefix("/model "))
    {
        app.record_keybinding_slow(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::ModelSwitch,
        );
        let model_name = model_name.trim();

        // `/set model <name>` and `/model <name>` are the same request, so they
        // must fail (or succeed) for the same reason.
        //
        // `set_model_with_auth_refresh`, not the bare trait method: a provider
        // whose credential was just written to disk fails the first `set_model`
        // and succeeds on the retry, which is what `Agent::set_model` and the
        // startup path already do. Calling the trait method directly here is why
        // a switch right after `/login` could fail with stale credentials.
        //
        // The failure is classified *after* the call rather than guarded before
        // it. A "does this provider support switching" capability flag needs
        // every provider implementation to opt in, and any one that forgets is
        // silently blocked from a command that would have worked — a worse
        // failure than the one being fixed. Matching the sentinel error text
        // has no such maintenance hazard.
        match crate::provider::set_model_with_auth_refresh(app.provider.as_ref(), model_name) {
            Ok(()) => {
                let active_model = app.finalize_model_switch(model_name);
                let auth_suffix = app
                    .provider
                    .active_auth_method_label()
                    .map(|method| format!(" (via {})", method))
                    .unwrap_or_default();
                let pretty_active =
                    crate::alphacode_provider_metadata::internal_model_display_name(&active_model)
                        .unwrap_or(&active_model)
                        .to_string();
                app.push_display_message(DisplayMessage {
                    role: "system".to_string(),
                    content: format!("✓ Switched to model: {}{}", pretty_active, auth_suffix),
                    tool_calls: vec![],
                    duration_secs: None,
                    title: None,
                    tool_data: None,
                });
                app.set_status_notice(format!("Model → {}", pretty_active));
            }
            Err(e) => {
                let error_text = e.to_string();
                // A remote or replay session holds an inert runtime with no
                // provider at all, so the trait default rejects every model.
                // Reporting that as a provider failure blames the wrong thing
                // and then recommends `/model`, which is the other name of the
                // command that just failed.
                if error_text.contains(crate::alphacode_provider_core::MODEL_SWITCH_UNSUPPORTED) {
                    app.push_display_message(DisplayMessage::error(
                        model_switch_unavailable_message(model_name, app, &error_text),
                    ));
                    app.set_status_notice("Model switch unavailable");
                    return true;
                }
                let mut msg = model_switch_failure_message(&error_text, app.is_remote);
                // Hint about TokenRouter/OpenRouter for models with '/' (e.g. qwen/qwen3.8-max-free)
                // but not for the current provider's own virtual model IDs (a
                // nameless routing alias is fine even though it also has '/').
                let is_current_provider_model = app
                    .provider
                    .available_models_display()
                    .iter()
                    .any(|m| m == model_name);
                if model_name.contains('/') && !is_current_provider_model {
                    msg = format!(
                        "{}\n\n💡 Models with '/' (like '{}') use the 'provider/model' format.\n \
   Try TokenRouter (free tier): `alphacode --provider tokenrouter --model {}`\n \
   Or OpenRouter: `alphacode --provider openrouter --model {}`",
                        msg, model_name, model_name, model_name
                    );
                }
                app.push_display_message(DisplayMessage::error(msg));
                app.set_status_notice("Model switch failed");
            }
        }
        return true;
    }

    if trimmed == "/effort" {
        app.record_keybinding_slow(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::EffortCycle,
        );
        let (current, efforts) = if app.is_remote {
            let (provider, model) = app.remote_effort_identity();
            (
                app.remote_reasoning_effort.clone(),
                inferred_reasoning_efforts(provider.as_deref(), model.as_deref()),
            )
        } else {
            (
                app.provider.reasoning_effort(),
                app.provider.available_efforts(),
            )
        };
        if efforts.is_empty() {
            app.push_display_message(DisplayMessage::system(
                "Reasoning effort not available for this provider.".to_string(),
            ));
        } else {
            let current_label = current
                .as_deref()
                .map(effort_display_label)
                .unwrap_or("default");
            let list: Vec<String> = efforts
                .iter()
                .map(|e| {
                    if Some(e.to_string()) == current {
                        format!("{} <- current", effort_display_label(e))
                    } else {
                        effort_display_label(e).to_string()
                    }
                })
                .collect();
            app.push_display_message(DisplayMessage::system(format!(
                "Effort: {}\nAvailable: {}\nUse /effort <level> or {} to change.",
                current_label,
                list.join(" · "),
                crate::alphacode_tui::tui::keybind::effort_switch_keys_label()
            )));
        }
        return true;
    }

    if let Some(level) = trimmed.strip_prefix("/effort ") {
        if app.is_remote {
            app.push_display_message(DisplayMessage::error(
                "Connect to the server to change effort.",
            ));
            return true;
        }
        app.record_keybinding_slow(
            crate::alphacode_tui::tui::app::shortcut_hints::LearnableAction::EffortCycle,
        );
        let level = level.trim();
        match app.provider.set_reasoning_effort(level) {
            Ok(()) => {
                app.persist_local_reasoning_effort();
                let new_effort = app.provider.reasoning_effort();
                let label = new_effort
                    .as_deref()
                    .map(effort_display_label)
                    .unwrap_or("default");
                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Reasoning effort → {}",
                    label
                )));
                let efforts = app.provider.available_efforts();
                let idx = new_effort
                    .as_ref()
                    .and_then(|e| efforts.iter().position(|x| *x == e.as_str()))
                    .unwrap_or(0);
                let bar = effort_bar(idx, efforts.len());
                app.set_status_notice(format!("Effort: {} {}", label, bar));
            }
            Err(e) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set effort: {}",
                    e
                )));
            }
        }
        return true;
    }

    if matches!(trimmed, "/fast default" | "/fast default status") {
        let default_tier = crate::config::Config::load().provider.openai_service_tier;
        let default_enabled = default_tier.as_deref() == Some("priority");
        let default_label = default_tier
            .as_deref()
            .map(service_tier_display_label)
            .unwrap_or("Standard");
        app.push_display_message(DisplayMessage::system(fast_mode_default_message(
            default_enabled,
            default_label,
        )));
        return true;
    }

    if let Some(mode) = trimmed.strip_prefix("/fast default ") {
        let mode = mode.trim().to_ascii_lowercase();
        match mode.as_str() {
            "on" => super::super::auth::save_openai_fast_setting_local(app, true),
            "off" => super::super::auth::save_openai_fast_setting_local(app, false),
            "status" => {
                let default_tier = crate::config::Config::load().provider.openai_service_tier;
                let default_enabled = default_tier.as_deref() == Some("priority");
                let default_label = default_tier
                    .as_deref()
                    .map(service_tier_display_label)
                    .unwrap_or("Standard");
                app.push_display_message(DisplayMessage::system(fast_mode_default_message(
                    default_enabled,
                    default_label,
                )));
            }
            _ => {
                app.push_display_message(DisplayMessage::error(
                    "Usage: /fast default [on|off|status]".to_string(),
                ));
            }
        }
        return true;
    }

    if matches!(trimmed, "/fast" | "/fast status") {
        let current = app.provider.service_tier();
        let status = if current.as_deref() == Some("priority") {
            "on"
        } else {
            "off"
        };
        let current_label = current
            .as_deref()
            .map(service_tier_display_label)
            .unwrap_or("Standard");
        let default_tier = crate::config::Config::load().provider.openai_service_tier;
        let default_enabled = default_tier.as_deref() == Some("priority");
        let default_label = default_tier
            .as_deref()
            .map(service_tier_display_label)
            .unwrap_or("Standard");
        app.push_display_message(DisplayMessage::system(fast_mode_overview_message(
            status == "on",
            current_label,
            default_enabled,
            default_label,
        )));
        return true;
    }

    if let Some(mode) = trimmed.strip_prefix("/fast ") {
        let mode = mode.trim().to_ascii_lowercase();
        let target = match mode.as_str() {
            "on" => "priority",
            "off" => "off",
            "status" => {
                let current = app.provider.service_tier();
                let enabled = current.as_deref() == Some("priority");
                let current_label = current
                    .as_deref()
                    .map(service_tier_display_label)
                    .unwrap_or("Standard");
                let default_tier = crate::config::Config::load().provider.openai_service_tier;
                let default_enabled = default_tier.as_deref() == Some("priority");
                let default_label = default_tier
                    .as_deref()
                    .map(service_tier_display_label)
                    .unwrap_or("Standard");
                app.push_display_message(DisplayMessage::system(fast_mode_overview_message(
                    enabled,
                    current_label,
                    default_enabled,
                    default_label,
                )));
                return true;
            }
            _ => {
                app.push_display_message(DisplayMessage::error(
                    "Usage: /fast [on|off|status|default ...]".to_string(),
                ));
                return true;
            }
        };

        match app.provider.set_service_tier(target) {
            Ok(()) => {
                let current = app.provider.service_tier();
                let enabled = current.as_deref() == Some("priority");
                let label = current
                    .as_deref()
                    .map(service_tier_display_label)
                    .unwrap_or("Standard");
                let applies_next_request = app.is_processing;
                app.push_display_message(DisplayMessage::system(fast_mode_success_message(
                    enabled,
                    label,
                    applies_next_request,
                )));
                app.set_status_notice(fast_mode_status_notice(enabled, applies_next_request));
            }
            Err(e) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set fast mode: {}",
                    e
                )));
            }
        }
        return true;
    }

    if trimmed == "/transport" {
        let current = app.provider.transport();
        let transports = app.provider.available_transports();
        if transports.is_empty() {
            app.push_display_message(DisplayMessage::system(
                "Transport switching is not available for this provider.".to_string(),
            ));
        } else {
            let current_label = current.as_deref().unwrap_or("unknown");
            let list: Vec<String> = transports
                .iter()
                .map(|t| {
                    if Some(*t) == current.as_deref() {
                        format!("{} <- current", t)
                    } else {
                        t.to_string()
                    }
                })
                .collect();
            app.push_display_message(DisplayMessage::system(format!(
                "Transport: {}\nAvailable: {}\nUse /transport <mode> to change.",
                current_label,
                list.join(" · ")
            )));
        }
        return true;
    }

    if let Some(mode) = trimmed.strip_prefix("/transport ") {
        let mode = mode.trim();
        match app.provider.set_transport(mode) {
            Ok(()) => {
                let new_transport = app.provider.transport().unwrap_or_else(|| mode.to_string());
                app.push_display_message(DisplayMessage::system(format!(
                    "✓ Transport → {}",
                    new_transport
                )));
                app.set_status_notice(format!("Transport → {}", new_transport));
            }
            Err(e) => {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to set transport: {}",
                    e
                )));
            }
        }
        return true;
    }

    false
}

pub(super) async fn refresh_model_catalog_with_progress(
    provider: std::sync::Arc<dyn crate::provider::Provider>,
    session_id: String,
) -> Result<crate::provider::ModelCatalogRefreshSummary, String> {
    let started = std::time::Instant::now();
    let refresh = provider.refresh_model_catalog();
    tokio::pin!(refresh);
    let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(2));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            result = &mut refresh => {
                return result.map_err(|error| error.to_string());
            }
            _ = heartbeat.tick() => {
                let elapsed_secs = started.elapsed().as_secs();
                if elapsed_secs > 0 {
                    let percent = (10 + elapsed_secs.saturating_mul(5)).min(95) as u8;
                    crate::bus::Bus::global().publish(crate::bus::BusEvent::UiActivity(
                        crate::bus::UiActivity::catalog(
                            Some(session_id.clone()),
                            crate::message::format_model_refresh_progress_markdown(
                                &format!("Waiting on provider APIs ({elapsed_secs}s elapsed)"),
                                Some(percent),
                            ),
                            Some("Refreshing model list..."),
                        ),
                    ));
                }
            }
        }
    }
}

impl App {
    pub(in crate::alphacode_tui::tui::app) fn handle_model_refresh_completed(
        &mut self,
        completed: crate::bus::ModelRefreshCompleted,
    ) {
        let completion_matches_active =
            self.active_client_session_id() == Some(completed.session_id.as_str());
        let completion_matches_local = completed.session_id == self.session.id;
        if !completion_matches_active && !completion_matches_local {
            return;
        }
        match completed.result {
            Ok(summary) => {
                self.invalidate_model_picker_cache();
                self.upsert_background_task_progress_message(
                    crate::message::format_model_refresh_progress_markdown(
                        "Model list refresh complete",
                        Some(100),
                    ),
                );
                self.push_display_message(DisplayMessage::system(format_model_refresh_summary(
                    &summary,
                )));
                self.set_status_notice(format!(
                    "Model list refreshed: +{} models, +{} routes, ~{} changed",
                    summary.models_added, summary.routes_added, summary.routes_changed
                ));
            }
            Err(error) => {
                self.upsert_background_task_progress_message(
                    crate::message::format_model_refresh_progress_markdown(
                        "Model list refresh failed",
                        None,
                    ),
                );
                self.push_display_message(DisplayMessage::error(format!(
                    "Failed to refresh model list: {}",
                    error
                )));
                self.set_status_notice("Model list refresh failed");
            }
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn is_refresh_model_list_command(trimmed: &str) -> bool {
    trimmed == "/refresh-model-list"
}

pub(in crate::alphacode_tui::tui::app) fn format_model_refresh_summary(
    summary: &crate::provider::ModelCatalogRefreshSummary,
) -> String {
    let mut message = format!(
        "Model List Refresh Complete\n\nModels: {} → {}  (+{} / -{})\nRoutes: {} → {}  (+{} / -{} / ~{})",
        summary.model_count_before,
        summary.model_count_after,
        summary.models_added,
        summary.models_removed,
        summary.route_count_before,
        summary.route_count_after,
        summary.routes_added,
        summary.routes_removed,
        summary.routes_changed,
    );
    append_model_name_diff(&mut message, summary);
    message
}

pub(in crate::alphacode_tui::tui::app) fn append_model_name_diff(
    message: &mut String,
    summary: &crate::provider::ModelCatalogRefreshSummary,
) {
    if !summary.models_added_names.is_empty() {
        message.push_str("\nAdded models: ");
        message.push_str(&format_model_name_list(&summary.models_added_names, 12));
    }
    if !summary.models_removed_names.is_empty() {
        message.push_str("\nRemoved models: ");
        message.push_str(&format_model_name_list(&summary.models_removed_names, 12));
    }
}

pub(in crate::alphacode_tui::tui::app) fn format_model_name_list(
    models: &[String],
    limit: usize,
) -> String {
    let shown = models
        .iter()
        .take(limit)
        .map(|model| model.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if models.len() > limit {
        format!("{} … and {} more", shown, models.len() - limit)
    } else {
        shown
    }
}

pub(in crate::alphacode_tui::tui::app) fn no_models_available_message(is_remote: bool) -> String {
    let mut lines = vec![
        "No models are available right now.".to_string(),
        String::new(),
        "Next steps:".to_string(),
        "  - Run /login to connect or refresh a provider".to_string(),
        "  - Run /account to inspect or switch credentials".to_string(),
        "  - If you just logged in, wait a moment and try /model again".to_string(),
    ];

    if is_remote {
        lines.push(
            "  - If this is a remote session, reconnect if the server model list looks stale"
                .to_string(),
        );
    }

    lines.join("\n")
}

pub(in crate::alphacode_tui::tui::app) fn model_switch_failure_message(
    error: &str,
    is_remote: bool,
) -> String {
    let mut lines = vec![
        format!("Failed to switch model: {}", error),
        String::new(),
        "Next steps:".to_string(),
        "  - Use /model to choose another available route".to_string(),
        "  - Run /login to add or refresh credentials".to_string(),
        "  - Run /account to inspect or switch accounts".to_string(),
    ];

    if is_remote {
        lines.push(
            "  - If this is a remote session and the list looks stale, reconnect and try again"
                .to_string(),
        );
    }

    lines.join("\n")
}

/// Message for a catalog row whose route the session cannot currently use.
///
/// Distinct from [`model_switch_unavailable_message`]: that one covers "this
/// process has no provider at all", while this one covers "a provider is
/// present and reachable but this particular row has no usable route behind it".
/// Keeping them apart stops the two very different failures from sharing text
/// that is wrong for one of them.
pub(in crate::alphacode_tui::tui::app) fn unavailable_model_route_message(
    model: &str,
    provider: &str,
    detail: &str,
    is_remote: bool,
) -> String {
    let reason = if detail.trim().is_empty() {
        "This route is not currently available.".to_string()
    } else {
        format!("This route is not currently available: {}", detail.trim())
    };

    let mut lines = vec![
        format!("Cannot use {} via {} right now.", model, provider),
        String::new(),
        reason,
        String::new(),
        "Next steps:".to_string(),
        "  - Pick another available row in /model".to_string(),
        "  - Run /login to add or refresh credentials".to_string(),
        "  - Run /account to inspect or switch accounts".to_string(),
    ];

    if is_remote {
        lines.push(
            "  - If this is a remote session, wait a moment or reconnect if the catalog looks stale"
                .to_string(),
        );
    }

    lines.join("\n")
}

/// Why a model switch cannot be performed in the current session.
///
/// A remote or replay session holds an inert runtime: the real provider lives
/// in the server process and the local object implements no model surface at
/// all. While the connection is up, `/model` and `/set model` are forwarded to
/// the server before reaching this code; this is the case where they were not.
pub(super) fn model_switch_unavailable_reason(app: &App) -> String {
    if app.is_replay {
        "this is a session replay, so there is no live provider to switch models on".to_string()
    } else if app.is_remote {
        "this client is not connected to a server that owns a provider".to_string()
    } else {
        "this session is not running a provider that can switch models".to_string()
    }
}

/// Message for a model switch that failed because this process has no provider
/// to switch.
///
/// The generic failure message would be actively wrong here: it tells the user
/// to run `/model`, which in this state fails for exactly the same reason, and
/// it blames a provider that is not the cause. The provider's own words are
/// still quoted, so the report does not invent a cause the runtime did not
/// state.
pub(in crate::alphacode_tui::tui::app) fn model_switch_unavailable_message(
    model_name: &str,
    app: &App,
    underlying: &str,
) -> String {
    let mut lines = vec![
        format!(
            "Cannot switch to '{model_name}': {}.",
            model_switch_unavailable_reason(app)
        ),
        format!("  Provider reported: {underlying}"),
        String::new(),
        "Next steps:".to_string(),
    ];
    if app.is_remote {
        lines.push("  - Reconnect to the server, then run the switch again".to_string());
    } else {
        lines.push(
            "  - Start a normal session (not a replay or remote client), then switch again"
                .to_string(),
        );
    }
    lines.push("  - Use /model to open the picker and see what this session can reach".to_string());
    lines.join("\n")
}
