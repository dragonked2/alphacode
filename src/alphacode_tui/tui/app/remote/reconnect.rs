use super::{
    App, DisplayMessage, ProcessingStatus, handle_terminal_event_while_disconnected,
    process_remote_followups,
};
use crate::alphacode_tui::tool::selfdev::ReloadContext;
use crate::alphacode_tui::tui::app::PendingReloadReconnectStatus;
use crate::alphacode_tui::tui::backend::{RemoteConnection, RemoteDisconnectReason};
use crate::alphacode_tui::tui::terminal_events::TerminalEventStream as EventStream;
use anyhow::Result;

use ratatui::DefaultTerminal;
use std::time::{Duration, Instant};
use tokio::time::MissedTickBehavior;

const RELOAD_MARKER_MAX_AGE: Duration = Duration::from_secs(30);
const RELOAD_HANDOFF_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(in crate::alphacode_tui::tui::app) struct RemoteRunState {
    pub reconnect_attempts: u32,
    pub disconnect_msg_idx: Option<usize>,
    pub disconnect_start: Option<Instant>,
    pub initial_server_start: bool,
    pub last_disconnect_reason: Option<String>,
    pub server_reload_in_progress: bool,
    pub reload_recovery_attempts: u32,
    pub reload_recovery_next_attempt: Option<Instant>,
    pub reload_recovery_in_flight: Option<tokio::task::JoinHandle<anyhow::Result<()>>>,
    pub last_reload_pid: Option<u32>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "connected outcome carries a live RemoteConnection while the small control variants remain simple"
)]
pub(in crate::alphacode_tui::tui::app) enum ConnectOutcome {
    Connected(RemoteConnection),
    Retry,
    Quit,
}

pub(in crate::alphacode_tui::tui::app) enum PostConnectOutcome {
    Ready,
    Quit,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::alphacode_tui::tui::app) struct ReloadReconnectHints {
    pub reload_ctx_for_session: Option<ReloadContext>,
    pub has_client_reload_marker: bool,
}

/// Keep clients from reconnecting in lockstep after a daemon restart. The
/// bounded per-client variation preserves the existing retry budget and cap.
fn jittered_reconnect_delay(base: Duration, client_id: &str, attempt: u32) -> Duration {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    client_id.hash(&mut hash);
    std::process::id().hash(&mut hash);
    attempt.hash(&mut hash);
    let percent = 80 + hash.finish() % 21;
    let millis = (base.as_millis().min(u64::MAX as u128) as u64).saturating_mul(percent) / 100;
    Duration::from_millis(millis.max(1))
}

fn connect_error_is_terminal(error: &anyhow::Error) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("requested session") && message.contains("does not exist")
        || message.contains("attached to unexpected session")
        || message.contains("empty session id")
        || message.contains("returned history for unexpected session")
}

fn connect_error_is_busy(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
}

/// Whether a first connect attempt should be reported as fatal.
///
/// The first attempt is normally fatal so a user who never started a server
/// gets an immediate, actionable message instead of watching an endless
/// "reconnecting" spinner. That reasoning collapses during a reload handoff:
/// the predecessor may already have dropped its listener while the replacement
/// is still binding, so attempt 0 legitimately fails with `PeerClosed` or a
/// bootstrap truncation. Treating that as fatal turned a normal handoff into
/// "Failed to connect to server. Is `alphacode serve` running? ... server
/// disconnected during protocol bootstrap: PeerClosed" printed over the
/// "reload in progress" status — the reported crash after an auto-update.
///
/// A busy listener also proves the server exists and must be allowed to finish
/// accepting earlier clients. These failures fall through to the bounded retry
/// path, which knows how to wait for the handoff and start a replacement server.
fn first_attempt_failure_is_fatal(
    reconnect_attempts: u32,
    server_spawning: bool,
    reload_in_progress: bool,
    server_busy: bool,
) -> bool {
    reconnect_attempts == 0 && !server_spawning && !reload_in_progress && !server_busy
}

/// Whether any reload signal indicates a handoff may still complete.
///
/// Two independent sources are consulted because either can outlive the other:
/// the in-memory run state, and the on-disk marker that a freshly started
/// client observes when it attaches to a server that is mid-reload.
fn reload_handoff_signalled(reload_in_progress: bool, recent_reload_state: bool) -> bool {
    reload_in_progress || recent_reload_state
}

pub(super) fn format_disconnect_reason(reason: &RemoteDisconnectReason) -> String {
    match reason {
        RemoteDisconnectReason::PeerClosed => "server closed the connection".to_string(),
        RemoteDisconnectReason::Io(err) => {
            let lowered = err.to_lowercase();
            if lowered.contains("connection reset") {
                "connection reset by server".to_string()
            } else if lowered.contains("broken pipe") {
                "broken pipe while talking to server".to_string()
            } else if lowered.contains("timed out") {
                "connection timed out".to_string()
            } else {
                err.clone()
            }
        }
        RemoteDisconnectReason::Protocol(err) => {
            format!("protocol error while reading server event: {}", err)
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn should_allow_reconnect_takeover(
    app: &App,
    state: &RemoteRunState,
    session_to_resume: Option<&str>,
) -> bool {
    if state.reconnect_attempts == 0 {
        return false;
    }

    let Some(session_to_resume) = session_to_resume else {
        return false;
    };

    app.remote_session_id
        .as_deref()
        .map(|remote_session_id| remote_session_id == session_to_resume)
        .unwrap_or(false)
}

pub(in crate::alphacode_tui::tui::app) fn reconnect_status_message(
    app: &App,
    state: &RemoteRunState,
    detail: &str,
) -> String {
    let elapsed = state
        .disconnect_start
        .map(|start| start.elapsed())
        .unwrap_or_default();
    let elapsed_str = if elapsed.as_secs() < 60 {
        format!("{}s", elapsed.as_secs())
    } else {
        format!("{}m {}s", elapsed.as_secs() / 60, elapsed.as_secs() % 60)
    };

    let session_name = app
        .remote_session_id
        .as_ref()
        .and_then(|id| crate::id::extract_session_name(id))
        .or_else(|| {
            app.resume_session_id
                .as_ref()
                .and_then(|id| crate::id::extract_session_name(id))
        });
    let resume_hint = if let Some(name) = &session_name {
        format!(" · resume: alphacode --resume {}", name)
    } else {
        String::new()
    };

    // Single canonical format so the TUI card parser (`parse_connection_retry_message`)
    // and the status line always agree — previously two formats ("attempt 1/3 · in 2s"
    // vs "attempt 5 · 6s") alternated and confused the retry display.
    format!(
        "Connection lost — retrying (attempt {}, {}) — {}{}",
        state.reconnect_attempts.max(1),
        elapsed_str,
        detail,
        resume_hint,
    )
}

pub(super) fn reload_wait_status_message(
    app: &App,
    state: &RemoteRunState,
    detail: &str,
) -> String {
    let elapsed = state
        .disconnect_start
        .map(|start| start.elapsed())
        .unwrap_or_default();
    let elapsed_str = if elapsed.as_secs() < 60 {
        format!("{}s", elapsed.as_secs())
    } else {
        format!("{}m {}s", elapsed.as_secs() / 60, elapsed.as_secs() % 60)
    };

    let session_name = app
        .remote_session_id
        .as_ref()
        .and_then(|id| crate::id::extract_session_name(id))
        .or_else(|| {
            app.resume_session_id
                .as_ref()
                .and_then(|id| crate::id::extract_session_name(id))
        });
    let resume_hint = if let Some(name) = &session_name {
        format!(" · resume: alphacode --resume {}", name)
    } else {
        String::new()
    };

    format!(
        "⚡ Server reload in progress - waiting for handoff ({}) - {}{}",
        elapsed_str, detail, resume_hint,
    )
}

fn set_disconnect_status_message(app: &mut App, state: &mut RemoteRunState, content: String) {
    if let Some(idx) = state.disconnect_msg_idx {
        let _ = app.replace_display_message_content(idx, content);
    } else {
        app.push_display_message(DisplayMessage {
            role: "system".to_string(),
            content,
            tool_calls: Vec::new(),
            duration_secs: None,
            title: None,
            tool_data: None,
        });
        state.disconnect_msg_idx = Some(app.display_messages.len() - 1);
    }
}

fn disconnected_redraw_interval(initial_connect: bool) -> tokio::time::Interval {
    let period = if initial_connect {
        crate::alphacode_tui::tui::REDRAW_REMOTE_STARTUP
    } else {
        Duration::from_millis(1000)
    };
    let mut interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    interval
}

pub(in crate::alphacode_tui::tui::app) fn reload_handoff_active(state: &RemoteRunState) -> bool {
    state.server_reload_in_progress || super::session_persistence::reload_marker_active()
}

pub(in crate::alphacode_tui::tui::app) fn should_use_same_session_fast_path(
    reconnected_after_disconnect: bool,
    session_to_resume: Option<&str>,
    remote_session_id: Option<&str>,
    has_display_messages: bool,
    reload_reconnect_needs_server_history: bool,
) -> bool {
    reconnected_after_disconnect
        && !reload_reconnect_needs_server_history
        && session_to_resume
            .zip(remote_session_id)
            .map(|(resume_id, remote_id)| resume_id == remote_id)
            .unwrap_or(false)
        && has_display_messages
}

async fn wait_for_reload_handoff_before_reconnect(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    event_stream: &mut EventStream,
    state: &mut RemoteRunState,
) -> Result<Option<ConnectOutcome>> {
    let has_recent_reload_state =
        crate::alphacode_app_core::server::recent_reload_state(RELOAD_MARKER_MAX_AGE).is_some();
    if !reload_handoff_active(state) && !has_recent_reload_state {
        return Ok(None);
    }

    state.disconnect_start.get_or_insert_with(Instant::now);
    app.set_remote_startup_phase(super::super::RemoteStartupPhase::WaitingForReload);
    app.set_status_notice("Waiting for reload handoff...");
    let detail = state
        .last_disconnect_reason
        .as_deref()
        .unwrap_or("server reload in progress");
    set_disconnect_status_message(app, state, reload_wait_status_message(app, state, detail));
    terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;

    let socket_path = crate::alphacode_app_core::server::socket_path();
    match crate::alphacode_app_core::server::inspect_reload_wait_status(
        &socket_path,
        RELOAD_MARKER_MAX_AGE,
        state.last_reload_pid,
    )
    .await
    {
        crate::alphacode_app_core::server::ReloadWaitStatus::Ready => {
            crate::logging::info(&format!(
                "Reconnect reload handoff: ready before next connect attempt (state={})",
                crate::alphacode_app_core::server::reload_state_summary(RELOAD_MARKER_MAX_AGE)
            ));
            Ok(None)
        }
        crate::alphacode_app_core::server::ReloadWaitStatus::Failed(detail) => {
            crate::logging::warn(&format!(
                "Reconnect reload handoff pre-check: failed detail={:?} state={}",
                detail,
                crate::alphacode_app_core::server::reload_state_summary(RELOAD_MARKER_MAX_AGE)
            ));
            let detail = detail.unwrap_or_else(|| {
                "reload failed before the replacement server became ready; starting replacement server"
                    .to_string()
            });
            if recover_reloading_server(app, terminal, state, &detail).await? {
                Ok(Some(ConnectOutcome::Retry))
            } else {
                Ok(None)
            }
        }
        crate::alphacode_app_core::server::ReloadWaitStatus::Idle => {
            crate::logging::warn(&format!(
                "Reconnect reload handoff pre-check: idle without ready server state={}",
                crate::alphacode_app_core::server::reload_state_summary(RELOAD_MARKER_MAX_AGE)
            ));
            if recover_reloading_server(
                app,
                terminal,
                state,
                "reload ended without a ready replacement server; starting replacement server",
            )
            .await?
            {
                Ok(Some(ConnectOutcome::Retry))
            } else {
                Ok(None)
            }
        }
        crate::alphacode_app_core::server::ReloadWaitStatus::Waiting { pid } => {
            state.last_reload_pid = pid;
            crate::logging::info(&format!(
                "Reconnect wait: pausing reconnect attempts for reload lifecycle event (pid={:?}, state={})",
                pid,
                crate::alphacode_app_core::server::reload_state_summary(RELOAD_MARKER_MAX_AGE)
            ));
            let wait =
                crate::alphacode_app_core::server::wait_for_reload_handoff_event(pid, &socket_path);
            tokio::pin!(wait);
            let deadline = state
                .disconnect_start
                .unwrap_or_else(Instant::now)
                .checked_add(RELOAD_HANDOFF_DEADLINE)
                .unwrap_or_else(Instant::now);
            let deadline_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
            tokio::pin!(deadline_sleep);
            let mut redraw = disconnected_redraw_interval(false);
            loop {
                tokio::select! {
                    _ = &mut wait => break,
                    _ = &mut deadline_sleep => {
                        state.server_reload_in_progress = false;
                        let detail = "reload handoff exceeded its 30-second deadline; starting a replacement server";
                        let _ = recover_reloading_server(app, terminal, state, detail).await?;
                        return Ok(Some(ConnectOutcome::Retry));
                    }
                    _ = redraw.tick() => {
                        terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
                    }
                    event = event_stream.next_live() => {
                        if handle_terminal_event_while_disconnected(app, terminal, event)? {
                            return Ok(Some(ConnectOutcome::Quit));
                        }
                    }
                }
            }
            Ok(Some(ConnectOutcome::Retry))
        }
    }
}

async fn recover_reloading_server(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    state: &mut RemoteRunState,
    detail: &str,
) -> Result<bool> {
    if let Some(task) = state.reload_recovery_in_flight.as_ref() {
        if !task.is_finished() {
            return Ok(false);
        }
        let Some(task) = state.reload_recovery_in_flight.take() else {
            return Ok(false);
        };
        let result = task.await;
        match result {
            Ok(Ok(())) => {
                state.initial_server_start = true;
                state.reload_recovery_next_attempt =
                    Instant::now().checked_add(Duration::from_secs(1));
                state.last_disconnect_reason =
                    Some("replacement server started; reconnecting".to_string());
                return Ok(true);
            }
            Ok(Err(error)) => {
                state.last_disconnect_reason =
                    Some(format!("recovery failed while starting server: {error}"));
                crate::logging::error(&format!("Failed to start replacement server: {error}"));
            }
            Err(error) => {
                state.last_disconnect_reason =
                    Some(format!("server recovery task failed: {error}"));
                crate::logging::error(&format!("Server recovery task failed: {error}"));
            }
        }
    }
    if crate::server_spawn::is_running().await {
        return Ok(false);
    }
    let now = Instant::now();
    if state
        .reload_recovery_next_attempt
        .is_some_and(|next| next > now)
    {
        return Ok(false);
    }

    state.reload_recovery_attempts = state.reload_recovery_attempts.saturating_add(1);
    let retry_delay = if state.reload_recovery_attempts == 1 {
        Duration::ZERO
    } else {
        Duration::from_secs(1u64 << (state.reload_recovery_attempts - 2).min(5))
    };
    state.reload_recovery_next_attempt = now.checked_add(retry_delay);
    state.last_disconnect_reason = Some(detail.to_string());

    let content = reconnect_status_message(app, state, detail);
    if let Some(idx) = state.disconnect_msg_idx {
        let _ = app.replace_display_message_content(idx, content);
    } else {
        app.push_display_message(DisplayMessage::system(content));
        state.disconnect_msg_idx = Some(app.display_messages.len() - 1);
    }
    terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;

    crate::logging::warn(&format!(
        "Reload reconnect failed definitively ({}); spawning a replacement shared server",
        detail
    ));

    // Starting a server can take two minutes on Windows. Keep the console
    // reader and redraw loop responsive while the spawn is in flight.
    state.reload_recovery_in_flight = Some(tokio::spawn(async {
        crate::server_spawn::spawn_default_server().await
    }));
    Ok(true)
}

pub(in crate::alphacode_tui::tui::app) async fn connect_with_retry(
    app: &mut App,
    terminal: &mut DefaultTerminal,
    event_stream: &mut EventStream,
    state: &mut RemoteRunState,
    session_to_resume: Option<&str>,
    remote_working_dir: Option<&str>,
) -> Result<ConnectOutcome> {
    if let Some(outcome) =
        wait_for_reload_handoff_before_reconnect(app, terminal, event_stream, state).await?
    {
        return Ok(outcome);
    }

    let client_has_local_history =
        session_to_resume.is_some() && !app.display_messages().is_empty();
    let client_instance_id = app.remote_client_instance_id.clone();
    let allow_session_takeover = should_allow_reconnect_takeover(app, state, session_to_resume);
    let connect = RemoteConnection::connect_with_session(
        session_to_resume,
        Some(client_instance_id.as_str()),
        client_has_local_history,
        allow_session_takeover,
        remote_working_dir,
    );
    crate::logging::info(&format!(
        "Remote reconnect attempt: resume={:?}, reconnect_attempts={}, client_instance_id={}, local_history={}, allow_takeover={}",
        session_to_resume,
        state.reconnect_attempts,
        client_instance_id,
        client_has_local_history,
        allow_session_takeover,
    ));
    tokio::pin!(connect);
    let mut redraw = disconnected_redraw_interval(state.reconnect_attempts == 0);

    match loop {
        tokio::select! {
            result = &mut connect => break result,
            _ = redraw.tick() => {
                terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
            }
            event = event_stream.next_live() => {
                if handle_terminal_event_while_disconnected(app, terminal, event)? {
                    return Ok(ConnectOutcome::Quit);
                }
            }
        }
    } {
        Ok(remote) => {
            crate::logging::info(&format!(
                "[TIMING] remote bootstrap: connected after {}ms (resume={:?}, reconnect_attempts={})",
                app.app_started.elapsed().as_millis(),
                session_to_resume,
                state.reconnect_attempts
            ));
            if let Some(idx) = state.disconnect_msg_idx.take() {
                let _ = app.remove_display_message(idx);
            }
            state.disconnect_start = None;
            state.last_disconnect_reason = None;
            state.reload_recovery_attempts = 0;
            state.reload_recovery_next_attempt = None;
            drop(state.reload_recovery_in_flight.take());
            state.last_reload_pid = None;
            Ok(ConnectOutcome::Connected(remote))
        }
        Err(e) => {
            if connect_error_is_terminal(&e) {
                let message = format!(
                    "Server connection rejected: {e}. Check the requested session, then retry from the command line."
                );
                set_disconnect_status_message(app, state, message);
                terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
                tokio::time::sleep(Duration::from_secs(2)).await;
                return Ok(ConnectOutcome::Quit);
            }
            // A reload handoff must be allowed to outlive the first failed
            // attempt. The marker is checked here (not only further below) so
            // this guard cannot kill a handoff before the retry path, which is
            // what produced "Failed to connect ... PeerClosed" over the
            // "reload in progress" status after an auto-update.
            let reload_in_progress = reload_handoff_signalled(
                reload_handoff_active(state),
                crate::alphacode_app_core::server::recent_reload_state(RELOAD_MARKER_MAX_AGE)
                    .is_some(),
            );
            if first_attempt_failure_is_fatal(
                state.reconnect_attempts,
                app.server_spawning,
                reload_in_progress,
                connect_error_is_busy(&e),
            ) {
                return Err(anyhow::anyhow!(
                    "Failed to connect to server. Is `alphacode serve` running? Error: {}",
                    e
                ));
            }

            let is_initial_server_start = app.server_spawning && state.reconnect_attempts == 0;
            if app.server_spawning && state.reconnect_attempts == 0 {
                state.initial_server_start = true;
                app.server_spawning = false;
            }
            state.reconnect_attempts += 1;
            state.disconnect_start.get_or_insert_with(Instant::now);

            let msg_content = if is_initial_server_start || state.initial_server_start {
                app.set_remote_startup_phase(super::super::RemoteStartupPhase::StartingServer);
                "⏳ Starting server...".to_string()
            } else {
                app.set_remote_startup_phase(super::super::RemoteStartupPhase::Reconnecting {
                    attempt: state.reconnect_attempts,
                });
                let fallback_reason = e.root_cause().to_string();
                reconnect_status_message(
                    app,
                    state,
                    state
                        .last_disconnect_reason
                        .as_deref()
                        .unwrap_or(fallback_reason.as_str()),
                )
            };

            set_disconnect_status_message(app, state, msg_content);
            terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;

            let has_recent_reload_state =
                crate::alphacode_app_core::server::recent_reload_state(RELOAD_MARKER_MAX_AGE)
                    .is_some();
            if reload_handoff_active(state) || has_recent_reload_state {
                let socket_path = crate::alphacode_app_core::server::socket_path();
                match crate::alphacode_app_core::server::inspect_reload_wait_status(
                    &socket_path,
                    RELOAD_MARKER_MAX_AGE,
                    state.last_reload_pid,
                )
                .await
                {
                    crate::alphacode_app_core::server::ReloadWaitStatus::Ready => {
                        crate::logging::info(&format!(
                            "Reconnect reload handoff: ready immediately (state={})",
                            crate::alphacode_app_core::server::reload_state_summary(
                                RELOAD_MARKER_MAX_AGE
                            )
                        ));
                        return Ok(ConnectOutcome::Retry);
                    }
                    crate::alphacode_app_core::server::ReloadWaitStatus::Failed(detail) => {
                        crate::logging::warn(&format!(
                            "Reconnect reload handoff: failed detail={:?} state={}",
                            detail,
                            crate::alphacode_app_core::server::reload_state_summary(
                                RELOAD_MARKER_MAX_AGE
                            )
                        ));
                        let detail = detail.unwrap_or_else(|| {
                            "reload failed before the replacement server became ready; starting replacement server"
                                .to_string()
                        });
                        if recover_reloading_server(app, terminal, state, &detail).await? {
                            return Ok(ConnectOutcome::Retry);
                        }
                    }
                    crate::alphacode_app_core::server::ReloadWaitStatus::Idle => {
                        crate::logging::warn(&format!(
                            "Reconnect reload handoff: idle without ready server state={}",
                            crate::alphacode_app_core::server::reload_state_summary(
                                RELOAD_MARKER_MAX_AGE
                            )
                        ));
                        if recover_reloading_server(
                            app,
                            terminal,
                            state,
                            "reload ended without a ready replacement server; starting replacement server",
                        )
                        .await?
                        {
                            return Ok(ConnectOutcome::Retry);
                        }
                    }
                    crate::alphacode_app_core::server::ReloadWaitStatus::Waiting { pid } => {
                        state.last_reload_pid = pid;
                        crate::logging::info(&format!(
                            "Reconnect wait: awaiting reload lifecycle event (pid={:?}, state={})",
                            pid,
                            crate::alphacode_app_core::server::reload_state_summary(
                                RELOAD_MARKER_MAX_AGE
                            )
                        ));
                        let wait = crate::alphacode_app_core::server::wait_for_reload_handoff_event(
                            pid,
                            &socket_path,
                        );
                        tokio::pin!(wait);
                        let deadline = state
                            .disconnect_start
                            .unwrap_or_else(Instant::now)
                            .checked_add(RELOAD_HANDOFF_DEADLINE)
                            .unwrap_or_else(Instant::now);
                        let deadline_sleep =
                            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
                        tokio::pin!(deadline_sleep);
                        let mut redraw = disconnected_redraw_interval(false);
                        loop {
                            tokio::select! {
                                _ = &mut wait => break,
                                _ = &mut deadline_sleep => {
                                    state.server_reload_in_progress = false;
                                    let detail = "reload handoff exceeded its 30-second deadline; starting a replacement server";
                                    let _ = recover_reloading_server(app, terminal, state, detail).await?;
                                    return Ok(ConnectOutcome::Retry);
                                }
                                _ = redraw.tick() => {
                                    terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
                                }
                                event = event_stream.next_live() => {
                                    if handle_terminal_event_while_disconnected(
                                        app,
                                        terminal,
                                        event,
                                    )? {
                                        return Ok(ConnectOutcome::Quit);
                                    }
                                }
                            }
                        }
                        return Ok(ConnectOutcome::Retry);
                    }
                }
            }

            // A daemon can disappear without a reload marker (for example,
            // when the terminal that launched it closes). Recover it for
            // ordinary reconnects too, subject to the same retry backoff.
            if state.reconnect_attempts >= 2
                && !reload_handoff_active(state)
                && recover_reloading_server(
                    app,
                    terminal,
                    state,
                    "server unavailable; starting a replacement server",
                )
                .await?
            {
                return Ok(ConnectOutcome::Retry);
            }

            // Fail-safe: after 10 silent retries the server is almost
            // certainly gone (crash during reload, killed daemon). Stop the
            // tight reconnect loop and surface a clear resume hint instead of
            // spinning "attempt 5... attempt 6..." forever.
            const MAX_SILENT_RECONNECTS: u32 = 10;
            const MAX_RELOAD_RECOVERY_ATTEMPTS: u32 = 8;
            let reload_recovery_exhausted =
                state.reload_recovery_attempts >= MAX_RELOAD_RECOVERY_ATTEMPTS;
            if (state.reconnect_attempts >= MAX_SILENT_RECONNECTS
                && !reload_handoff_active(state)
                && state.reload_recovery_in_flight.is_none())
                || (reload_recovery_exhausted && state.reload_recovery_in_flight.is_none())
            {
                let detail = state
                    .last_disconnect_reason
                    .clone()
                    .unwrap_or_else(|| "server closed the connection".to_string());
                let attempt_label = if reload_recovery_exhausted {
                    format!("{} replacement attempts", state.reload_recovery_attempts)
                } else {
                    format!("{} reconnect attempts", state.reconnect_attempts)
                };
                let hinted = format!(
                    "{} — stopped retrying after {}. Resume with `{}` or restart the server.",
                    detail,
                    attempt_label,
                    app.remote_session_id
                        .as_ref()
                        .and_then(|id| crate::id::extract_session_name(id))
                        .map(|n| format!("alphacode --resume {n}"))
                        .unwrap_or_else(|| "alphacode".to_string()),
                );
                set_disconnect_status_message(app, state, hinted);
                terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
                // Give the user a beat to read the message, then quit the
                // reconnect loop so the process exits instead of hanging.
                tokio::time::sleep(Duration::from_secs(2)).await;
                return Ok(ConnectOutcome::Quit);
            }

            let backoff = if (state.initial_server_start && state.reconnect_attempts <= 20)
                || state.reconnect_attempts <= 2
            {
                Duration::from_millis(100)
            } else {
                if state.initial_server_start {
                    state.initial_server_start = false;
                }
                Duration::from_secs((1u64 << (state.reconnect_attempts - 2).min(5)).min(30))
            };
            let backoff = jittered_reconnect_delay(
                backoff,
                &app.remote_client_instance_id,
                state.reconnect_attempts,
            );
            let sleep = tokio::time::sleep(backoff);
            tokio::pin!(sleep);
            let mut redraw = disconnected_redraw_interval(false);
            loop {
                tokio::select! {
                    _ = &mut sleep => break,
                    _ = redraw.tick() => {
                        terminal.draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))?;
                    }
                    event = event_stream.next_live() => {
                        if handle_terminal_event_while_disconnected(
                            app,
                            terminal,
                            event,
                        )? {
                            return Ok(ConnectOutcome::Quit);
                        }
                    }
                }
            }

            Ok(ConnectOutcome::Retry)
        }
    }
}

pub(in crate::alphacode_tui::tui::app) async fn handle_post_connect<
    B: ratatui::backend::Backend,
>(
    app: &mut App,
    terminal: &mut ratatui::Terminal<B>,
    remote: &mut RemoteConnection,
    state: &mut RemoteRunState,
    session_to_resume: Option<&str>,
) -> Result<PostConnectOutcome> {
    crate::logging::info(&format!(
        "Reload check: session_to_resume={:?}, remote_session_id={:?}, reconnect_attempts={}",
        session_to_resume, app.remote_session_id, state.reconnect_attempts
    ));
    let hints = load_reload_reconnect_hints(app, session_to_resume);
    let has_reload_ctx_for_session = hints.reload_ctx_for_session.is_some();
    if state.reconnect_attempts > 0 {
        if let Some(disconnect_start) = state.disconnect_start {
            crate::logging::info(&format!(
                "Reload reconnect succeeded after {}ms (attempts={})",
                disconnect_start.elapsed().as_millis(),
                state.reconnect_attempts
            ));
        }
        if app.reload_info.is_empty()
            && let Some(ctx) = hints.reload_ctx_for_session.as_ref()
        {
            app.reload_info.push(ctx.reconnect_notice_line());
        }

        let must_reload_client = state.server_reload_in_progress || app.has_newer_binary();

        if must_reload_client {
            app.push_display_message(DisplayMessage::system(
                "Server reloaded. Reloading client binary...".to_string(),
            ));
            terminal
                .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, app))
                .map_err(|e| anyhow::anyhow!(e.to_string()))?;
            // Resolve the real session id (see `reload_handoff_session_id`):
            // prefer the live id, then a deferred-history id, then the launch
            // resume target, and only fabricate as a last resort. Fabricating
            // eagerly here was the root cause of issue #328.
            let session_id = app.reload_handoff_session_id();
            if (has_reload_ctx_for_session || !app.reload_info.is_empty())
                && let Ok(alphacode_dir) = crate::storage::alphacode_dir()
            {
                let marker = alphacode_dir.join(format!("client-reload-pending-{}", session_id));
                let info = if app.reload_info.is_empty() {
                    "reload".to_string()
                } else {
                    app.reload_info.join("\n")
                };
                let _ = std::fs::write(&marker, &info);
                crate::logging::info(&format!(
                    "Wrote client-reload-pending marker for {} before re-exec",
                    session_id
                ));
            }
            app.save_input_for_reload(&session_id);
            app.reload_requested = Some(session_id);
            app.should_quit = true;
            return Ok(PostConnectOutcome::Quit);
        }

        let reload_details = if !app.reload_info.is_empty() {
            format!("\n  {}", app.reload_info.join("\n  "))
        } else if has_reload_ctx_for_session {
            "\n  Reload context restored".to_string()
        } else {
            String::new()
        };

        app.push_display_message(DisplayMessage::system(format!(
            "✓ Reconnected successfully.{}",
            reload_details
        )));
    }

    let reload_ctx_available = hints.reload_ctx_for_session.is_some();
    let history_already_loaded = remote.has_loaded_history();
    let reload_reconnect_needs_server_history = state.server_reload_in_progress
        && !reload_ctx_available
        && !hints.has_client_reload_marker
        && !history_already_loaded;
    let same_session_reload_fast_path = should_use_same_session_fast_path(
        state.reconnect_attempts > 0,
        session_to_resume,
        app.remote_session_id.as_deref(),
        !app.display_messages.is_empty(),
        reload_reconnect_needs_server_history,
    );

    if reload_reconnect_needs_server_history {
        app.pending_reload_reconnect_status = Some(PendingReloadReconnectStatus::AwaitingHistory {
            session_id: session_to_resume.map(str::to_string),
        });
        app.push_display_message(DisplayMessage::system(
            "Reload complete - checking restored history to decide whether continuation is needed."
                .to_string(),
        ));
        ReloadContext::log_recovery_outcome(
            "tui_reconnect",
            session_to_resume.unwrap_or("unknown"),
            "deferred",
            "reload reconnect without local reload context; waiting for server history payload to determine continuation",
        );
    }

    if same_session_reload_fast_path
        || hints.has_client_reload_marker
        || (reload_ctx_available && history_already_loaded)
    {
        finalize_reload_reconnect(app, session_to_resume, hints, state.reconnect_attempts > 0);
    } else if reload_ctx_available {
        ReloadContext::log_recovery_outcome(
            "tui_reconnect",
            session_to_resume.unwrap_or("unknown"),
            "deferred",
            "waiting for server history payload to deliver reload recovery directive",
        );
        app.reload_info.clear();
    }

    state.reconnect_attempts = 0;
    state.initial_server_start = false;
    state.server_reload_in_progress = false;

    if same_session_reload_fast_path {
        crate::logging::info(
            "Same-session reload fast path: skipping blocking History wait and reusing local display state",
        );
        remote.mark_history_loaded();
        app.clear_remote_startup_phase();
        app.clear_remote_history_wait();
    } else if !remote.has_loaded_history() {
        app.set_remote_startup_phase(super::super::RemoteStartupPhase::LoadingSession);
        // Start a fresh history-recovery budget for this connection so the
        // watchdog can re-request the bootstrap History payload if it never
        // arrives (otherwise the session is stuck on "loading session…" until
        // the user runs /restart).
        app.begin_remote_history_wait();
    } else {
        app.clear_remote_startup_phase();
        app.clear_remote_history_wait();
    }

    // Dispatch restored work once the server history is in place. This must
    // also cover a pending startup submission (e.g. a headed swarm spawn whose
    // initial prompt was staged into `app.input` with `submit_input_on_startup`),
    // not just queued follow-ups. Without this, a freshly spawned visible agent
    // would show its prompt in the input box but never actually submit it,
    // because `process_remote_followups` (the only production dispatcher) was
    // never invoked post-connect. See issues #267/#268/#76.
    if remote.has_loaded_history()
        && !app.is_processing
        && (app.has_queued_followups() || app.has_pending_startup_submission())
    {
        crate::logging::info(
            "Post-connect history restored with queued followups or startup submission; dispatching immediately",
        );
        if app.pending_queued_dispatch {
            crate::logging::info(
                "Clearing deferred queued-dispatch flag during post-connect so restored followups continue immediately",
            );
            app.pending_queued_dispatch = false;
        }
        process_remote_followups(app, remote).await;
    }

    Ok(PostConnectOutcome::Ready)
}

pub(super) fn load_reload_reconnect_hints(
    app: &mut App,
    session_to_resume: Option<&str>,
) -> ReloadReconnectHints {
    let reload_ctx_for_session = session_to_resume.and_then(|sid| {
        let result = ReloadContext::peek_for_session(sid);
        crate::logging::info(&format!(
            "Reload peek_for_session({}) = {:?}",
            sid,
            result.as_ref().map(|r| r.is_some())
        ));
        result.ok().flatten()
    });

    let has_client_reload_marker = session_to_resume
        .and_then(|sid| {
            let alphacode_dir = crate::storage::alphacode_dir().ok()?;
            let marker = alphacode_dir.join(format!("client-reload-pending-{}", sid));
            if marker.exists() {
                let info = std::fs::read_to_string(&marker).ok()?;
                let _ = std::fs::remove_file(&marker);
                crate::logging::info(&format!(
                    "Found client-reload-pending marker for {}, injecting reload info",
                    sid
                ));
                if app.reload_info.is_empty() {
                    for line in info.lines() {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            app.reload_info.push(trimmed.to_string());
                        }
                    }
                }
                Some(())
            } else {
                None
            }
        })
        .is_some();

    ReloadReconnectHints {
        reload_ctx_for_session,
        has_client_reload_marker,
    }
}

pub(in crate::alphacode_tui::tui::app) fn finalize_reload_reconnect(
    app: &mut App,
    session_to_resume: Option<&str>,
    hints: ReloadReconnectHints,
    reconnected_after_disconnect: bool,
) {
    let should_queue_reload_continuation = hints.reload_ctx_for_session.is_some();
    crate::logging::info(&format!(
        "Reload continuation check: should_queue={}, reload_info_empty={}, has_ctx={}, has_marker={}",
        should_queue_reload_continuation,
        app.reload_info.is_empty(),
        hints.reload_ctx_for_session.is_some(),
        hints.has_client_reload_marker
    ));
    if should_queue_reload_continuation {
        app.pending_reload_reconnect_status = None;
        let reload_ctx = session_to_resume.and_then(|sid| {
            let result = ReloadContext::load_for_session(sid);
            crate::logging::info(&format!(
                "Reload load_for_session({}) = {:?}",
                sid,
                result.as_ref().map(|r| r.is_some())
            ));
            result.ok().flatten()
        });

        let background_task_note = session_to_resume
            .map(super::super::reload_persisted_background_tasks_note)
            .unwrap_or_default();
        let directive = ReloadContext::recovery_directive(
            reload_ctx.as_ref(),
            false,
            &background_task_note,
            None,
        );

        if let Some(directive) = directive {
            let session_id = session_to_resume.unwrap_or("unknown");
            if app.current_message_id.is_none()
                && (app.remote_resume_activity.is_some() || app.is_processing)
            {
                crate::logging::info(
                    "Reload reconnect: clearing stale resumed-processing state before dispatching continuation",
                );
                app.remote_resume_activity = None;
                app.is_processing = false;
                app.status = ProcessingStatus::Idle;
                app.processing_started = None;
                app.clear_visible_turn_started();
                app.last_stream_activity = None;
                app.replay_processing_started_ms = None;
                app.replay_elapsed_override = None;
            }

            crate::logging::info(&format!(
                "Queuing reload continuation message ({} chars)",
                directive.continuation_message.len()
            ));
            ReloadContext::log_recovery_outcome(
                "tui_reconnect",
                session_id,
                "resumed",
                "queued initiator continuation after reconnect",
            );
            app.push_display_message(DisplayMessage::system(
                "Reload complete - continuing because reload recovery was pending.",
            ));
            app.hidden_queued_system_messages
                .push(directive.continuation_message);
        } else {
            ReloadContext::log_recovery_outcome(
                "tui_reconnect",
                session_to_resume.unwrap_or("unknown"),
                "failed",
                "reload context missing for reconnecting initiator session",
            );
            crate::logging::warn(
                "Reload context missing for initiating session after reconnect; skipping selfdev continuation",
            );
        }
        app.reload_info.clear();
    } else if hints.has_client_reload_marker {
        app.pending_reload_reconnect_status = None;
        ReloadContext::log_recovery_outcome(
            "tui_reconnect",
            session_to_resume.unwrap_or("unknown"),
            "skipped",
            "client reload marker present without session reload context",
        );
        if !reconnected_after_disconnect && !app.reload_info.is_empty() {
            app.push_display_message(DisplayMessage::system(app.reload_info.join("\n")));
        }
        app.push_display_message(DisplayMessage::system(
            "Reload complete - no continuation queued because no recovery context was pending."
                .to_string(),
        ));
        app.reload_info.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        connect_error_is_busy, connect_error_is_terminal, first_attempt_failure_is_fatal,
        reload_handoff_signalled,
    };

    /// Regression for the reported auto-update crash.
    ///
    /// After an update the client reconnected, hit `PeerClosed` on attempt 0
    /// because the predecessor had already dropped its listener, and was killed
    /// by the "first attempt is fatal" guard with
    /// "Failed to connect to server. Is `alphacode serve` running?" printed over
    /// "server reload in progress". A handoff must be allowed to retry.
    #[test]
    fn reload_handoff_first_attempt_is_not_fatal() {
        assert!(
            !first_attempt_failure_is_fatal(0, false, true, false),
            "a failed first attempt during a reload handoff must retry, not abort"
        );
        assert!(
            reload_handoff_signalled(false, true),
            "an on-disk reload marker alone must count as a handoff in progress"
        );
        assert!(
            reload_handoff_signalled(true, false),
            "in-memory reload state alone must count as a handoff in progress"
        );
    }

    /// The original behavior must be preserved when nothing is reloading:
    /// a user who never started a server still gets an immediate, actionable
    /// error instead of an endless reconnect spinner.
    #[test]
    fn first_attempt_stays_fatal_without_a_reload() {
        assert!(
            first_attempt_failure_is_fatal(0, false, false, false),
            "a first failure with no reload underway must stay fatal"
        );
        assert!(
            !first_attempt_failure_is_fatal(0, true, false, false),
            "a spawning server explains the first failure; keep waiting"
        );
        assert!(
            !first_attempt_failure_is_fatal(1, false, false, false),
            "later attempts always go through the bounded retry path"
        );
        assert!(!reload_handoff_signalled(false, false));
    }

    #[test]
    fn busy_listener_first_attempt_uses_bounded_reconnects() {
        let busy = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "named pipe stayed busy",
        ))
        .context("connect transport");
        assert!(connect_error_is_busy(&busy));
        assert!(!first_attempt_failure_is_fatal(
            0,
            false,
            false,
            connect_error_is_busy(&busy)
        ));
        let missing = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert!(!connect_error_is_busy(&missing));
        assert!(first_attempt_failure_is_fatal(
            0,
            false,
            false,
            connect_error_is_busy(&missing)
        ));
    }

    #[test]
    fn missing_or_mismatched_target_sessions_are_terminal_reconnect_errors() {
        assert!(connect_error_is_terminal(&anyhow::anyhow!(
            "server rejected protocol bootstrap: requested session 'missing' does not exist on the server"
        )));
        assert!(connect_error_is_terminal(&anyhow::anyhow!(
            "server attached to unexpected session 'other' (requested 'wanted')"
        )));
        assert!(connect_error_is_terminal(&anyhow::anyhow!(
            "server returned an empty session id during bootstrap"
        )));
    }

    #[test]
    fn transient_socket_and_bootstrap_timeouts_remain_retryable() {
        assert!(!connect_error_is_terminal(&anyhow::anyhow!(
            "server bootstrap timed out after 30s"
        )));
        assert!(!connect_error_is_terminal(&anyhow::anyhow!(
            "connection reset by server"
        )));
        // The exact reported failure must never be classified as terminal.
        assert!(
            !connect_error_is_terminal(&anyhow::anyhow!(
                "server disconnected during protocol bootstrap: PeerClosed"
            )),
            "a PeerClosed bootstrap drop must be retryable, not terminal"
        );
    }
}
