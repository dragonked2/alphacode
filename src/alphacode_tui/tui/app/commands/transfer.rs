//! Transfer.
use super::*;

pub(in crate::alphacode_tui::tui::app) fn transfer_pause_message() -> String {
    "Transfer requested. Please pause after the current step, update the todo list if needed, and stop so work can continue in the transferred session."
        .to_string()
}

pub(super) fn transfer_active_messages(session: &crate::session::Session) -> Vec<Message> {
    let start = session
        .compaction
        .as_ref()
        .map(|state| state.compacted_count.min(session.messages.len()))
        .unwrap_or(0);
    session.messages[start..]
        .iter()
        .map(crate::session::StoredMessage::to_message)
        .collect()
}

pub(in crate::alphacode_tui::tui::app) fn create_transfer_session_from_parent(
    parent_session_id: &str,
    parent: &crate::session::Session,
    compaction: Option<crate::session::StoredCompactionState>,
) -> anyhow::Result<(String, String)> {
    let mut child = crate::session::Session::create(Some(parent_session_id.to_string()), None);
    child.messages.clear();
    child.compaction = compaction;
    child.working_dir = parent.working_dir.clone();
    child.model = parent.model.clone();
    child.provider_key = parent.provider_key.clone();
    child.subagent_model = parent.subagent_model.clone();
    child.improve_mode = parent.improve_mode;
    child.autoreview_enabled = parent.autoreview_enabled;
    child.autojudge_enabled = parent.autojudge_enabled;
    child.is_canary = parent.is_canary;
    child.testing_build = parent.testing_build.clone();
    child.status = crate::session::SessionStatus::Closed;
    child.provider_session_id = None;
    child.save()?;
    // Transfer inherits the parent's full todo state (todos, goals, plan,
    // gate observations) via the shared lifecycle helper, matching the
    // server-side transfer path.
    crate::todo::copy_session_state(parent_session_id, &child.id)?;
    Ok((child.id.clone(), child.display_name().to_string()))
}

pub(super) async fn prepare_transfer_session_local(
    parent: crate::session::Session,
    provider: std::sync::Arc<dyn crate::provider::Provider>,
) -> anyhow::Result<super::super::PreparedTransferSession> {
    let compaction = crate::compaction::build_transfer_compaction_state(
        provider,
        transfer_active_messages(&parent),
        parent.compaction.clone(),
    )
    .await?;
    let (session_id, session_name) =
        create_transfer_session_from_parent(parent.id.as_str(), &parent, compaction)?;
    Ok(super::super::PreparedTransferSession {
        session_id,
        session_name,
    })
}

pub(in crate::alphacode_tui::tui::app) fn start_local_transfer_prepare(
    app: &mut App,
) -> anyhow::Result<()> {
    if app.pending_local_transfer.is_some() {
        return Ok(());
    }

    let parent = app.session.clone();
    let provider = app.provider.fork();
    let (tx, rx) = std::sync::mpsc::channel();
    app.pending_local_transfer = Some(super::super::PendingLocalTransfer { receiver: rx });

    tokio::spawn(async move {
        let result = prepare_transfer_session_local(parent, provider).await;
        let _ = tx.send(result);
    });

    Ok(())
}

pub(in crate::alphacode_tui::tui::app) fn poll_local_transfer_prepare(app: &mut App) -> bool {
    let recv_result = {
        let Some(pending) = app.pending_local_transfer.as_ref() else {
            return false;
        };
        pending.receiver.try_recv()
    };

    match recv_result {
        Ok(result) => {
            app.pending_local_transfer = None;
            app.pending_transfer_request = false;
            match result {
                Ok(prepared) => {
                    let exe = super::super::launch_client_executable();
                    let cwd = crate::session::Session::load(&prepared.session_id)
                        .ok()
                        .and_then(|session| session.working_dir)
                        .map(std::path::PathBuf::from)
                        .filter(|path| path.is_dir())
                        .or_else(|| std::env::current_dir().ok())
                        .unwrap_or_else(|| std::path::PathBuf::from("."));
                    let socket = std::env::var("ALPHACODE_SOCKET").ok();
                    match super::super::spawn_in_new_terminal(
                        &exe,
                        &prepared.session_id,
                        &cwd,
                        socket.as_deref(),
                    ) {
                        Ok(true) => {
                            app.push_display_message(DisplayMessage::system(format!(
                                "↗ Transfer launched in {}.",
                                prepared.session_name
                            )));
                            app.set_status_notice("Transfer launched");
                        }
                        Ok(false) => {
                            app.push_display_message(DisplayMessage::system(format!(
                                "↗ Transfer session {} created.\n\nNo terminal was opened automatically. Resume manually:\n\n  alphacode --resume {}",
                                prepared.session_name, prepared.session_id
                            )));
                            app.set_status_notice("Transfer session created");
                        }
                        Err(error) => {
                            app.push_display_message(DisplayMessage::error(format!(
                                "Transfer session {} was created but failed to open a window: {}\n\nResume manually: alphacode --resume {}",
                                prepared.session_name, error, prepared.session_id
                            )));
                            app.set_status_notice("Transfer open failed");
                        }
                    }
                }
                Err(error) => {
                    app.push_display_message(DisplayMessage::error(format!(
                        "Failed to prepare transfer session: {}",
                        error
                    )));
                    app.set_status_notice("Transfer failed");
                }
            }
            true
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => false,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            app.pending_local_transfer = None;
            app.pending_transfer_request = false;
            app.push_display_message(DisplayMessage::error(
                "Transfer preparation failed before returning a result.".to_string(),
            ));
            app.set_status_notice("Transfer failed");
            true
        }
    }
}

pub(in crate::alphacode_tui::tui::app) fn maybe_begin_pending_local_transfer(
    app: &mut App,
) -> bool {
    if app.is_remote || app.is_processing || !app.pending_transfer_request {
        return false;
    }
    if app.pending_local_transfer.is_some() {
        return false;
    }

    match start_local_transfer_prepare(app) {
        Ok(()) => {
            app.push_display_message(DisplayMessage::system(
                "Preparing transferred session with compacted context...".to_string(),
            ));
            app.set_status_notice("Preparing transfer");
        }
        Err(error) => {
            app.pending_transfer_request = false;
            app.push_display_message(DisplayMessage::error(format!(
                "Failed to start transfer preparation: {}",
                error
            )));
            app.set_status_notice("Transfer failed");
        }
    }
    true
}

pub(in crate::alphacode_tui::tui::app) fn handle_transfer_command_local(app: &mut App) {
    if app.pending_transfer_request || app.pending_local_transfer.is_some() {
        app.push_display_message(DisplayMessage::system(
            "A transfer is already pending.".to_string(),
        ));
        app.set_status_notice("Transfer already pending");
        return;
    }

    app.pending_transfer_request = true;
    if app.is_processing {
        app.interleave_message = Some(transfer_pause_message());
        app.interleave_images.clear();
        app.push_display_message(DisplayMessage::system(
            "Queued /transfer. The current session will be asked to pause, then the compacted handoff will open in a new window."
                .to_string(),
        ));
        app.set_status_notice("Transfer queued after current turn");
    } else {
        let _ = maybe_begin_pending_local_transfer(app);
    }
}
