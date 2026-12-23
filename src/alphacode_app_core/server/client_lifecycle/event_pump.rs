//! Event pump.
use super::*;

/// Whether `event` may be dropped when the bounded writer queue is full
/// because a later event of the same kind supersedes it. Token deltas are
/// not listed here: they are coalesced instead (see the pump).
/// `TokenUsage` is deliberately not droppable: it is the accounting record
/// clients reconcile against, it is emitted rarely, and a later usage event
/// does not necessarily supersede an earlier one (per-request figures), so
/// dropping it behind a full queue silently corrupted client totals.
pub(super) fn is_droppable_client_event(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::ToolInput { .. }
            | ServerEvent::ConnectionPhase { .. }
            | ServerEvent::StatusDetail { .. }
    )
}

/// Forward one non-droppable event, waiting up to `blocked_timeout` for
/// room. Returns `false` when the client should be considered
/// disconnected (queue stayed full or closed). Production passes
/// [`CLIENT_EVENT_BLOCKED_TIMEOUT`]; tests pass a short timeout so the
/// disconnect path stays fast and deterministic.
pub(super) async fn send_client_event_blocking(
    event_tx: &mpsc::Sender<ServerEvent>,
    event: ServerEvent,
    client_connection_id: &str,
    blocked_timeout: Duration,
) -> bool {
    match tokio::time::timeout(blocked_timeout, event_tx.send(event)).await {
        Ok(Ok(())) => true,
        Ok(Err(_)) => false,
        Err(_) => {
            crate::logging::warn(&format!(
                "event pump for connection {}: writer queue stayed full for {:?}; disconnecting event stream",
                client_connection_id, blocked_timeout
            ));
            false
        }
    }
}

/// Try to flush the contiguous pending delta. A full queue retains it for
/// coalescing; a closed queue disconnects the pump.
pub(super) fn try_flush_pending_delta(
    event_tx: &mpsc::Sender<ServerEvent>,
    pending: &mut Option<ServerEvent>,
) -> bool {
    let Some(event) = pending.take() else {
        return true;
    };
    match event_tx.try_send(event) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(event)) => {
            *pending = Some(event);
            true
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

/// Pump task between the unbounded producer inbox and the bounded writer
/// queue; implements the policy documented at
/// [`CLIENT_EVENT_QUEUE_CAPACITY`]. Only adjacent deltas of the same kind
/// coalesce: a reasoning/text transition or significant event is an ordering
/// boundary, so later activity can never overtake buffered output.
pub(super) fn spawn_client_event_pump(
    mut inbox_rx: mpsc::UnboundedReceiver<ServerEvent>,
    event_tx: mpsc::Sender<ServerEvent>,
    client_connection_id: String,
    blocked_timeout: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut pending: Option<ServerEvent> = None;
        let mut dropped: u64 = 0;
        loop {
            let event = if pending.is_some() {
                // A pending tail must wake when the writer recovers even if
                // the producer sends nothing else. Waiting only on inbox_rx
                // strands the final delta until the next provider event.
                tokio::select! {
                    permit = event_tx.reserve() => {
                        match permit {
                            Ok(permit) => {
                                if let Some(tail) = pending.take() { permit.send(tail); }
                            },
                            Err(_) => break,
                        }
                        continue;
                    }
                    event = inbox_rx.recv() => event,
                }
            } else {
                inbox_rx.recv().await
            };
            let Some(event) = event else {
                // Producer shutdown is not permission to discard the tail.
                // Give the live writer the same bounded recovery window as
                // every other non-droppable event before disconnecting.
                if let Some(tail) = pending.take() {
                    let _ = send_client_event_blocking(
                        &event_tx,
                        tail,
                        &client_connection_id,
                        blocked_timeout,
                    )
                    .await;
                }
                break;
            };

            if matches!(
                event,
                ServerEvent::TextDelta { .. } | ServerEvent::ReasoningDelta { .. }
            ) {
                let same_kind = matches!(
                    (&pending, &event),
                    (
                        Some(ServerEvent::TextDelta { .. }),
                        ServerEvent::TextDelta { .. }
                    ) | (
                        Some(ServerEvent::ReasoningDelta { .. }),
                        ServerEvent::ReasoningDelta { .. }
                    )
                );
                if same_kind {
                    let merged = match (&mut pending, &event) {
                        (
                            Some(ServerEvent::TextDelta { text: buffered }),
                            ServerEvent::TextDelta { text },
                        )
                        | (
                            Some(ServerEvent::ReasoningDelta { text: buffered }),
                            ServerEvent::ReasoningDelta { text },
                        ) => {
                            buffered.push_str(text);
                            true
                        }
                        _ => false,
                    };
                    if !merged {
                        // Defensive: `same_kind` said these merge but the
                        // shapes did not line up. Flush the buffered delta
                        // and keep the new one pending rather than panicking
                        // the pump (and losing the client's whole stream).
                        if let Some(previous) = pending.take()
                            && !send_client_event_blocking(
                                &event_tx,
                                previous,
                                &client_connection_id,
                                blocked_timeout,
                            )
                            .await
                        {
                            break;
                        }
                        pending = Some(event);
                    }
                } else {
                    if let Some(previous) = pending.take()
                        && !send_client_event_blocking(
                            &event_tx,
                            previous,
                            &client_connection_id,
                            blocked_timeout,
                        )
                        .await
                    {
                        break;
                    }
                    pending = Some(event);
                }
                let pending_bytes = match &pending {
                    Some(
                        ServerEvent::TextDelta { text } | ServerEvent::ReasoningDelta { text },
                    ) => text.len(),
                    _ => 0,
                };
                if pending_bytes > MAX_COALESCED_DELTA_BYTES {
                    if let Some(tail) = pending.take()
                        && !send_client_event_blocking(
                            &event_tx,
                            tail,
                            &client_connection_id,
                            blocked_timeout,
                        )
                        .await
                    {
                        break;
                    }
                } else if !try_flush_pending_delta(&event_tx, &mut pending) {
                    break;
                }
                continue;
            }

            if !try_flush_pending_delta(&event_tx, &mut pending) {
                break;
            }
            let droppable = is_droppable_client_event(&event);
            if !droppable
                && let Some(previous) = pending.take()
                && !send_client_event_blocking(
                    &event_tx,
                    previous,
                    &client_connection_id,
                    blocked_timeout,
                )
                .await
            {
                break;
            }
            // A supersedable event behind pending output is dropped rather
            // than allowed to overtake that output if a slot opens mid-step.
            let sent = if pending.is_some() {
                Err(mpsc::error::TrySendError::Full(event))
            } else {
                event_tx.try_send(event)
            };
            match sent {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) if droppable => {
                    dropped += 1;
                    if dropped % 100 == 1 {
                        crate::logging::warn(&format!(
                            "event pump for connection {}: dropped {} superseded events behind a full writer queue",
                            client_connection_id, dropped
                        ));
                    }
                }
                Err(mpsc::error::TrySendError::Full(event)) => {
                    if !send_client_event_blocking(
                        &event_tx,
                        event,
                        &client_connection_id,
                        blocked_timeout,
                    )
                    .await
                    {
                        break;
                    }
                }
                Err(mpsc::error::TrySendError::Closed(_)) => break,
            }
        }
    })
}
