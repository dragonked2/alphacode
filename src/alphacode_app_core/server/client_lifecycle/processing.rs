//! Processing.
use super::*;

pub(super) async fn start_processing_message(
    message: ProcessingMessage,
    client_session_id: &str,
    state: &mut ProcessingState<'_>,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    processing_done_tx: &mpsc::Sender<(u64, Result<()>, Option<String>)>,
    swarm: &SwarmStatusRefs<'_>,
) {
    let ProcessingMessage {
        id,
        content,
        images,
        system_reminder,
    } = message;
    if server_reload_starting() {
        crate::logging::info(&format!(
            "Rejecting new message for session {} because server reload is starting",
            client_session_id
        ));
        let _ = client_event_tx.send(ServerEvent::Reloading { new_socket: None });
        return;
    }

    if *state.client_is_processing {
        let _ = client_event_tx.send(ServerEvent::Error {
            id,
            message: "Already processing a message".to_string(),
            retry_after_secs: None,
        });
        return;
    }

    *state.client_is_processing = true;
    *state.message_id = Some(id);
    *state.session_id = Some(client_session_id.to_string());

    if let Some(reminder) = system_reminder.as_deref()
        && let Err(error) = super::super::reload_recovery::mark_delivered_if_matching_continuation(
            client_session_id,
            reminder,
            "client_message_accepted",
        )
    {
        crate::logging::warn(&format!(
            "Failed to mark reload recovery intent delivered for accepted message session={} id={}: {}",
            client_session_id, id, error
        ));
    }

    update_member_status(
        client_session_id,
        "running",
        Some(truncate_detail(&content, 120)),
        swarm.members,
        swarm.swarms_by_id,
        Some(swarm.event_history),
        Some(swarm.event_counter),
        Some(swarm.event_tx),
    )
    .await;

    let agent_ref = Arc::clone(agent);
    let agent = Arc::clone(agent);
    let members = Arc::clone(swarm.members);
    let fallback_tx = client_event_tx.clone();
    let session_id = client_session_id.to_string();
    let done_tx = processing_done_tx.clone();
    let generation_id = uuid::Uuid::new_v4();
    crate::logging::info(&format!(
        "Starting generation {generation_id} session={session_id} request={id}"
    ));
    *state.task = Some(tokio::spawn(async move {
        let mut agent = agent.lock().await;
        let start_message_index = agent.message_count();
        let relay = TurnEventRelay::new(&members, &session_id, Some(&fallback_tx));
        let result = relay
            .run(&mut agent, &content, images, system_reminder)
            .await;
        let completion_report = if result.is_ok() {
            agent.latest_assistant_text_after(start_message_index)
        } else {
            None
        };
        // N-1: inference-generated titles are opt-in
        // (`features.ai_session_titles`); by default the title is derived
        // locally below and no provider call is made for it.
        let auto_title_input =
            if result.is_ok() && super::super::auto_title::ai_session_titles_opted_in() {
                super::super::auto_title::prepare_auto_title_input(
                    &agent,
                    &content,
                    completion_report.as_deref(),
                )
            } else {
                None
            };
        let turn_succeeded = result.is_ok();
        let (outcome, terminal_event) = turn_terminal_event(id, &result);
        crate::logging::info(&format!(
            "Finished generation {generation_id} session={session_id} request={id} outcome={outcome}"
        ));
        // Keep the agent lock until the terminal event is enqueued for all
        // attachments. A replacement turn can only publish after this.
        relay.send(terminal_event).await;
        drop(agent);
        // Bounded queue (W-05): the receiver is this connection's own main
        // loop, which drains one completion per turn, so awaiting room can
        // only block while that loop is itself busy — never indefinitely.
        let _ = done_tx.send((id, result, completion_report)).await;
        if let Some(title_input) = auto_title_input {
            super::super::auto_title::spawn_background_auto_title(
                agent_ref,
                session_id,
                members,
                fallback_tx,
                title_input,
            );
        } else if turn_succeeded {
            super::super::auto_title::spawn_local_auto_title(
                agent_ref,
                session_id,
                members,
                fallback_tx,
                content.clone(),
            );
        }
    }));
}

/// Owns a turn's event delivery while the caller holds the session's agent
/// lock. Earlier turns drain before later turns can publish to the session.
pub(in crate::alphacode_app_core::server) struct TurnEventRelay<'a> {
    pub(super) members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub(super) session_id: &'a str,
    pub(super) fallback_tx: Option<&'a mpsc::UnboundedSender<ServerEvent>>,
}

impl<'a> TurnEventRelay<'a> {
    pub(in crate::alphacode_app_core::server) fn new(
        members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
        session_id: &'a str,
        fallback_tx: Option<&'a mpsc::UnboundedSender<ServerEvent>>,
    ) -> Self {
        Self {
            members,
            session_id,
            fallback_tx,
        }
    }

    pub(in crate::alphacode_app_core::server) async fn send(&self, event: ServerEvent) {
        if let Some(fallback_tx) = self.fallback_tx {
            if super::super::state::fanout_session_event(
                self.members,
                self.session_id,
                event.clone(),
            )
            .await
                == 0
            {
                let _ = fallback_tx.send(event);
            }
        } else {
            super::super::state::fanout_session_event(self.members, self.session_id, event).await;
        }
    }

    pub(in crate::alphacode_app_core::server) async fn run(
        &self,
        agent: &mut Agent,
        content: &str,
        images: Vec<(String, String)>,
        system_reminder: Option<String>,
    ) -> Result<()> {
        let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
        let result = {
            // A panicking turn is recovered into an error event below, so
            // suppress panic output per poll: the crash hook must not mark
            // the session crashed for a panic this boundary handles.
            let turn = crate::alphacode_core::panic_util::catch_unwind_suppressed(
                process_locked_message_streaming_mpsc(
                    agent,
                    content,
                    images,
                    system_reminder,
                    stream_tx,
                ),
            );
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    result = &mut turn => break result,
                    Some(event) = stream_rx.recv() => self.send(event).await,
                }
            }
        };
        // Close before draining so a producer that retained its sender cannot
        // publish anything after this turn's terminal event.
        stream_rx.close();
        while let Some(event) = stream_rx.recv().await {
            self.send(event).await;
        }
        match result {
            Ok(result) => result,
            Err(payload) => {
                let message = if let Some(text) = payload.downcast_ref::<&str>() {
                    *text
                } else if let Some(text) = payload.downcast_ref::<String>() {
                    text.as_str()
                } else {
                    "unknown panic"
                };
                Err(anyhow::anyhow!("Processing task panicked: {message}"))
            }
        }
    }
}

pub(in crate::alphacode_app_core::server) fn turn_terminal_event(
    id: u64,
    result: &Result<()>,
) -> (&'static str, ServerEvent) {
    match result {
        Ok(()) => ("completed", ServerEvent::Done { id }),
        Err(error) if error.is::<crate::agent::TurnInterrupted>() => {
            ("interrupted", ServerEvent::Interrupted)
        }
        Err(error) => (
            "failed",
            ServerEvent::Error {
                id,
                message: crate::util::format_error_chain(error),
                retry_after_secs: error
                    .downcast_ref::<StreamError>()
                    .and_then(|stream_error| stream_error.retry_after_secs)
                    .or_else(|| {
                        crate::alphacode_provider_core::retry_after::retry_after_from_error(error)
                            .map(|delay| {
                                delay
                                    .as_secs()
                                    .saturating_add(u64::from(delay.subsec_nanos() > 0))
                            })
                            .filter(|seconds| *seconds > 0)
                    }),
            },
        ),
    }
}

pub(super) async fn cancel_processing_message(
    state: &mut ProcessingState<'_>,
    session_control: &SessionControlHandle,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    swarm: &SwarmStatusRefs<'_>,
    request_id: Option<u64>,
    request_decoded_at: Option<Instant>,
) {
    let cancel_start = Instant::now();
    let session_label = state
        .session_id
        .as_deref()
        .unwrap_or(session_control.session_id.as_str())
        .to_string();
    crate::logging::info(&format!(
        "SERVER_INTERRUPT_CANCEL_RECEIVED request_id={:?} session={} control_session={} client_processing={} message_id={:?} has_task={} decoded_age_ms={:?}",
        request_id,
        session_label,
        session_control.session_id,
        *state.client_is_processing,
        *state.message_id,
        state.task.is_some(),
        request_decoded_at.map(|instant| instant.elapsed().as_millis())
    ));
    if let Some(mut handle) = state.task.take() {
        if handle.is_finished() {
            crate::logging::info(&format!(
                "SERVER_INTERRUPT_CANCEL_IGNORED_FINISHED request_id={:?} session={} message_id={:?} total_ms={}",
                request_id,
                session_label,
                *state.message_id,
                cancel_start.elapsed().as_millis()
            ));
            *state.task = Some(handle);
            return;
        }
        let cancel_epoch = session_control.request_cancel();
        crate::logging::info(&format!(
            "SERVER_INTERRUPT_CANCEL_SIGNALLED request_id={:?} session={} message_id={:?} wait_ms=500",
            request_id, session_label, *state.message_id
        ));
        let emit_interrupted = match tokio::time::timeout(Duration::from_millis(500), &mut handle)
            .await
        {
            Ok(Ok(())) => false,
            Ok(Err(_)) => true,
            Err(_) => {
                handle.abort();
                match tokio::time::timeout(Duration::from_secs(2), handle).await {
                    Ok(join_result) => join_result.is_err(),
                    Err(_) => {
                        crate::logging::warn(&format!(
                            "Timed out waiting for cancelled generation in session {session_label} to stop"
                        ));
                        true
                    }
                }
            }
        };
        // Only clear the cancel we fired: a newer cancel (repeated Esc, jade
        // relay, another connection) must not be erased before its target
        // observes it (issue #428).
        session_control.reset_cancel_if_epoch(cancel_epoch);
        *state.task = None;
        *state.client_is_processing = false;
        if let Some(session_id) = state.session_id.take() {
            update_member_status(
                &session_id,
                "stopped",
                Some("cancelled".to_string()),
                swarm.members,
                swarm.swarms_by_id,
                Some(swarm.event_history),
                Some(swarm.event_counter),
                Some(swarm.event_tx),
            )
            .await;
        }
        state.message_id.take();
        if emit_interrupted {
            TurnEventRelay::new(swarm.members, &session_label, Some(client_event_tx))
                .send(ServerEvent::Interrupted)
                .await;
        }
    } else {
        crate::logging::warn(&format!(
            "SERVER_INTERRUPT_CANCEL_NO_LOCAL_TASK request_id={:?} session={} control_session={} client_processing={} message_id={:?}; signalling session cancel handle anyway",
            request_id,
            session_label,
            session_control.session_id,
            *state.client_is_processing,
            *state.message_id
        ));
        let cancel_epoch = session_control.request_cancel();
        let reset_control = session_control.clone();
        tokio::spawn(async move {
            // The running turn is not owned by this connection (post-reload
            // recovery, server-initiated turn, or attach), so we cannot await
            // it. Clear the flag later so the *next* turn is not aborted by a
            // stale cancel, but only if no newer cancel fired in the meantime:
            // an unconditional reset here used to erase rapid repeated Esc
            // cancels before the busy turn observed them (issue #428).
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            reset_control.reset_cancel_if_epoch(cancel_epoch);
        });
        *state.client_is_processing = false;
        let status_session_id = state
            .session_id
            .take()
            .unwrap_or_else(|| session_control.session_id.clone());
        update_member_status(
            &status_session_id,
            "stopped",
            Some("cancelled".to_string()),
            swarm.members,
            swarm.swarms_by_id,
            Some(swarm.event_history),
            Some(swarm.event_counter),
            Some(swarm.event_tx),
        )
        .await;
        state.message_id.take();
    }
}

pub(super) fn try_available_models_snapshot(agent: &Arc<Mutex<Agent>>) -> Option<String> {
    let event = try_available_models_updated_event(agent)?;
    Some(available_models_dedup_key(&event))
}

/// Build a names-only copy of an `AvailableModelsUpdated` event by dropping the
/// per-model route expansion. Used when the fully-routed frame exceeds the live
/// update size cap so clients still receive fresh model names.
pub(super) fn names_only_available_models_event(event: &ServerEvent) -> Option<ServerEvent> {
    let ServerEvent::AvailableModelsUpdated {
        provider_name,
        provider_model,
        available_models,
        ..
    } = event
    else {
        return None;
    };
    Some(ServerEvent::AvailableModelsUpdated {
        provider_name: provider_name.clone(),
        provider_model: provider_model.clone(),
        available_models: available_models.clone(),
        available_model_routes: Vec::new(),
    })
}

pub(super) fn queue_soft_interrupt(
    id: u64,
    content: String,
    images: Vec<(String, String)>,
    urgent: bool,
    source: SoftInterruptSource,
    session_control: &SessionControlHandle,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let content_bytes = content.len();
    let content_chars = content.chars().count();
    crate::logging::info(&format!(
        "SERVER_SOFT_INTERRUPT_QUEUE_REQUEST id={} session={} source={:?} urgent={} content_bytes={} content_chars={}",
        id, session_control.session_id, source, urgent, content_bytes, content_chars
    ));
    let queued = session_control.queue_soft_interrupt(content, images, urgent, source);
    let ack_queued = client_event_tx.send(ServerEvent::Ack { id }).is_ok();
    crate::logging::info(&format!(
        "SERVER_SOFT_INTERRUPT_QUEUE_RESULT id={} session={} queued={} ack_queued={}",
        id, session_control.session_id, queued, ack_queued
    ));
}

pub(super) fn clear_soft_interrupts(
    id: u64,
    session_id: &str,
    session_control: &SessionControlHandle,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    crate::logging::info(&format!(
        "SERVER_SOFT_INTERRUPT_CLEAR_REQUEST id={} session={} control_session={}",
        id, session_id, session_control.session_id
    ));
    session_control.clear_soft_interrupts();
    let persisted_clear = match crate::soft_interrupt_store::clear(session_id) {
        Ok(()) => true,
        Err(err) => {
            crate::logging::warn(&format!(
                "SERVER_SOFT_INTERRUPT_CLEAR_PERSISTED_FAILED id={} session={} error={}",
                id, session_id, err
            ));
            false
        }
    };
    let ack_queued = client_event_tx.send(ServerEvent::Ack { id }).is_ok();
    crate::logging::info(&format!(
        "SERVER_SOFT_INTERRUPT_CLEAR_RESULT id={} session={} persisted_clear={} ack_queued={}",
        id, session_id, persisted_clear, ack_queued
    ));
}

pub(super) fn move_tool_to_background(
    id: u64,
    session_control: &SessionControlHandle,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    crate::logging::info(&format!(
        "SERVER_BACKGROUND_TOOL_REQUEST id={} session={}",
        id, session_control.session_id
    ));
    let signalled = session_control.request_background_current_tool();
    let ack_queued = client_event_tx.send(ServerEvent::Ack { id }).is_ok();
    crate::logging::info(&format!(
        "SERVER_BACKGROUND_TOOL_RESULT id={} session={} signalled={} ack_queued={}",
        id, session_control.session_id, signalled, ack_queued
    ));
}

/// Process a message and stream events (mpsc channel - per-client)
pub(in crate::alphacode_app_core::server) async fn process_message_streaming_mpsc(
    agent: Arc<Mutex<Agent>>,
    content: &str,
    images: Vec<(String, String)>,
    system_reminder: Option<String>,
    event_tx: tokio::sync::mpsc::UnboundedSender<ServerEvent>,
) -> Result<()> {
    let mut agent = agent.lock().await;
    process_locked_message_streaming_mpsc(&mut agent, content, images, system_reminder, event_tx)
        .await
}

pub(super) async fn process_locked_message_streaming_mpsc(
    agent: &mut Agent,
    content: &str,
    images: Vec<(String, String)>,
    system_reminder: Option<String>,
    event_tx: mpsc::UnboundedSender<ServerEvent>,
) -> Result<()> {
    let session_id = agent.session_id().to_string();
    let result = agent
        .run_once_streaming_mpsc(content, images, system_reminder, event_tx)
        .await;
    if result.is_ok() {
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "turn_completed",
                "message_turn_finished",
            )
            .with_session_id(session_id)
            .force_attribution(),
        );
        crate::process_memory::release_retained_heap_debounced(
            "server_turn_completed",
            std::time::Duration::from_secs(30),
        );
    }
    result
}
