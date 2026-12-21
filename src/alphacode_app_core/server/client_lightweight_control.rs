use super::client_comm::{
    handle_comm_channel_members, handle_comm_list, handle_comm_list_channels, handle_comm_message,
    handle_comm_read, handle_comm_share, handle_comm_subscribe_channel,
    handle_comm_unsubscribe_channel,
};
use super::client_writer::write_direct_event;
use super::comm_await::{CommAwaitMembersContext, handle_comm_await_members};
use super::comm_control::{
    handle_comm_assign_next, handle_comm_assign_role, handle_comm_assign_task,
    handle_comm_task_control,
};
use super::comm_plan::{
    handle_comm_approve_plan, handle_comm_propose_plan, handle_comm_reject_plan,
};
use super::comm_session::{handle_comm_list_models, handle_comm_spawn, handle_comm_stop};
use super::comm_sync::{
    CommResyncPlanContext, handle_comm_plan_status, handle_comm_read_context,
    handle_comm_resync_plan, handle_comm_status, handle_comm_summary,
};
use super::{
    AwaitMembersRuntime, ChannelSubscriptions, ClientConnectionInfo, FileTouchService,
    SessionAgents, SessionInterruptQueues, SharedContext, SwarmEvent, SwarmMember,
    SwarmMutationRuntime, VersionedPlan, format_structured_completion_report, truncate_detail,
    update_member_status_with_report_tldr,
};
use crate::alphacode_app_core::config::SwarmSpawnMode;
use crate::alphacode_app_core::protocol::{Request, ServerEvent};
use crate::alphacode_app_core::provider::Provider;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};

/// Capacity of the bounded queue between the lightweight-control event
/// pump and the socket-writer task (C-1 residual).
///
/// Mirrors the per-client writer queue in `client_lifecycle`
/// (`CLIENT_EVENT_QUEUE_CAPACITY`): producers hold
/// `mpsc::UnboundedSender<ServerEvent>` — that type is baked into the
/// comm-handler signatures, so the inbox producers write to cannot be
/// re-typed from here. The pump spawned by
/// [`spawn_lightweight_event_pump`] sits between that inbox and this
/// bounded queue and owns the backpressure policy, so a stalled client
/// cannot accumulate an unbounded backlog of control responses in front
/// of the writer. A lightweight request normally produces a handful of
/// response events, so 64 is slack, not a limit healthy flow reaches.
///
/// Policy (same shape as the lifecycle pump):
/// * Updates a later event of the same kind supersedes (`ToolInput`
///   deltas, `TokenUsage`, `ConnectionPhase`, `StatusDetail`) are
///   *dropped* when the queue is full.
/// * Every other event is a control response the client is waiting on
///   and is *non-droppable*: the pump waits up to
///   [`LIGHTWEIGHT_EVENT_BLOCKED_TIMEOUT`] for room. If the queue stays
///   full the client is effectively dead, so the pump exits — dropping
///   the producer inbox (later producer sends fail, which producers
///   already tolerate with `let _ =`) and the writer queue (the writer
///   task ends) — instead of buffering forever or silently losing a
///   response.
///
/// For a healthy client the queue never fills and behaviour is
/// identical: events are forwarded in order, one task hop later.
const LIGHTWEIGHT_EVENT_QUEUE_CAPACITY: usize = 64;

/// How long the lightweight-control pump waits for room in the bounded
/// writer queue before treating the client as dead and disconnecting
/// its control stream. Matches the lifecycle pump's blocked timeout.
const LIGHTWEIGHT_EVENT_BLOCKED_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether `event` may be dropped when the bounded writer queue is full
/// because a later event of the same kind supersedes it. Same set as
/// the lifecycle pump; control responses are never droppable.
fn is_droppable_lightweight_event(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::ToolInput { .. }
            | ServerEvent::TokenUsage { .. }
            | ServerEvent::ConnectionPhase { .. }
            | ServerEvent::StatusDetail { .. }
    )
}

/// Pump task between the unbounded producer inbox and the bounded
/// writer queue; implements the policy documented at
/// [`LIGHTWEIGHT_EVENT_QUEUE_CAPACITY`]. Production passes
/// [`LIGHTWEIGHT_EVENT_BLOCKED_TIMEOUT`]; tests pass a short timeout so
/// the disconnect path stays fast and deterministic.
fn spawn_lightweight_event_pump(
    mut inbox_rx: mpsc::UnboundedReceiver<ServerEvent>,
    writer_tx: mpsc::Sender<ServerEvent>,
    blocked_timeout: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut dropped: u64 = 0;
        while let Some(event) = inbox_rx.recv().await {
            if is_droppable_lightweight_event(&event) {
                match writer_tx.try_send(event) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        dropped += 1;
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => break,
                }
                continue;
            }
            match tokio::time::timeout(blocked_timeout, writer_tx.send(event)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => break,
                Err(_) => {
                    crate::logging::warn(&format!(
                        "lightweight control pump: writer queue stayed full for {:?}; \
                         disconnecting control stream",
                        blocked_timeout
                    ));
                    break;
                }
            }
        }
        if dropped > 0 {
            crate::logging::warn(&format!(
                "lightweight control pump dropped {dropped} superseded event(s) \
                 behind a full writer queue"
            ));
        }
    })
}

pub(super) fn parse_swarm_spawn_mode(
    id: u64,
    spawn_mode: Option<String>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) -> Option<Option<SwarmSpawnMode>> {
    match spawn_mode {
        Some(value) => match SwarmSpawnMode::parse(&value) {
            Some(mode) => Some(Some(mode)),
            None => {
                let _ = client_event_tx.send(ServerEvent::Error {
                    id,
                    message: format!(
                        "Invalid spawn_mode '{value}'. Expected one of: visible, headless, inline, auto"
                    ),
                    retry_after_secs: None,
                });
                None
            }
        },
        None => Some(None),
    }
}

pub(super) struct LightweightControlContext<'a> {
    pub(super) sessions: &'a SessionAgents,
    pub(super) global_session_id: &'a Arc<RwLock<String>>,
    pub(super) provider_template: &'a Arc<dyn Provider>,
    pub(super) swarm_members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub(super) swarms_by_id: &'a Arc<RwLock<HashMap<String, HashSet<String>>>>,
    pub(super) shared_context: &'a Arc<RwLock<HashMap<String, HashMap<String, SharedContext>>>>,
    pub(super) swarm_plans: &'a Arc<RwLock<HashMap<String, VersionedPlan>>>,
    pub(super) swarm_coordinators: &'a Arc<RwLock<HashMap<String, String>>>,
    pub(super) file_touch: &'a FileTouchService,
    pub(super) channel_subscriptions: &'a ChannelSubscriptions,
    pub(super) channel_subscriptions_by_session: &'a ChannelSubscriptions,
    pub(super) client_connections: &'a Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    pub(super) event_history: &'a Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    pub(super) event_counter: &'a Arc<std::sync::atomic::AtomicU64>,
    pub(super) swarm_event_tx: &'a broadcast::Sender<SwarmEvent>,
    pub(super) mcp_pool: &'a Arc<crate::mcp::SharedMcpPool>,
    pub(super) soft_interrupt_queues: &'a SessionInterruptQueues,
    pub(super) shutdown_signals:
        &'a Arc<RwLock<HashMap<String, crate::alphacode_agent_runtime::InterruptSignal>>>,
    pub(super) await_members_runtime: &'a AwaitMembersRuntime,
    pub(super) swarm_mutation_runtime: &'a SwarmMutationRuntime,
}

pub(super) async fn handle_lightweight_control_request(
    request: Request,
    writer: Arc<Mutex<crate::transport::WriteHalf>>,
    context: LightweightControlContext<'_>,
) -> Result<()> {
    let LightweightControlContext {
        sessions,
        global_session_id,
        provider_template,
        swarm_members,
        swarms_by_id,
        shared_context,
        swarm_plans,
        swarm_coordinators,
        file_touch,
        channel_subscriptions,
        channel_subscriptions_by_session,
        client_connections,
        event_history,
        event_counter,
        swarm_event_tx,
        mcp_pool,
        soft_interrupt_queues,
        shutdown_signals,
        await_members_runtime,
        swarm_mutation_runtime,
    } = context;
    if let Request::Ping { id } = request {
        write_direct_event(&writer, &ServerEvent::Pong { id }).await?;
        return Ok(());
    }

    write_direct_event(&writer, &ServerEvent::Ack { id: request.id() }).await?;

    // Producers write to an unbounded inbox (their `UnboundedSender`
    // type is fixed by the comm-handler signatures); the pump bounds
    // what can pile up in front of the socket writer (see
    // LIGHTWEIGHT_EVENT_QUEUE_CAPACITY for the drop/disconnect policy).
    let (client_event_tx, client_event_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let (writer_event_tx, mut writer_event_rx) =
        mpsc::channel::<ServerEvent>(LIGHTWEIGHT_EVENT_QUEUE_CAPACITY);
    let pump_handle = spawn_lightweight_event_pump(
        client_event_rx,
        writer_event_tx,
        LIGHTWEIGHT_EVENT_BLOCKED_TIMEOUT,
    );
    let writer_clone = Arc::clone(&writer);
    let event_handle = tokio::spawn(async move {
        while let Some(event) = writer_event_rx.recv().await {
            if let Err(error) = write_direct_event(&writer_clone, &event).await {
                // Routine on client reload/disconnect; avoid dumping the full
                // event (an await response can embed whole completion reports).
                let event_desc = crate::logging::truncate_for_log(&format!("{:?}", event), 200);
                crate::logging::warn(&format!(
                    "lightweight control writer failed while sending {}: {}",
                    event_desc, error
                ));
                break;
            }
        }
    });

    match request {
        Request::DesktopCommand {
            id,
            action,
            session_id,
            value,
        } => {
            let result = super::desktop_control::execute(
                &action,
                session_id.as_deref(),
                value.as_deref(),
                sessions,
                client_connections,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                event_history,
                event_counter,
                swarm_event_tx,
                soft_interrupt_queues,
                shutdown_signals,
            )
            .await;
            let (ok, output) = match result {
                Ok(value) => (true, value.to_string()),
                Err(error) => (false, error.to_string()),
            };
            let _ = client_event_tx.send(ServerEvent::DebugResponse { id, ok, output });
        }
        Request::CommShare {
            id,
            session_id: req_session_id,
            key,
            value,
            append,
        } => {
            handle_comm_share(
                id,
                req_session_id,
                key,
                value,
                append,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                shared_context,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommRead {
            id,
            session_id: req_session_id,
            key,
        } => {
            handle_comm_read(
                id,
                req_session_id,
                key,
                &client_event_tx,
                swarm_members,
                shared_context,
            )
            .await;
        }
        Request::CommMessage {
            id,
            from_session,
            message,
            to_session,
            channel,
            delivery,
            wake,
            tldr,
        } => {
            handle_comm_message(
                id,
                from_session,
                message,
                to_session,
                channel,
                delivery,
                wake,
                tldr,
                &client_event_tx,
                sessions,
                soft_interrupt_queues,
                swarm_members,
                swarms_by_id,
                channel_subscriptions,
                event_history,
                event_counter,
                swarm_event_tx,
                client_connections,
            )
            .await;
        }
        Request::CommList {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_list(
                id,
                req_session_id,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                file_touch,
                sessions,
                client_connections,
            )
            .await;
        }
        Request::CommListChannels {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_list_channels(
                id,
                req_session_id,
                &client_event_tx,
                swarm_members,
                channel_subscriptions,
            )
            .await;
        }
        Request::CommChannelMembers {
            id,
            session_id: req_session_id,
            channel,
        } => {
            handle_comm_channel_members(
                id,
                req_session_id,
                channel,
                &client_event_tx,
                swarm_members,
                channel_subscriptions,
            )
            .await;
        }
        Request::CommProposePlan {
            id,
            session_id: req_session_id,
            items,
        } => {
            handle_comm_propose_plan(
                id,
                req_session_id,
                items,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                shared_context,
                swarm_plans,
                swarm_coordinators,
                sessions,
                soft_interrupt_queues,
                event_history,
                event_counter,
                swarm_event_tx,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommApprovePlan {
            id,
            session_id: req_session_id,
            proposer_session,
        } => {
            handle_comm_approve_plan(
                id,
                req_session_id,
                proposer_session,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                shared_context,
                swarm_plans,
                swarm_coordinators,
                sessions,
                soft_interrupt_queues,
                event_history,
                event_counter,
                swarm_event_tx,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommRejectPlan {
            id,
            session_id: req_session_id,
            proposer_session,
            reason,
        } => {
            handle_comm_reject_plan(
                id,
                req_session_id,
                proposer_session,
                reason,
                &client_event_tx,
                swarm_members,
                shared_context,
                swarm_coordinators,
                sessions,
                soft_interrupt_queues,
                event_history,
                event_counter,
                swarm_event_tx,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommSeedGraph {
            id,
            session_id: req_session_id,
            mode,
            nodes,
        } => {
            super::comm_graph::handle_comm_seed_graph(
                id,
                req_session_id,
                mode,
                nodes,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommExpandNode {
            id,
            session_id: req_session_id,
            node_id,
            children,
        } => {
            super::comm_graph::handle_comm_expand_node(
                id,
                req_session_id,
                node_id,
                children,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommCompleteNode {
            id,
            session_id: req_session_id,
            node_id,
            artifact_json,
        } => {
            super::comm_graph::handle_comm_complete_node(
                id,
                req_session_id,
                node_id,
                artifact_json,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommInjectGap {
            id,
            session_id: req_session_id,
            gate_id,
            nodes,
        } => {
            super::comm_graph::handle_comm_inject_gap(
                id,
                req_session_id,
                gate_id,
                nodes,
                &client_event_tx,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommSpawn {
            id,
            session_id: req_session_id,
            working_dir,
            initial_message,
            request_nonce,
            spawn_mode,
            model,
            effort,
            label,
        } => {
            let spawn_mode = match parse_swarm_spawn_mode(id, spawn_mode, &client_event_tx) {
                Some(spawn_mode) => spawn_mode,
                None => return Ok(()),
            };
            handle_comm_spawn(
                id,
                req_session_id,
                working_dir,
                initial_message,
                request_nonce,
                spawn_mode,
                model,
                effort,
                label,
                &client_event_tx,
                sessions,
                global_session_id,
                provider_template,
                swarm_members,
                swarms_by_id,
                swarm_coordinators,
                swarm_plans,
                channel_subscriptions,
                channel_subscriptions_by_session,
                event_history,
                event_counter,
                swarm_event_tx,
                mcp_pool,
                soft_interrupt_queues,
                swarm_mutation_runtime,
                client_connections,
            )
            .await;
        }
        Request::CommListModels {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_list_models(id, &req_session_id, sessions, provider_template, |event| {
                let _ = client_event_tx.send(event);
            })
            .await;
        }
        Request::CommStop {
            id,
            session_id: req_session_id,
            target_session,
            force,
        } => {
            handle_comm_stop(
                id,
                req_session_id,
                target_session,
                force.unwrap_or(false),
                &client_event_tx,
                sessions,
                swarm_members,
                swarms_by_id,
                swarm_coordinators,
                swarm_plans,
                channel_subscriptions,
                channel_subscriptions_by_session,
                event_history,
                event_counter,
                swarm_event_tx,
                soft_interrupt_queues,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommAssignRole {
            id,
            session_id: req_session_id,
            target_session,
            role,
        } => {
            handle_comm_assign_role(
                id,
                req_session_id,
                target_session,
                role,
                &client_event_tx,
                sessions,
                swarm_members,
                swarms_by_id,
                swarm_coordinators,
                swarm_plans,
                event_history,
                event_counter,
                swarm_event_tx,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommSummary {
            id,
            session_id: req_session_id,
            target_session,
            limit,
        } => {
            handle_comm_summary(
                id,
                req_session_id,
                target_session,
                limit,
                sessions,
                swarm_members,
                &client_event_tx,
            )
            .await;
        }
        Request::CommStatus {
            id,
            session_id: req_session_id,
            target_session,
        } => {
            handle_comm_status(
                id,
                req_session_id,
                target_session,
                sessions,
                swarm_members,
                client_connections,
                file_touch,
                &client_event_tx,
            )
            .await;
        }
        Request::CommReport {
            id,
            session_id: req_session_id,
            status,
            message,
            validation,
            follow_up,
            tldr,
        } => {
            let status = status.unwrap_or_else(|| "ready".to_string());
            let report = format_structured_completion_report(
                &message,
                validation.as_deref(),
                follow_up.as_deref(),
            );
            let detail = Some(truncate_detail(&message, 160));
            update_member_status_with_report_tldr(
                &req_session_id,
                &status,
                detail,
                Some(report.clone()),
                tldr,
                swarm_members,
                swarms_by_id,
                Some(event_history),
                Some(event_counter),
                Some(swarm_event_tx),
            )
            .await;
            let _ = client_event_tx.send(ServerEvent::CommReportResponse {
                id,
                status,
                message: "Report recorded and delivered to the coordinator when applicable."
                    .to_string(),
            });
        }
        Request::CommPlanStatus {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_plan_status(
                id,
                req_session_id,
                swarm_members,
                swarm_plans,
                &client_event_tx,
            )
            .await;
        }
        Request::CommReadContext {
            id,
            session_id: req_session_id,
            target_session,
        } => {
            handle_comm_read_context(
                id,
                req_session_id,
                target_session,
                sessions,
                swarm_members,
                &client_event_tx,
            )
            .await;
        }
        Request::CommResyncPlan {
            id,
            session_id: req_session_id,
        } => {
            handle_comm_resync_plan(
                id,
                req_session_id,
                &CommResyncPlanContext {
                    client_event_tx: &client_event_tx,
                    swarm_members,
                    swarms_by_id,
                    swarm_plans,
                    swarm_coordinators,
                    event_history,
                    event_counter,
                    swarm_event_tx,
                },
            )
            .await;
        }
        Request::CommAssignTask {
            id,
            session_id: req_session_id,
            target_session,
            task_id,
            message,
        } => {
            handle_comm_assign_task(
                id,
                req_session_id,
                target_session,
                task_id,
                message,
                &client_event_tx,
                sessions,
                soft_interrupt_queues,
                client_connections,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommAssignNext {
            id,
            session_id: req_session_id,
            target_session,
            working_dir,
            prefer_spawn,
            spawn_if_needed,
            message,
            model,
            effort,
        } => {
            handle_comm_assign_next(
                id,
                req_session_id,
                target_session,
                working_dir,
                prefer_spawn,
                spawn_if_needed,
                message,
                model,
                effort,
                &client_event_tx,
                sessions,
                global_session_id,
                provider_template,
                soft_interrupt_queues,
                client_connections,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
                mcp_pool,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommTaskControl {
            id,
            session_id: req_session_id,
            action,
            task_id,
            target_session,
            message,
        } => {
            handle_comm_task_control(
                id,
                req_session_id,
                action,
                task_id,
                target_session,
                message,
                &client_event_tx,
                sessions,
                soft_interrupt_queues,
                client_connections,
                swarm_members,
                swarms_by_id,
                swarm_plans,
                swarm_coordinators,
                event_history,
                event_counter,
                swarm_event_tx,
                swarm_mutation_runtime,
            )
            .await;
        }
        Request::CommSubscribeChannel {
            id,
            session_id: req_session_id,
            channel,
        } => {
            handle_comm_subscribe_channel(
                id,
                req_session_id,
                channel,
                &client_event_tx,
                swarm_members,
                channel_subscriptions,
                channel_subscriptions_by_session,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommUnsubscribeChannel {
            id,
            session_id: req_session_id,
            channel,
        } => {
            handle_comm_unsubscribe_channel(
                id,
                req_session_id,
                channel,
                &client_event_tx,
                swarm_members,
                channel_subscriptions,
                channel_subscriptions_by_session,
                event_history,
                event_counter,
                swarm_event_tx,
            )
            .await;
        }
        Request::CommAwaitMembers {
            id,
            session_id: req_session_id,
            target_status,
            session_ids: requested_ids,
            mode,
            timeout_secs,
            background,
            notify,
            wake,
        } => {
            handle_comm_await_members(
                id,
                req_session_id,
                target_status,
                requested_ids,
                mode,
                timeout_secs,
                background,
                notify,
                wake,
                CommAwaitMembersContext {
                    client_event_tx: &client_event_tx,
                    swarm_members,
                    swarms_by_id,
                    swarm_event_tx,
                    await_members_runtime,
                },
            )
            .await;
        }
        other => {
            let _ = client_event_tx.send(ServerEvent::Error {
                id: other.id(),
                message: "unsupported lightweight control request".to_string(),
                retry_after_secs: None,
            });
        }
    }

    drop(client_event_tx);
    // The pump ends once every producer clone is gone and the bounded
    // queue has drained into the writer; awaiting both preserves the
    // previous guarantee that responses are flushed before returning.
    let _ = pump_handle.await;
    let _ = event_handle.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ack(id: u64) -> ServerEvent {
        ServerEvent::Ack { id }
    }

    #[tokio::test]
    async fn pump_forwards_events_in_order_and_flushes_on_producer_close() {
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, mut writer_rx) = mpsc::channel::<ServerEvent>(2);
        let pump = spawn_lightweight_event_pump(inbox_rx, writer_tx, Duration::from_secs(5));
        for id in 0..5 {
            inbox_tx.send(ack(id)).unwrap();
        }
        drop(inbox_tx);
        let mut seen = Vec::new();
        while let Some(event) = writer_rx.recv().await {
            if let ServerEvent::Ack { id } = event {
                seen.push(id);
            }
        }
        pump.await.unwrap();
        assert_eq!(seen, vec![0, 1, 2, 3, 4]);
    }

    #[tokio::test]
    async fn pump_drops_superseded_events_behind_a_full_queue() {
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, mut writer_rx) = mpsc::channel::<ServerEvent>(1);
        writer_tx.try_send(ack(99)).unwrap();
        let pump = spawn_lightweight_event_pump(inbox_rx, writer_tx, Duration::from_secs(1));
        // Droppable: queue is full, so this is dropped, not queued.
        inbox_tx
            .send(ServerEvent::StatusDetail {
                detail: "stale".to_string(),
            })
            .unwrap();
        // Let the pump observe the full writer queue before the receiver
        // drains it; otherwise scheduler order can make the stale event fit.
        tokio::task::yield_now().await;
        // Non-droppable control response behind it must still arrive
        // once the writer drains; it must not be lost with the drop.
        inbox_tx.send(ack(1)).unwrap();
        drop(inbox_tx);
        assert!(matches!(
            writer_rx.recv().await,
            Some(ServerEvent::Ack { id: 99 })
        ));
        assert!(matches!(
            writer_rx.recv().await,
            Some(ServerEvent::Ack { id: 1 })
        ));
        assert!(writer_rx.recv().await.is_none());
        pump.await.unwrap();
    }

    #[tokio::test]
    async fn pump_disconnects_when_non_droppable_event_stays_blocked() {
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, _writer_rx) = mpsc::channel::<ServerEvent>(1);
        writer_tx.try_send(ack(99)).unwrap();
        let pump = spawn_lightweight_event_pump(inbox_rx, writer_tx, Duration::from_millis(50));
        inbox_tx.send(ack(1)).unwrap();
        // Queue never drains: after the blocked timeout the pump exits
        // and drops the inbox, so later producer sends fail instead of
        // buffering without bound.
        tokio::time::timeout(Duration::from_secs(5), pump)
            .await
            .expect("pump must disconnect behind a stalled writer")
            .unwrap();
        assert!(inbox_tx.send(ack(2)).is_err());
    }
}
