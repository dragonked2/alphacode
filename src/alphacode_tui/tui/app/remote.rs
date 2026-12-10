#![cfg_attr(test, allow(clippy::items_after_test_module))]

use super::{
    App, DisplayMessage, PendingReloadReconnectStatus, ProcessingStatus, RemoteResumeActivity,
    SendAction, ctrl_bracket_fallback_to_esc, input,
    remote_notifications::present_swarm_notification, spawn_in_new_terminal,
};
use crate::alphacode_tui::bus::BusEvent;
use crate::alphacode_tui::message::ToolCall;
use crate::alphacode_tui::protocol::{ServerEvent, TranscriptMode};
use crate::alphacode_tui::tui::backend::{
    RemoteConnection, RemoteDisconnectReason, RemoteEventState, RemoteRead,
};
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::{DefaultTerminal, Terminal, backend::Backend};
use std::time::{Duration, Instant};

mod input_dispatch;
mod key_handling;
mod queue_recovery;
mod reconnect;
mod server_event_handlers;
mod server_events;
mod session_persistence;
mod swarm_plan_core;
mod swarm_status_core;
mod workspace;

use queue_recovery::{
    recover_local_interleave_to_queue, recover_stranded_soft_interrupts,
    recover_undelivered_queued_continuation,
};
// Re-export for sibling modules and tests that access reconnect state and helpers
// through `super::remote::*` without reaching into private submodules directly.
use reconnect::format_disconnect_reason;
#[allow(unused_imports)]
pub(super) use reconnect::{
    ConnectOutcome, PostConnectOutcome, ReloadReconnectHints, RemoteRunState, connect_with_retry,
    finalize_reload_reconnect, handle_post_connect, reconnect_status_message,
    reload_handoff_active, should_allow_reconnect_takeover, should_use_same_session_fast_path,
};
use session_persistence::{
    persist_remote_session_metadata, persist_replay_display_message, persist_swarm_plan_snapshot,
    persist_swarm_status_snapshot,
};
use workspace::{handle_workspace_command, handle_workspace_navigation_key};

// Re-export the remote input dispatch helpers for sibling modules/tests that go
// through the `remote` facade instead of private submodule paths.
#[allow(unused_imports)]
pub(super) use input_dispatch::{
    apply_remote_transcript_event, apply_transcript_event, begin_remote_send,
    begin_remote_split_launch, finish_remote_split_launch, history_matches_pending_startup_prompt,
    restore_prepared_remote_input, route_prepared_input_to_new_remote_session,
    stage_turn_for_remote_tick_loop, submit_prepared_remote_input, submit_remote_slash_input,
};
pub(super) use key_handling::{
    handle_remote_char_input, handle_remote_key, handle_remote_key_event, send_interleave_now,
};
pub(super) use server_events::handle_server_event;

const CONNECTION_MESSAGE_TITLE: &str = "Connection";
const RELOAD_MARKER_MAX_AGE: Duration = Duration::from_secs(30);
pub(super) enum RemoteEventOutcome {
    Continue,
    Reconnect,
    Quit,
}

pub(super) async fn handle_tick(app: &mut App, remote: &mut RemoteConnection) -> bool {
    crate::alphacode_tui::tui::ui::set_frame_input_attribution(
        crate::alphacode_tui::tui::ui::FrameInputAttribution {
            event: Some("tick".to_string()),
            scroll_delta: None,
            model_picker_open: app
                .inline_interactive_state
                .as_ref()
                .is_some_and(|state| state.kind == crate::alphacode_tui::tui::PickerKind::Model),
        },
    );
    let mut needs_redraw = crate::alphacode_tui::tui::periodic_redraw_required(app);
    needs_redraw |= super::commands_copy::poll_session_copy(app);
    needs_redraw |= super::commands_add::poll_add(app);
    needs_redraw |= app.flush_pending_resize_redraw();
    app.maybe_capture_runtime_memory_heartbeat();
    app.maybe_release_idle_heap();
    // Surface the cold-cache transcript warning the moment the TTL expires
    // while idle, not only when the next request starts.
    needs_redraw |= app.maybe_push_idle_cold_cache_warning();
    needs_redraw |= app.progress_copy_selection_edge_autoscroll();
    app.progress_mouse_scroll_animation();
    needs_redraw |= app.update_chat_overscroll();
    needs_redraw |= app.update_pinned_images_auto_hide();
    // Dissolve stale (off-screen) reasoning traces with zero visible motion.
    needs_redraw |= app.gc_offscreen_reasoning_traces();
    needs_redraw |= dispatch_compacted_history_load(app, remote).await;
    // Adopt the resolved scroll position once a frame containing newly loaded
    // older history has rendered, so manual scrolling resumes seamlessly.
    needs_redraw |= app.reconcile_history_anchor();
    // Reveal buffered streaming text at the smooth paced rate on each tick, the
    // same as the local turn loop. When Done arrived with a backlog, leave one
    // rendered live frame after the final reveal before committing the turn.
    let stream_backlog_was_empty = app.stream_buffer.is_empty();
    let ops = app.stream_buffer.flush_smooth_frame();
    if app.apply_stream_ops(ops) {
        needs_redraw = true;
    }
    if stop_remote_repetition_if_needed(app, remote).await {
        needs_redraw = true;
    }
    if stream_backlog_was_empty
        && app.stream_buffer.is_empty()
        && let Some(id) = app.deferred_stream_done_id.take()
    {
        needs_redraw |= app.handle_server_event(crate::protocol::ServerEvent::Done { id }, remote);
    }

    needs_redraw |= app.refresh_todos_view_if_needed();
    needs_redraw |= app.refresh_todo_card_if_needed();
    needs_redraw |= app.refresh_pinned_todos_if_needed();
    needs_redraw |= app.refresh_side_panel_linked_content_if_due();
    needs_redraw |= app.poll_model_picker_load();
    if let Some(picker) = app.inline_interactive_state.as_mut() {
        let before = (
            picker.filter.clone(),
            picker.last_scored_filter.clone(),
            picker.filtered.len(),
        );
        super::inline_interactive::refresh_inline_interactive_filter_if_due(picker);
        if picker.last_scored_filter != before.1 || picker.filtered.len() != before.2 {
            needs_redraw = true;
        }
    }
    needs_redraw |= app.poll_session_picker_load();
    needs_redraw |= app.poll_session_picker_presence();
    needs_redraw |= app.onboarding_tick();
    needs_redraw |= app.refresh_keybindings_if_config_reloaded();

    let _ = check_debug_command(app, remote).await;

    if !app.is_processing {
        if let Some(request) = app.take_pending_catchup_resume() {
            match remote.resume_session(&request.target_session_id).await {
                Ok(()) => {
                    let label = crate::id::extract_session_name(&request.target_session_id)
                        .map(|name| name.to_string())
                        .unwrap_or_else(|| request.target_session_id.clone());
                    let show_brief = request.show_brief;
                    app.begin_in_flight_catchup_resume(request);
                    app.set_status_notice(if show_brief {
                        format!("Catch Up → {}", label)
                    } else {
                        format!("Back → {}", label)
                    });
                    return true;
                }
                Err(err) => {
                    app.clear_in_flight_catchup_resume();
                    app.push_display_message(DisplayMessage::error(format!(
                        "Failed to switch Catch Up session: {}",
                        err
                    )));
                    needs_redraw = true;
                }
            }
        }

        if let Some(target_session) = app.workspace_client.take_pending_resume_session() {
            match remote.resume_session(&target_session).await {
                Ok(()) => {
                    let label = crate::id::extract_session_name(&target_session)
                        .map(|name| name.to_string())
                        .unwrap_or(target_session);
                    app.set_status_notice(format!("Workspace → {}", label));
                    return true;
                }
                Err(err) => {
                    app.push_display_message(DisplayMessage::error(format!(
                        "Failed to switch workspace session: {}",
                        err
                    )));
                    needs_redraw = true;
                }
            }
        }
    }

    if app.pending_queued_dispatch {
        return needs_redraw;
    }

    if !app.is_processing && !app.queued_messages.is_empty() {
        let queued_messages = std::mem::take(&mut app.queued_messages);
        let hidden_reminders = std::mem::take(&mut app.hidden_queued_system_messages);
        let (messages, reminder, display_system_messages) =
            super::helpers::partition_queued_messages(queued_messages, hidden_reminders);
        let combined = messages.join("\n\n");
        let auto_retry = reminder.is_some() && messages.is_empty();
        crate::logging::info(&format!(
            "Sending queued continuation message ({} chars)",
            combined.len()
        ));
        for msg in display_system_messages {
            app.push_display_message(DisplayMessage::system(msg));
        }
        for msg in &messages {
            app.push_display_message(DisplayMessage::user(msg.clone()));
        }
        if begin_remote_send(
            app,
            remote,
            combined.clone(),
            vec![],
            true,
            reminder.clone(),
            auto_retry,
            0,
        )
        .await
        .is_err()
        {
            // The send never reached the server (e.g. the socket died under a
            // reload handoff). Dropping the dequeued messages here would lose
            // them permanently (issue #391); put them back so the queue
            // re-dispatches after reconnect.
            crate::logging::error(
                "Failed to send queued continuation message; restoring it to the queue",
            );
            if let Some(reminder) = reminder {
                app.hidden_queued_system_messages.insert(0, reminder);
            }
            if !combined.is_empty() {
                app.queued_messages.insert(0, combined);
            }
        }
        needs_redraw = true;
    }

    if !app.is_processing && !app.hidden_queued_system_messages.is_empty() {
        let reminders = std::mem::take(&mut app.hidden_queued_system_messages);
        let combined = reminders.join("\n\n");
        crate::logging::info(&format!(
            "Sending hidden continuation reminder ({} chars)",
            combined.len()
        ));
        if begin_remote_send(
            app,
            remote,
            String::new(),
            vec![],
            true,
            Some(combined.clone()),
            true,
            0,
        )
        .await
        .is_err()
        {
            crate::logging::error(
                "Failed to send hidden continuation reminder; restoring it to the queue",
            );
            app.hidden_queued_system_messages.insert(0, combined);
        }
        needs_redraw = true;
    }

    detect_and_cancel_stall(app, remote).await;
    needs_redraw |= recover_stuck_remote_history(app, remote).await;
    needs_redraw |= detect_starved_queued_followup(app);
    needs_redraw
}

/// Forward the reasoning-effort variant staged by a model-picker selection
/// (e.g. "gpt-5.5 (high)") to the server right after the model-switch request.
/// In remote mode the picker cannot apply effort to `app.provider` (a local
/// stand-in), so skipping this leaves the server on its configured default
/// effort - typically low - silently downgrading the request (issue #427).
async fn forward_pending_reasoning_effort(app: &mut App, remote: &mut RemoteConnection) {
    let Some(effort) = app.pending_reasoning_effort.take() else {
        return;
    };
    match remote.set_reasoning_effort(&effort).await {
        Ok(request_id) => {
            app.note_remote_effort_request(request_id, effort);
        }
        Err(error) => {
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to request reasoning effort '{}': {}",
                effort, error
            )));
            app.set_status_notice("Effort switch failed");
        }
    }
}

pub(super) async fn handle_terminal_event(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    remote: &mut RemoteConnection,
    event: Option<std::result::Result<Event, std::io::Error>>,
) -> Result<bool> {
    apply_terminal_event(app, terminal, remote, event).await
}

async fn apply_terminal_event(
    app: &mut App,
    _terminal: &mut DefaultTerminal,
    remote: &mut RemoteConnection,
    event: Option<std::result::Result<Event, std::io::Error>>,
) -> Result<bool> {
    let mut needs_redraw = false;
    let mut input_attribution = crate::alphacode_tui::tui::ui::FrameInputAttribution {
        event: None,
        scroll_delta: None,
        model_picker_open: app
            .inline_interactive_state
            .as_ref()
            .is_some_and(|state| state.kind == crate::alphacode_tui::tui::PickerKind::Model),
    };
    match event {
        Some(Ok(Event::FocusGained)) => {
            input_attribution.event = Some("focus_gained".to_string());
            needs_redraw |= app.set_client_focused(true);
            app.note_client_focus(true);
        }
        Some(Ok(Event::FocusLost)) => {
            input_attribution.event = Some("focus_lost".to_string());
            app.set_client_focused(false);
        }
        Some(Ok(Event::Key(key))) => {
            // Releases do not edit the composer or contribute a key-to-paint sample.
            if !super::local::key_event_needs_redraw(key.kind) {
                if matches!(key.code, KeyCode::Modifier(_)) {
                    app.update_copy_badge_key_event(key);
                }
                return Ok(false);
            }
            input_attribution.event = Some(format!("key:{:?}:{:?}", key.code, key.kind));
            input_attribution.scroll_delta = key_scroll_delta(&key);
            app.note_client_interaction();
            app.update_copy_badge_key_event(key);
            handle_remote_key_event(app, key, remote).await?;
            if let Some(selection) = app.pending_route_selection.take() {
                app.pending_model_switch = None;
                match remote.set_route_selection(selection).await {
                    Ok(_) => {
                        app.remote_model_switch_in_flight = true;
                        forward_pending_reasoning_effort(app, remote).await;
                    }
                    Err(error) => {
                        app.pending_reasoning_effort = None;
                        // A fallback-offer resend must not fire without its
                        // route switch; drop it with the failed request.
                        app.pending_fallback_resend = None;
                        app.push_display_message(DisplayMessage::error(format!(
                            "Failed to request model switch: {}",
                            error
                        )));
                        app.set_status_notice("Model switch failed");
                    }
                }
            } else if let Some(spec) = app.pending_model_switch.take() {
                match remote.set_model(&spec).await {
                    Ok(_) => {
                        app.remote_model_switch_in_flight = true;
                        forward_pending_reasoning_effort(app, remote).await;
                    }
                    Err(error) => {
                        app.pending_reasoning_effort = None;
                        app.push_display_message(DisplayMessage::error(format!(
                            "Failed to request model switch: {}",
                            error
                        )));
                        app.set_status_notice("Model switch failed");
                    }
                }
            }
            if let Some(selection) = app.pending_account_picker_action.take() {
                match selection {
                    crate::alphacode_tui::tui::AccountPickerAction::Switch {
                        provider_id,
                        label,
                    } => match provider_id.as_str() {
                        "claude" => {
                            if let Err(e) =
                                crate::alphacode_base::auth::claude::set_active_account(&label)
                            {
                                app.push_display_message(DisplayMessage::error(format!(
                                    "Failed to switch account: {}",
                                    e
                                )));
                            } else {
                                crate::alphacode_base::auth::AuthStatus::invalidate_cache();
                                app.context_limit = app.provider.context_window() as u64;
                                app.context_warning_shown = false;
                                let _ = remote.switch_anthropic_account(&label).await;
                                app.push_display_message(DisplayMessage::system(format!(
                                    "Switched to Anthropic account `{}`.",
                                    label
                                )));
                                app.set_status_notice(format!("Account: switched to {}", label));
                            }
                        }
                        "openai" => {
                            if let Err(e) =
                                crate::alphacode_base::auth::codex::set_active_account(&label)
                            {
                                app.push_display_message(DisplayMessage::error(format!(
                                    "Failed to switch OpenAI account: {}",
                                    e
                                )));
                            } else {
                                crate::alphacode_base::auth::AuthStatus::invalidate_cache();
                                app.context_limit = app.provider.context_window() as u64;
                                app.context_warning_shown = false;
                                let _ = remote.switch_openai_account(&label).await;
                                app.push_display_message(DisplayMessage::system(format!(
                                    "Switched to OpenAI account `{}`.",
                                    label
                                )));
                                app.set_status_notice(format!(
                                    "OpenAI account: switched to {}",
                                    label
                                ));
                            }
                        }
                        _ => app.push_display_message(DisplayMessage::error(format!(
                            "Provider `{}` does not support account switching.",
                            provider_id
                        ))),
                    },
                    crate::alphacode_tui::tui::AccountPickerAction::Add { .. }
                    | crate::alphacode_tui::tui::AccountPickerAction::Replace { .. }
                    | crate::alphacode_tui::tui::AccountPickerAction::OpenCenter { .. } => {}
                }
            }
            needs_redraw = true;
            needs_redraw |= dispatch_compacted_history_load(app, remote).await;
        }
        Some(Ok(Event::Paste(text))) => {
            input_attribution.event = Some(format!("paste:{}", text.len()));
            app.note_client_interaction();
            app.handle_paste(text);
            needs_redraw = true;
        }
        Some(Ok(Event::Mouse(mouse))) => {
            input_attribution.event = Some(format!("mouse:{:?}", mouse.kind));
            input_attribution.scroll_delta = mouse_scroll_delta(&mouse);
            if !matches!(mouse.kind, MouseEventKind::Moved) {
                app.note_client_interaction();
                handle_mouse_event(app, mouse);
                needs_redraw = true;
                needs_redraw |= dispatch_compacted_history_load(app, remote).await;
            }
        }
        Some(Ok(Event::Resize(_, _))) => {
            input_attribution.event = Some("resize".to_string());
            needs_redraw = app.should_redraw_after_resize();
        }
        Some(Err(error)) => {
            input_attribution.event = Some(format!("event_error:{}", error));
        }
        _ => {
            input_attribution.event = Some("none".to_string());
        }
    }
    crate::alphacode_tui::tui::ui::set_frame_input_attribution(input_attribution);
    Ok(needs_redraw)
}

fn key_scroll_delta(key: &KeyEvent) -> Option<i32> {
    match key.code {
        KeyCode::Up => Some(-1),
        KeyCode::PageUp => Some(-10),
        KeyCode::Down => Some(1),
        KeyCode::PageDown => Some(10),
        _ => None,
    }
}

fn mouse_scroll_delta(mouse: &MouseEvent) -> Option<i32> {
    match mouse.kind {
        MouseEventKind::ScrollUp => Some(-1),
        MouseEventKind::ScrollDown => Some(1),
        MouseEventKind::ScrollLeft => Some(-1),
        MouseEventKind::ScrollRight => Some(1),
        _ => None,
    }
}

async fn dispatch_compacted_history_load(app: &mut App, remote: &mut RemoteConnection) -> bool {
    let Some(visible_messages) = app.take_pending_compacted_history_load() else {
        return false;
    };
    match remote.get_compacted_history(visible_messages).await {
        Ok(_) => true,
        Err(error) => {
            app.restore_pending_compacted_history_load(visible_messages);
            app.set_status_notice(format!("Failed to request older history: {}", error));
            true
        }
    }
}

pub(super) async fn handle_bus_event(
    app: &mut App,
    remote: &mut RemoteConnection,
    bus_event: std::result::Result<BusEvent, tokio::sync::broadcast::error::RecvError>,
) -> bool {
    match bus_event {
        Ok(BusEvent::UsageReport(results)) => {
            app.handle_usage_report(results);
            true
        }
        Ok(BusEvent::ClipboardPasteCompleted(result)) => {
            app.handle_clipboard_paste_completed(result)
        }
        Ok(BusEvent::ModelRefreshCompleted(result)) => {
            app.handle_model_refresh_completed(result);
            true
        }
        Ok(BusEvent::UiActivity(activity)) => super::local::handle_ui_activity(app, activity),
        Ok(BusEvent::GitStatusCompleted(result)) => {
            super::commands::handle_git_status_completed(app, result);
            true
        }
        Ok(BusEvent::MermaidRenderCompleted) => true,
        Ok(BusEvent::UsageReportProgress(progress)) => {
            app.handle_usage_report_progress(progress);
            true
        }
        Ok(BusEvent::LoginCompleted(login)) => {
            let success = login.success && login.provider != "copilot_code";
            let provider_hint = auth_provider_hint_for_login_provider(&login.provider);
            let auth = auth_changed_event_for_login_provider(&login.provider);
            let prefer_strongest = success && app.onboarding_should_prefer_strongest_model();
            app.handle_login_completed(login);
            if success
                && let Err(error) = remote
                    .notify_auth_changed_event(provider_hint, auth, prefer_strongest)
                    .await
            {
                crate::logging::warn(&format!(
                    "Failed to notify server about refreshed auth: {error}"
                ));
                app.finish_auth_catalog_refresh();
                app.set_status_notice("Model setup will retry after reconnect");
            }
            true
        }
        Ok(BusEvent::OnboardingModelValidated(result)) => {
            app.handle_onboarding_model_validated(result)
        }
        Ok(BusEvent::UpdateStatus(status)) => {
            app.handle_update_status(status);
            true
        }
        Ok(BusEvent::SessionUpdateStatus(status)) => {
            app.handle_session_update_status(status);
            true
        }
        Ok(BusEvent::DictationCompleted {
            dictation_id,
            session_id,
            text,
            mode,
        }) => {
            if !app.owns_dictation_event(&dictation_id, session_id.as_deref()) {
                return false;
            }
            match remote.send_transcript(text, mode).await {
                Ok(()) => app.mark_dictation_delivered(),
                Err(error) => app.handle_dictation_failure(error.to_string()),
            }
            true
        }
        Ok(BusEvent::DictationFailed {
            dictation_id,
            session_id,
            message,
        }) => {
            if !app.owns_dictation_event(&dictation_id, session_id.as_deref()) {
                return false;
            }
            app.handle_dictation_failure(message);
            true
        }
        _ => false,
    }
}

/// Resolve the canonical auth provider id the server uses to attribute an
/// auth-change refresh for a completed login.
///
/// `LoginCompleted.provider` is the login descriptor's display label (e.g.
/// "Anthropic API"), id, or alias - not the canonical server provider id. This
/// used to only map Azure and OpenAI-compatible logins, so direct logins
/// (Claude OAuth/API key, OpenAI, OpenRouter, Bedrock, ...) sent no hint. With
/// no hint the server fell back to the session's currently active provider,
/// mislabeling the catalog-refresh message ("OpenAI credentials are active"
/// after an Anthropic API-key login) and skipping the post-login model switch.
fn auth_provider_hint_for_login_provider(provider: &str) -> Option<&'static str> {
    let provider = provider.trim();
    // Azure's runtime id ("azure-openai") differs from its login descriptor id
    // ("azure"); keep the dedicated mapping used across the auth lifecycle.
    if provider.eq_ignore_ascii_case("azure")
        || provider.eq_ignore_ascii_case("azure-openai")
        || provider.eq_ignore_ascii_case("azure openai")
    {
        return Some("azure-openai");
    }

    use crate::alphacode_tui::provider_catalog::LoginProviderTarget;
    let descriptor = crate::provider_catalog::resolve_login_provider_loose(provider)?;
    match descriptor.target {
        LoginProviderTarget::Azure => Some("azure-openai"),
        // OpenAI-compatible profiles carry their own catalog namespace id.
        LoginProviderTarget::OpenAiCompatible(profile) => Some(profile.id),
        // Auto-import has no single runtime to attribute the refresh to.
        LoginProviderTarget::AutoImport => None,
        _ => Some(descriptor.id),
    }
}

fn auth_changed_event_for_login_provider(provider: &str) -> Option<crate::protocol::AuthChanged> {
    use crate::alphacode_tui::provider_catalog::LoginProviderTarget;
    let provider_id = auth_provider_hint_for_login_provider(provider)?;
    let mut auth = crate::protocol::AuthChanged::new(provider_id);
    // These fields are informational; the server routes off `provider` and the
    // `expected_*` hints. Reflect the descriptor's auth kind so OAuth logins are
    // not recorded as API-key pastes.
    let descriptor = crate::provider_catalog::resolve_login_provider_loose(provider);
    let api_key_login = descriptor
        .map(|descriptor| {
            use crate::alphacode_tui::provider_catalog::LoginProviderAuthKind;
            matches!(
                descriptor.auth_kind,
                LoginProviderAuthKind::ApiKey | LoginProviderAuthKind::Hybrid
            )
        })
        .unwrap_or(true);
    if api_key_login {
        auth.auth_method = Some(crate::protocol::AuthMethod::RemoteTuiPasteApiKey);
        auth.credential_source = Some(crate::protocol::AuthCredentialSource::ApiKeyFile);
    }
    // Only logins whose descriptor actually targets the OpenAI-compatible
    // runtime claim its namespace. Do not key this off
    // `openai_compatible_profile_by_id`: native providers (`anthropic-api`,
    // `openai-api`) alias doctor-probe compat profiles with the same id, but
    // their auth activation deliberately routes through the native runtime.
    if provider_id == "azure-openai" {
        auth.expected_runtime = Some(crate::protocol::RuntimeProviderKey::new("azure-openai"));
        auth.expected_catalog_namespace =
            Some(crate::protocol::CatalogNamespace::new("azure-openai"));
    } else if descriptor
        .is_some_and(|d| matches!(d.target, LoginProviderTarget::OpenAiCompatible(_)))
    {
        auth.expected_runtime = Some(crate::protocol::RuntimeProviderKey::new(
            "openai-compatible",
        ));
        auth.expected_catalog_namespace = Some(crate::protocol::CatalogNamespace::new(provider_id));
    }
    Some(auth)
}

pub(super) async fn check_debug_command(
    app: &mut App,
    remote: &mut RemoteConnection,
) -> Option<String> {
    let cmd_path = super::debug_cmd_path();
    if let Ok(cmd) = std::fs::read_to_string(&cmd_path) {
        let _ = std::fs::remove_file(&cmd_path);
        let cmd = cmd.trim();

        app.debug_trace.record("cmd", cmd.to_string());

        let response = handle_debug_command(app, cmd, remote).await;
        let _ = std::fs::write(super::debug_response_path(), &response);
        return Some(response);
    }
    None
}

pub(super) async fn handle_remote_event<B: Backend>(
    app: &mut App,
    terminal: &mut Terminal<B>,
    remote: &mut RemoteConnection,
    state: &mut RemoteRunState,
    event: RemoteRead,
) -> Result<(RemoteEventOutcome, bool)> {
    match event {
        RemoteRead::Disconnected(reason) => {
            app.remote_requested_reasoning_effort = None;
            app.remote_effort_response_id = 0;
            app.remote_effort_requests.clear();
            if let RemoteDisconnectReason::Protocol(error) = &reason {
                let detail = format_disconnect_reason(&reason);
                crate::logging::error(&format!(
                    "Remote protocol error is not retryable; stopping reconnect loop: {}",
                    error
                ));
                app.push_display_message(DisplayMessage::error(format!(
                    "Remote protocol error. Stopped reconnecting to avoid replaying a large/corrupt session repeatedly. {}\n\nTry starting a fresh session, or resume after reducing/removing oversized tool output from the session history.",
                    detail
                )));
                app.set_status_notice("Remote protocol error");
                app.is_processing = false;
                app.status = ProcessingStatus::Idle;
                return Ok((RemoteEventOutcome::Quit, true));
            }
            let uncertain_write = remote.request_delivery_uncertain();
            handle_disconnect(app, state, Some(reason));
            if uncertain_write {
                app.recovered_queue_held_for_user_submit = true;
                app.submit_input_on_startup = false;
                app.set_status_notice("Connection write interrupted; queued sends held until you inspect history and submit");
            }
            Ok((RemoteEventOutcome::Reconnect, true))
        }
        RemoteRead::Event(ServerEvent::Reloading { new_socket }) => {
            let _ = new_socket;
            state.server_reload_in_progress = true;
            state.reload_recovery_attempts = 0;
            state.reload_recovery_next_attempt = None;
            state.last_disconnect_reason = Some("server reload in progress".to_string());
            let needs_redraw =
                handle_server_event(app, ServerEvent::Reloading { new_socket: None }, remote);
            process_remote_followups(app, remote).await;
            Ok((RemoteEventOutcome::Continue, needs_redraw))
        }
        RemoteRead::Event(ServerEvent::ClientDebugRequest { id, command }) => {
            // Frame-oriented debug commands used to enable visual debugging and
            // immediately read the frame buffer. On the first request the buffer
            // is still empty because no draw has happened since enabling capture.
            // Render once before producing the response so callers always receive
            // the current TUI state rather than "no frames captured".
            if debug_command_needs_current_frame(&command) {
                crate::alphacode_tui::tui::visual_debug::enable();
                if let Err(error) =
                    terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))
                {
                    let output = format!("ERR: failed to capture current frame: {error}");
                    let _ = remote.send_client_debug_response(id, output).await;
                    return Ok((RemoteEventOutcome::Continue, false));
                }
            }
            let output = handle_debug_command(app, &command, remote).await;
            let _ = remote.send_client_debug_response(id, output).await;
            process_remote_followups(app, remote).await;
            Ok((RemoteEventOutcome::Continue, false))
        }
        RemoteRead::Event(ServerEvent::Transcript { text, mode }) => {
            let mut needs_redraw = false;
            if let Err(error) = apply_remote_transcript_event(app, remote, text, mode).await {
                app.push_display_message(DisplayMessage::error(format!(
                    "Failed to apply transcript: {}",
                    error
                )));
                app.set_status_notice("Transcript failed");
                needs_redraw = true;
            }
            process_remote_followups(app, remote).await;
            Ok((RemoteEventOutcome::Continue, needs_redraw))
        }
        RemoteRead::Event(server_event) => {
            let needs_redraw = handle_server_event(app, server_event, remote);
            process_remote_followups(app, remote).await;
            Ok((RemoteEventOutcome::Continue, needs_redraw))
        }
    }
}

pub(super) fn debug_command_needs_current_frame(command: &str) -> bool {
    matches!(
        command.trim(),
        "frame"
            | "frame-normalized"
            | "screen"
            | "screen-json"
            | "screen-json-normalized"
            | "layout"
            | "margins"
            | "widgets"
            | "info-widgets"
            | "render-stats"
            | "render-order"
            | "anomalies"
            | "theme"
    )
}

pub(super) fn handle_disconnect(
    app: &mut App,
    state: &mut RemoteRunState,
    reason: Option<RemoteDisconnectReason>,
) {
    let disconnected_duration = app.display_turn_duration_secs();
    let detail = if state.server_reload_in_progress {
        "server reload in progress".to_string()
    } else if let Some(reason) = reason.as_ref() {
        format_disconnect_reason(reason)
    } else {
        "connection to server dropped".to_string()
    };
    crate::logging::warn(&format!(
        "handle_disconnect: session={:?}, remote_session_id={:?}, reason={:?}, detail={}",
        app.resume_session_id, app.remote_session_id, reason, detail
    ));
    // A disconnect can drop the final auth catalog completion event. Keep any
    // queued prompt for reconnect, but release the transient model-setup gate so
    // it cannot remain blocked forever waiting for an event that was lost.
    app.finish_auth_catalog_refresh();
    state.last_disconnect_reason = Some(detail.clone());

    let scheduled_retry =
        app.schedule_pending_remote_retry(&format!("⚡ Connection lost ({detail})."));
    if !scheduled_retry {
        // A queued follow-up that was already dispatched (dequeued into an
        // in-flight send) has no auto-retry path. Dropping it here would lose
        // the user's queued message when a reload/disconnect races the
        // turn-end dispatch (issue #391); put it back on the queue instead so
        // it is re-sent once the turn is proven idle after reconnect.
        if !recover_undelivered_queued_continuation(app, "disconnect") {
            app.clear_pending_remote_retry();
        }
    }
    let recovered_local = recover_local_interleave_to_queue(app, "disconnect");
    app.current_message_id = None;
    app.last_stream_activity = None;
    app.remote_resume_activity = None;
    let ops = app.stream_buffer.flush();
    app.apply_stream_ops(ops);
    if !app.streaming.streaming_text.is_empty() {
        let content = app.take_streaming_text();
        let content = app.collapse_reasoning_for_commit(content);
        if !content.trim().is_empty() {
            app.push_display_message(DisplayMessage {
                role: "assistant".to_string(),
                content,
                tool_calls: vec![],
                duration_secs: disconnected_duration,
                title: None,
                tool_data: None,
            });
        }
    }
    if let Some(seconds) = disconnected_duration {
        app.push_display_message(DisplayMessage::system(format!(
            "Worked for {} before connection closed",
            crate::alphacode_message_types::Message::format_duration(
                (seconds.max(0.0) * 1000.0).round() as u64
            )
        )));
    }
    app.clear_streaming_render_state();
    app.streaming_tool_calls.clear();
    app.batch_progress = None;
    app.thought_line_inserted = false;
    app.thinking_prefix_emitted = false;
    app.thinking_buffer.clear();
    if recovered_local || !app.pending_soft_interrupts.is_empty() {
        crate::logging::info(&format!(
            "Preserving {} pending soft interrupt(s) across disconnect",
            app.pending_soft_interrupts.len()
        ));
    }
    app.reset_streaming_tps();
    app.is_processing = false;
    app.status = ProcessingStatus::Idle;
    app.stream_message_ended = false;
    app.processing_started = None;
    app.clear_visible_turn_started();
    state.disconnect_start = Some(Instant::now());
    state.reconnect_attempts = state.reconnect_attempts.max(1);
    state.reload_recovery_attempts = 0;
    state.reload_recovery_next_attempt = None;
    app.push_display_message(DisplayMessage {
        role: "system".to_string(),
        content: reconnect_status_message(app, state, &detail),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some(CONNECTION_MESSAGE_TITLE.to_string()),
        tool_data: None,
    });
    state.disconnect_msg_idx = Some(app.display_messages.len() - 1);
    state.reconnect_attempts = 1;
}

/// First wait before the watchdog re-requests history. Generous enough that a
/// normal (slow) bootstrap completes on its own, short enough that a genuinely
/// stuck session recovers in seconds instead of requiring a manual `/restart`.
const REMOTE_HISTORY_RECOVERY_FIRST_DELAY: Duration = Duration::from_secs(6);
/// Spacing between subsequent re-requests after the first one.
const REMOTE_HISTORY_RECOVERY_RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// How many times we re-request history before giving up and telling the user
/// to `/restart`. Bounded so a server that genuinely never answers does not
/// spin forever.
const REMOTE_HISTORY_RECOVERY_MAX_ATTEMPTS: u32 = 4;

/// How long a queued follow-up may sit undispatched on an idle client before
/// the starvation watchdog treats it as stranded.
const QUEUED_FOLLOWUP_STARVATION_TIMEOUT: Duration = Duration::from_secs(30);

fn handle_mouse_event(app: &mut App, mouse: MouseEvent) {
    app.handle_mouse_event(mouse);
}

async fn handle_debug_command(app: &mut App, cmd: &str, remote: &mut RemoteConnection) -> String {
    let cmd = cmd.trim();
    if cmd.starts_with("message:") {
        let msg = cmd.strip_prefix("message:").unwrap_or("");
        app.input = msg.to_string();
        let result = handle_remote_key(app, KeyCode::Enter, KeyModifiers::empty(), remote).await;
        if let Err(e) = result {
            return format!("ERR: {}", e);
        }
        app.debug_trace
            .record("message", format!("submitted:{}", msg));
        return format!("OK: queued message '{}'", msg);
    }
    if cmd == "reload" {
        app.input = "/reload".to_string();
        let result = handle_remote_key(app, KeyCode::Enter, KeyModifiers::empty(), remote).await;
        if let Err(e) = result {
            return format!("ERR: {}", e);
        }
        app.debug_trace.record("reload", "triggered".to_string());
        return "OK: reload triggered".to_string();
    }
    if cmd == "state" {
        return serde_json::json!({
            "processing": app.is_processing,
            "messages": app.messages.len(),
            "display_messages": app.display_messages.len(),
            "input": app.input,
            "cursor_pos": app.cursor_pos,
            "scroll_offset": app.scroll_offset,
            "queued_messages": app.queued_messages.len(),
            "provider_session_id": app.provider_session_id,
            "provider_name": app.remote_provider_name.clone(),
            "model": app.remote_provider_model.as_deref().unwrap_or(app.provider.name()),
            "connection_type": app.connection_type.clone(),
            "remote_transport": app.remote_transport.clone(),
            "diagram_mode": format!("{:?}", app.diagram_mode),
            "diagram_focus": app.diagram_focus,
            "diagram_index": app.diagram_index,
            "diagram_scroll": [app.diagram_scroll_x, app.diagram_scroll_y],
            "diagram_pane_ratio": app.diagram_pane_ratio_target,
            "diagram_pane_enabled": app.diagram_pane_enabled,
            "diagram_pane_position": format!("{:?}", app.diagram_pane_position),
            "diagram_zoom": app.diagram_zoom,
            "diagram_count": crate::alphacode_tui::tui::mermaid::get_active_diagrams().len(),
            "remote": true,
            "server_version": app.remote_server_version.clone(),
            "server_has_update": app.remote_server_has_update,
            "version": crate::alphacode_build_meta::version(),
            "diagram_mode": format!("{:?}", app.diagram_mode),
        })
        .to_string();
    }
    if cmd.starts_with("keys:") {
        let keys_str = cmd.strip_prefix("keys:").unwrap_or("");
        let mut results = Vec::new();
        for key_spec in keys_str.split(',') {
            match parse_and_inject_key(app, key_spec.trim(), remote).await {
                Ok(desc) => {
                    app.debug_trace.record("key", desc.clone());
                    results.push(format!("OK: {}", desc));
                }
                Err(e) => results.push(format!("ERR: {}", e)),
            }
        }
        return results.join("\n");
    }
    if cmd == "submit" {
        if app.input.is_empty() {
            return "submit error: input is empty".to_string();
        }
        let result = handle_remote_key(app, KeyCode::Enter, KeyModifiers::empty(), remote).await;
        if let Err(e) = result {
            return format!("ERR: {}", e);
        }
        app.debug_trace.record("input", "submitted".to_string());
        return "OK: submitted".to_string();
    }
    if cmd.starts_with("run:") || cmd.starts_with("script:") {
        return "ERR: script/run not supported in remote debug mode".to_string();
    }
    app.handle_debug_command(cmd)
}

async fn parse_and_inject_key(
    app: &mut App,
    key_spec: &str,
    remote: &mut RemoteConnection,
) -> std::result::Result<String, String> {
    let (key_code, modifiers) = app.parse_key_spec(key_spec)?;
    handle_remote_key(app, key_code, modifiers, remote)
        .await
        .map_err(|e| e.to_string())?;
    Ok(format!("injected {:?} with {:?}", key_code, modifiers))
}

#[cfg(test)]
#[path = "remote/stall_guard_tests.rs"]
mod stall_guard_tests;

#[path = "remote/disconnected_input.rs"]
mod disconnected_input;
#[cfg(test)]
pub(super) use disconnected_input::handle_disconnected_key;
use disconnected_input::handle_terminal_event_while_disconnected;

#[path = "remote/followups.rs"]
mod followups;
use followups::detect_and_cancel_stall;
use followups::detect_starved_queued_followup;
pub(super) use followups::process_remote_followups;
use followups::recover_stuck_remote_history;
use followups::stop_remote_repetition_if_needed;

#[cfg(test)]
pub(crate) use disconnected_input::handle_disconnected_key_event;

#[cfg(test)]
pub(crate) use followups::stall_timeout;

#[cfg(test)]
pub(crate) use followups::format_stall_duration;
