use super::available_models_dedup::available_models_dedup_key;
use super::client_actions::{
    AgentTaskContext, NotifySessionContext, handle_agent_task, handle_compact, handle_input_shell,
    handle_notify_session, handle_rename_session, handle_run_subagent, handle_set_feature,
    handle_set_subagent_model, handle_split, handle_stdin_response, handle_transfer,
    handle_trigger_memory_extraction,
};
use super::client_comm::{
    handle_comm_channel_members, handle_comm_list, handle_comm_list_channels, handle_comm_message,
    handle_comm_read, handle_comm_share, handle_comm_subscribe_channel,
    handle_comm_unsubscribe_channel,
};
use super::client_disconnect_cleanup::cleanup_client_connection;
use super::client_lifecycle_logging::{
    ServerRequestLifecycleFields, interrupt_request_log_fields, request_payload_summary,
    request_type_from_line, request_type_is_read_only, server_request_lifecycle_fields,
};
use super::client_lightweight_control::{
    LightweightControlContext, handle_lightweight_control_request, parse_swarm_spawn_mode,
};
use super::client_session::{
    handle_clear_session, handle_reload, handle_resume_session, handle_subscribe,
};
use super::client_state::{
    handle_get_compacted_history, handle_get_history, handle_get_model_catalog,
    handle_get_session_transcript, handle_get_state,
};
use super::client_writer::write_direct_event;
use super::comm_await::{CommAwaitMembersContext, handle_comm_await_members};
use super::comm_control::{
    handle_client_debug_command, handle_client_debug_response, handle_comm_assign_next,
    handle_comm_assign_role, handle_comm_assign_task, handle_comm_task_control,
};
use super::comm_plan::{
    handle_comm_approve_plan, handle_comm_propose_plan, handle_comm_reject_plan,
};
use super::comm_session::{handle_comm_spawn, handle_comm_stop, sync_hook_client_env};
use super::comm_sync::{
    CommResyncPlanContext, handle_comm_plan_status, handle_comm_read_context,
    handle_comm_resync_plan, handle_comm_status, handle_comm_summary,
};
use super::frame_reader::{FrameRead, FrameReader, MAX_CLIENT_FRAME_BYTES};
use super::provider_control::{
    handle_cycle_model, handle_notify_auth_changed, handle_refresh_models,
    handle_set_compaction_mode, handle_set_model, handle_set_premium_mode,
    handle_set_reasoning_effort, handle_set_route, handle_set_service_tier, handle_set_transport,
    handle_switch_anthropic_account, handle_switch_openai_account,
    try_available_models_updated_event,
};
use super::{
    AwaitMembersRuntime, ClientConnectionInfo, ClientDebugState, FileTouchService,
    SessionControlHandle, SessionInterruptQueues, SharedContext, SwarmEvent, SwarmMember,
    SwarmMutationRuntime, VersionedPlan, format_structured_completion_report,
    register_session_interrupt_queue, send_swarm_plan_to_session, truncate_detail,
    update_member_status, update_member_status_with_report, update_member_status_with_report_tldr,
};
use crate::alphacode_agent_runtime::{InterruptSignal, SoftInterruptSource, StreamError};
use crate::alphacode_app_core::agent::Agent;
use crate::alphacode_app_core::bus::{Bus, BusEvent};
use crate::alphacode_app_core::id;
use crate::alphacode_app_core::protocol::{Request, ServerEvent, decode_request, encode_event};
use crate::alphacode_app_core::provider::Provider;
use crate::alphacode_app_core::tool::Registry;
use crate::alphacode_app_core::transport::Stream;
use anyhow::Result;
use futures::FutureExt;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;
type ChannelSubscriptions = Arc<RwLock<HashMap<String, HashMap<String, HashSet<String>>>>>;
const RELOAD_STARTING_GUARD_MAX_AGE: Duration = Duration::from_secs(30);
const REQUEST_HANDLER_STALL_THRESHOLDS_MS: [u64; 3] = [2_000, 10_000, 60_000];

/// Capacity of the bounded queue between the per-client event pump and the
/// socket-writer task (W-05).
///
/// Producers across the server module hold
/// `mpsc::UnboundedSender<ServerEvent>` — that type is baked into helper
/// signatures in many files, so the channel producers write to cannot be
/// re-typed from here. What this file *does* own is the receiving end: the
/// writer task. The pump spawned by [`spawn_client_event_pump`] sits
/// between the unbounded producer inbox and this bounded queue, and it is
/// where the backpressure policy lives, so a stalled or dead client can no
/// longer accumulate an unbounded backlog of streamed events in front of
/// the writer:
///
/// * `TextDelta` / `ReasoningDelta` (the high-frequency token stream) are
///   *coalesced*: while the bounded queue is full, their text accumulates
///   in the pump and is forwarded as a single delta once there is room.
///   Nothing is lost and ordering is preserved. Accumulation is capped
///   ([`MAX_COALESCED_DELTA_BYTES`]): past the cap the pump delivers the
///   accumulated chunk with the bounded wait below and disconnects the
///   stream if the queue stays full — coalescing must not trade a
///   bounded queue for an unbounded buffer (W-05 residual).
/// * Updates that a later event of the same kind supersedes
///   (`ToolInput` deltas, `TokenUsage`, `ConnectionPhase`, `StatusDetail`)
///   are *dropped* when the queue is full.
/// * Any other event is *non-droppable*: the pump waits up to
///   [`CLIENT_EVENT_BLOCKED_TIMEOUT`] for room. If the queue stays full,
///   the client is effectively dead, so the pump exits — dropping the
///   producer inbox (later producer sends fail, which producers already
///   tolerate with `let _ =`) and the writer queue (the writer task ends)
///   — disconnecting the client's event stream instead of buffering
///   forever.
///
/// For a healthy client the queue never fills and behaviour is identical:
/// events are forwarded in order, one task hop later.
const CLIENT_EVENT_QUEUE_CAPACITY: usize = 256;

/// How long the event pump waits for room in the bounded writer queue
/// before treating the client as dead and disconnecting its event stream.
const CLIENT_EVENT_BLOCKED_TIMEOUT: Duration = Duration::from_secs(10);

/// Cap on one coalesced delta buffer (text or reasoning) in the event
/// pump. Legitimate coalescing is transient — the buffer drains on the
/// next writer-queue slot — so 1 MiB is far above anything a healthy
/// client accumulates; a buffer that grows past it belongs to a client
/// that is not consuming, and the pump applies the blocked-event policy
/// (bounded wait, then disconnect) instead of buffering without bound.
const MAX_COALESCED_DELTA_BYTES: usize = 1 << 20;

/// Capacity of the bounded turn-completion queue for one client. At most
/// one turn runs per client connection, so this is slack, not a limit
/// healthy flow ever reaches.
const PROCESSING_DONE_QUEUE_CAPACITY: usize = 8;

/// Whether `event` may be dropped when the bounded writer queue is full
/// because a later event of the same kind supersedes it. Token deltas are
/// not listed here: they are coalesced instead (see the pump).
fn is_droppable_client_event(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::ToolInput { .. }
            | ServerEvent::TokenUsage { .. }
            | ServerEvent::ConnectionPhase { .. }
            | ServerEvent::StatusDetail { .. }
    )
}

/// Forward one non-droppable event, waiting up to `blocked_timeout` for
/// room. Returns `false` when the client should be considered
/// disconnected (queue stayed full or closed). Production passes
/// [`CLIENT_EVENT_BLOCKED_TIMEOUT`]; tests pass a short timeout so the
/// disconnect path stays fast and deterministic.
async fn send_client_event_blocking(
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
fn try_flush_pending_delta(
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
fn spawn_client_event_pump(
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
                            Ok(permit) => permit.send(pending.take().expect("pending delta")),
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
                    match (&mut pending, event) {
                        (
                            Some(ServerEvent::TextDelta { text: buffered }),
                            ServerEvent::TextDelta { text },
                        )
                        | (
                            Some(ServerEvent::ReasoningDelta { text: buffered }),
                            ServerEvent::ReasoningDelta { text },
                        ) => {
                            buffered.push_str(&text);
                        }
                        _ => unreachable!("same-kind delta"),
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
                    if !send_client_event_blocking(
                        &event_tx,
                        pending.take().expect("over-cap delta"),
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

fn required_subscribe_working_dir(working_dir: Option<&str>) -> std::result::Result<&str, String> {
    let working_dir = working_dir
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .ok_or_else(|| "Subscribe requires the client's working directory".to_string())?;
    if !Path::new(working_dir).is_absolute() {
        return Err("Subscribe working_dir must be an absolute path".to_string());
    }
    Ok(working_dir)
}

fn initial_subscribe_working_dir(request: &Request) -> std::result::Result<String, String> {
    match request {
        Request::Subscribe { working_dir, .. } => {
            required_subscribe_working_dir(working_dir.as_deref()).map(str::to_string)
        }
        _ => Err(
            "Client must Subscribe with a working_dir before sending stateful requests".to_string(),
        ),
    }
}

struct ProcessingMessage {
    id: u64,
    content: String,
    images: Vec<(String, String)>,
    system_reminder: Option<String>,
}

struct ProcessingState<'a> {
    client_is_processing: &'a mut bool,
    message_id: &'a mut Option<u64>,
    session_id: &'a mut Option<String>,
    task: &'a mut Option<tokio::task::JoinHandle<()>>,
}

struct SwarmStatusRefs<'a> {
    members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &'a Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: &'a Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &'a Arc<std::sync::atomic::AtomicU64>,
    event_tx: &'a broadcast::Sender<SwarmEvent>,
}

struct RequestHandlerWatchdog {
    done: Arc<AtomicBool>,
}

struct RequestHandlerWatchdogContext {
    request_id: u64,
    request_kind: String,
    client_session_id: String,
    client_connection_id: String,
    client_instance_id: Option<String>,
    client_is_processing: bool,
    message_id: Option<u64>,
    processing_session_id: Option<String>,
    line_bytes: usize,
    lifecycle_logged: bool,
}

impl RequestHandlerWatchdog {
    fn spawn(ctx: RequestHandlerWatchdogContext) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let done_for_task = Arc::clone(&done);
        tokio::spawn(async move {
            let started = Instant::now();
            let mut previous_threshold = Duration::ZERO;
            for threshold_ms in REQUEST_HANDLER_STALL_THRESHOLDS_MS {
                let threshold = Duration::from_millis(threshold_ms);
                tokio::time::sleep(threshold.saturating_sub(previous_threshold)).await;
                previous_threshold = threshold;
                if done_for_task.load(Ordering::Acquire) {
                    return;
                }
                crate::logging::event_warn(
                    "SERVER_REQUEST_HANDLER_STALLED",
                    vec![
                        ("request_id", ctx.request_id.to_string()),
                        ("request_kind", ctx.request_kind.clone()),
                        ("session_id", ctx.client_session_id.clone()),
                        ("client_connection_id", ctx.client_connection_id.clone()),
                        (
                            "client_instance_id",
                            ctx.client_instance_id
                                .clone()
                                .unwrap_or_else(|| "none".to_string()),
                        ),
                        ("client_processing", ctx.client_is_processing.to_string()),
                        (
                            "message_id",
                            ctx.message_id
                                .map(|id| id.to_string())
                                .unwrap_or_else(|| "none".to_string()),
                        ),
                        (
                            "processing_session_id",
                            ctx.processing_session_id
                                .clone()
                                .unwrap_or_else(|| "none".to_string()),
                        ),
                        ("line_bytes", ctx.line_bytes.to_string()),
                        ("lifecycle_logged", ctx.lifecycle_logged.to_string()),
                        ("threshold_ms", threshold_ms.to_string()),
                        ("elapsed_ms", started.elapsed().as_millis().to_string()),
                    ],
                );
            }
        });
        Self { done }
    }
}

impl Drop for RequestHandlerWatchdog {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
    }
}

fn log_request_lifecycle_handled(
    fields: ServerRequestLifecycleFields<'_>,
    request_lifecycle_start: Instant,
    request_decoded_at: Instant,
) {
    let mut fields = server_request_lifecycle_fields(fields);
    fields.push((
        "handler_total_ms".to_string(),
        request_lifecycle_start.elapsed().as_millis().to_string(),
    ));
    fields.push((
        "since_decode_ms".to_string(),
        request_decoded_at.elapsed().as_millis().to_string(),
    ));
    crate::logging::event_info("SERVER_REQUEST_LIFECYCLE", fields);
}

fn reject_if_agent_busy_for_request(
    request_id: u64,
    request_kind: &'static str,
    client_session_id: &str,
    client_is_processing: bool,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) -> bool {
    if agent.try_lock().is_ok() {
        return false;
    }

    crate::logging::event_warn(
        "SERVER_REQUEST_BUSY_AGENT_REJECTED",
        vec![
            ("request_id", request_id.to_string()),
            ("request_kind", request_kind.to_string()),
            ("session_id", client_session_id.to_string()),
            ("client_processing", client_is_processing.to_string()),
            ("reason", "agent_busy".to_string()),
        ],
    );
    let _ = client_event_tx.send(ServerEvent::Error {
        id: request_id,
        message: format!(
            "Cannot handle {request_kind} while the session is busy. Try again after the current turn finishes."
        ),
        retry_after_secs: Some(1),
    });
    true
}

fn server_reload_starting() -> bool {
    matches!(
        crate::alphacode_app_core::server::recent_reload_state(RELOAD_STARTING_GUARD_MAX_AGE),
        Some(state) if state.phase == crate::alphacode_app_core::server::ReloadPhase::Starting
    )
}

fn compaction_server_event(event: crate::compaction::CompactionEvent) -> ServerEvent {
    ServerEvent::Compaction {
        trigger: event.trigger,
        pre_tokens: event.pre_tokens,
        post_tokens: event.post_tokens,
        tokens_saved: event.tokens_saved,
        duration_ms: event.duration_ms,
        messages_dropped: event.messages_dropped,
        messages_compacted: event.messages_compacted,
        summary_chars: event.summary_chars,
        active_messages: event.active_messages,
    }
}

async fn poll_agent_compaction_completion(agent: Arc<Mutex<Agent>>) -> Option<ServerEvent> {
    let mut agent_guard = agent.lock().await;
    agent_guard
        .poll_compaction_completion_event()
        .map(compaction_server_event)
}

async fn refresh_session_control_handle(
    session_id: &str,
    agent: &Arc<Mutex<Agent>>,
    shutdown_signals: &Arc<RwLock<HashMap<String, InterruptSignal>>>,
    soft_interrupt_queues: &SessionInterruptQueues,
) -> SessionControlHandle {
    let started = Instant::now();
    let agent_guard = match agent.try_lock() {
        Ok(agent_guard) => agent_guard,
        Err(_) => {
            crate::logging::warn(&format!(
                "refresh_session_control_handle: waiting for busy agent lock for session {}; cancel/control requests on this connection may be delayed",
                session_id
            ));
            let fallback_stop_signal = shutdown_signals.read().await.get(session_id).cloned();
            let fallback_soft_interrupt_queue =
                soft_interrupt_queues.read().await.get(session_id).cloned();
            if let Some(soft_interrupt_queue) = fallback_soft_interrupt_queue {
                // A missing shutdown-signal registration (e.g. a session created
                // through the headless spawn path) must not force this connection
                // to block on the busy agent mutex: cancels fired through the
                // handle fan out to the running turn's own signal via the
                // turn-cancel registry (issue #428), so a detached signal is a
                // safe stand-in.
                let stop_signal = fallback_stop_signal.unwrap_or_else(|| {
                    crate::logging::warn(&format!(
                        "refresh_session_control_handle: no registered shutdown signal for busy session {}; using detached signal (cancels reach the running turn via the turn cancel registry)",
                        session_id
                    ));
                    InterruptSignal::new()
                });
                crate::logging::warn(&format!(
                    "refresh_session_control_handle: using lock-free cancel-only control handle for busy session {} after {}ms",
                    session_id,
                    started.elapsed().as_millis()
                ));
                return SessionControlHandle::cancel_only(
                    session_id,
                    soft_interrupt_queue,
                    stop_signal,
                );
            }
            let agent_guard = agent.lock().await;
            crate::logging::warn(&format!(
                "refresh_session_control_handle: acquired agent lock for session {} after {}ms",
                session_id,
                started.elapsed().as_millis()
            ));
            agent_guard
        }
    };
    SessionControlHandle::new(
        session_id,
        agent_guard.soft_interrupt_queue(),
        agent_guard.background_tool_signal(),
        agent_guard.graceful_shutdown_signal(),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "client lifecycle wiring spans sessions, swarm state, file state, channels, debug, and runtime coordination"
)]
pub(super) async fn handle_client(
    stream: Stream,
    sessions: SessionAgents,
    _global_event_tx: broadcast::Sender<ServerEvent>,
    provider_template: Arc<dyn Provider>,
    _global_is_processing: Arc<RwLock<bool>>,
    global_session_id: Arc<RwLock<String>>,
    client_count: Arc<RwLock<usize>>,
    client_connections: Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    swarm_members: Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    shared_context: Arc<RwLock<HashMap<String, HashMap<String, SharedContext>>>>,
    swarm_plans: Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_coordinators: Arc<RwLock<HashMap<String, String>>>,
    file_touch: FileTouchService,
    channel_subscriptions: ChannelSubscriptions,
    channel_subscriptions_by_session: ChannelSubscriptions,
    client_debug_state: Arc<RwLock<ClientDebugState>>,
    client_debug_response_tx: broadcast::Sender<(u64, String)>,
    event_history: Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: broadcast::Sender<SwarmEvent>,
    server_name: String,
    server_icon: String,
    mcp_pool: Arc<crate::mcp::SharedMcpPool>,
    shutdown_signals: Arc<RwLock<HashMap<String, InterruptSignal>>>,
    soft_interrupt_queues: SessionInterruptQueues,
    await_members_runtime: AwaitMembersRuntime,
    swarm_mutation_runtime: SwarmMutationRuntime,
) -> Result<()> {
    let (reader, writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut frame_reader = FrameReader::default();
    let writer = Arc::new(Mutex::new(writer));
    let mut line = String::new();

    let initial_request = loop {
        line.clear();
        // Bounded read: an unterminated frame must not be able to grow the
        // buffer without limit and OOM the server.
        let frame = match frame_reader.read(&mut reader, MAX_CLIENT_FRAME_BYTES).await {
            Ok(frame) => frame,
            Err(error) => {
                crate::logging::error(&format!(
                    "Client read error before initialization: {}",
                    error
                ));
                return Ok(());
            }
        };
        let n = match frame {
            FrameRead::Line(line_value) => {
                line.push_str(&line_value);
                line_value.len()
            }
            FrameRead::TooLarge { limit } => {
                crate::logging::error(&format!(
                    "Client sent an oversized initialization frame (limit {} bytes); closing connection",
                    limit
                ));
                return Ok(());
            }
            FrameRead::Eof => 0,
        };
        if n == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }

        match decode_request(&line) {
            Ok(request) => {
                if request.is_lightweight_control_request() {
                    handle_lightweight_control_request(
                        request,
                        Arc::clone(&writer),
                        LightweightControlContext {
                            sessions: &sessions,
                            global_session_id: &global_session_id,
                            provider_template: &provider_template,
                            swarm_members: &swarm_members,
                            swarms_by_id: &swarms_by_id,
                            shared_context: &shared_context,
                            swarm_plans: &swarm_plans,
                            swarm_coordinators: &swarm_coordinators,
                            file_touch: &file_touch,
                            channel_subscriptions: &channel_subscriptions,
                            channel_subscriptions_by_session: &channel_subscriptions_by_session,
                            client_connections: &client_connections,
                            event_history: &event_history,
                            event_counter: &event_counter,
                            swarm_event_tx: &swarm_event_tx,
                            mcp_pool: &mcp_pool,
                            soft_interrupt_queues: &soft_interrupt_queues,
                            shutdown_signals: &shutdown_signals,
                            await_members_runtime: &await_members_runtime,
                            swarm_mutation_runtime: &swarm_mutation_runtime,
                        },
                    )
                    .await?;
                    return Ok(());
                }
                break request;
            }
            Err(error) => {
                write_direct_event(
                    &writer,
                    &ServerEvent::Error {
                        id: 0,
                        message: format!("Invalid request: {}", error),
                        retry_after_secs: None,
                    },
                )
                .await?;
            }
        }
    };

    let initial_working_dir = match initial_subscribe_working_dir(&initial_request) {
        Ok(working_dir) => working_dir,
        Err(message) => {
            write_direct_event(
                &writer,
                &ServerEvent::Error {
                    id: initial_request.id(),
                    message,
                    retry_after_secs: None,
                },
            )
            .await?;
            return Ok(());
        }
    };

    // Per-client state
    let mut client_is_processing = false;
    let (processing_done_tx, mut processing_done_rx) =
        mpsc::channel::<(u64, Result<()>, Option<String>)>(PROCESSING_DONE_QUEUE_CAPACITY);
    let mut processing_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut processing_message_id: Option<u64> = None;
    let mut processing_session_id: Option<String> = None;
    let mut current_client_instance_id: Option<String> = None;
    // Client selfdev status is determined by Subscribe request, not server's env
    let mut client_selfdev = false;

    let client_start = std::time::Instant::now();

    let provider = provider_template.fork_for_new_session();
    let t0 = std::time::Instant::now();
    let registry = Registry::new(provider.clone()).await;
    let registry_ms = t0.elapsed().as_millis();

    let mut swarm_enabled = crate::config::config().features.swarm;
    let mut last_available_models_snapshot: Option<String> = None;
    const MAX_LIVE_AVAILABLE_MODELS_UPDATE_BYTES: usize = 64 * 1024;

    // Create a new session for this client
    let t0 = std::time::Instant::now();
    let mut new_agent = Agent::new_with_initial_working_dir(
        Arc::clone(&provider),
        registry.clone(),
        Some(&initial_working_dir),
    );
    let agent_new_ms = t0.elapsed().as_millis();

    new_agent.set_memory_enabled(crate::config::config().features.memory);

    crate::logging::info(&format!(
        "[TIMING] handle_client setup: registry={registry_ms}ms, agent_new={agent_new_ms}ms, total={}ms",
        client_start.elapsed().as_millis()
    ));
    let mut client_session_id = new_agent.session_id().to_string();
    let friendly_name = new_agent.session_short_name().map(|s| s.to_string());
    let client_connection_id = id::new_id("conn");
    let connected_at = Instant::now();
    let (disconnect_tx, mut disconnect_rx) = mpsc::unbounded_channel::<()>();

    {
        let mut connections = client_connections.write().await;
        connections.insert(
            client_connection_id.clone(),
            ClientConnectionInfo {
                client_id: client_connection_id.clone(),
                session_id: client_session_id.clone(),
                client_instance_id: None,
                debug_client_id: None,
                connected_at,
                last_seen: connected_at,
                is_processing: false,
                current_tool_name: None,
                terminal_env: Vec::new(),
                disconnect_tx: disconnect_tx.clone(),
            },
        );
    }

    {
        let mut current = global_session_id.write().await;
        if current.is_empty() || *current != client_session_id {
            *current = client_session_id.clone();
        }
    }

    // Get lock-free control-plane handles BEFORE wrapping in Mutex.
    // This allows cancel/soft-interrupt/background-tool requests while the agent is processing.
    let mut session_control = SessionControlHandle::new(
        client_session_id.clone(),
        new_agent.soft_interrupt_queue(),
        new_agent.background_tool_signal(),
        new_agent.graceful_shutdown_signal(),
    );

    // Register the shutdown signal in the server-level map so
    // graceful_shutdown_sessions can signal it without locking the agent mutex
    {
        let mut signals = shutdown_signals.write().await;
        signals.insert(
            client_session_id.clone(),
            session_control.stop_current_turn_signal(),
        );
    }
    register_session_interrupt_queue(
        &soft_interrupt_queues,
        &client_session_id,
        new_agent.soft_interrupt_queue(),
    )
    .await;

    let mut agent = Arc::new(Mutex::new(new_agent));
    {
        let mut sessions_guard = sessions.write().await;
        sessions_guard.insert(client_session_id.clone(), Arc::clone(&agent));
    }
    crate::runtime_memory_log::emit_event(
        crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
            "session_created",
            "new_live_session_attached",
        )
        .with_session_id(client_session_id.clone())
        .force_attribution(),
    );

    // Per-client event channel (not shared with other clients). Producers
    // write to an unbounded inbox — their `UnboundedSender` type is fixed
    // by helper signatures across the server module — and the pump bounds
    // what can pile up in front of the socket writer (W-05; see
    // CLIENT_EVENT_QUEUE_CAPACITY for the drop/coalesce/disconnect policy).
    let (client_event_tx, client_event_rx) = tokio::sync::mpsc::unbounded_channel::<ServerEvent>();
    let (writer_event_tx, mut writer_event_rx) =
        tokio::sync::mpsc::channel::<ServerEvent>(CLIENT_EVENT_QUEUE_CAPACITY);
    let _event_pump_handle = spawn_client_event_pump(
        client_event_rx,
        writer_event_tx,
        client_connection_id.clone(),
        CLIENT_EVENT_BLOCKED_TIMEOUT,
    );

    // Spawn event forwarder for this client only
    let writer_clone = Arc::clone(&writer);
    let client_connection_id_for_events = client_connection_id.clone();
    let client_connections_for_events = Arc::clone(&client_connections);
    let event_handle = tokio::spawn(async move {
        while let Some(event) = writer_event_rx.recv().await {
            // Token deltas and usage updates do not mutate connection presence.
            // Avoid contending on the global connection map for every token.
            if matches!(
                &event,
                ServerEvent::ToolStart { .. }
                    | ServerEvent::ToolDone { .. }
                    | ServerEvent::Done { .. }
                    | ServerEvent::Error { .. }
                    | ServerEvent::Interrupted
            ) {
                let mut connections = client_connections_for_events.write().await;
                if let Some(info) = connections.get_mut(&client_connection_id_for_events) {
                    match &event {
                        ServerEvent::ToolStart { name, .. } => {
                            info.is_processing = true;
                            info.current_tool_name = Some(name.clone());
                        }
                        ServerEvent::ToolDone { .. } => {
                            info.current_tool_name = None;
                        }
                        ServerEvent::Done { .. }
                        | ServerEvent::Error { .. }
                        | ServerEvent::Interrupted => {
                            info.is_processing = false;
                            info.current_tool_name = None;
                        }
                        _ => {}
                    }
                }
            }
            let json = encode_event(&event);
            let mut w = writer_clone.lock().await;
            if let Err(error) = w.write_all(json.as_bytes()).await {
                // A broken pipe here is routine (client reload/disconnect mid
                // broadcast), so keep the line short: a full Debug dump of e.g.
                // a SwarmStatus event prints every member and floods the log.
                let event_desc = format!(
                    "{:?} ({} encoded bytes)",
                    std::mem::discriminant(&event),
                    json.len()
                );
                crate::logging::warn(&format!(
                    "event_forwarder write failed for connection {} while sending {}: {}",
                    client_connection_id_for_events, event_desc, error
                ));
                break;
            }
            if let Err(error) = w.flush().await {
                let event_desc = format!(
                    "{:?} ({} encoded bytes)",
                    std::mem::discriminant(&event),
                    json.len()
                );
                crate::logging::warn(&format!(
                    "event_forwarder flush failed for connection {} while sending {}: {}",
                    client_connection_id_for_events, event_desc, error
                ));
                break;
            }
        }
    });

    // Note: Don't send initial SessionId here - it's sent by the Subscribe handler
    // Sending it via the channel causes race conditions where it can arrive after
    // other events (like History) that are written directly to the socket.

    // Set up client debug command channel
    // This client becomes the "active" debug client that receives client: commands
    let (debug_cmd_tx, mut debug_cmd_rx) = mpsc::unbounded_channel::<(u64, String)>();
    let client_debug_id = id::new_id("client");
    {
        let mut debug_state = client_debug_state.write().await;
        debug_state.register(client_debug_id.clone(), debug_cmd_tx);
    }
    {
        let mut connections = client_connections.write().await;
        if let Some(info) = connections.get_mut(&client_connection_id) {
            info.debug_client_id = Some(client_debug_id.clone());
        }
    }

    let stdin_responses: Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<String>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    // Subscribe to bus events so we can forward ModelsUpdated to this client
    // (e.g. when Copilot finishes async init after the initial History was sent)
    let mut bus_rx = Bus::global().subscribe();

    // Set up stdin request forwarding: tools send StdinInputRequest, we forward to TUI
    let (stdin_req_tx, mut stdin_req_rx) =
        tokio::sync::mpsc::unbounded_channel::<crate::tool::StdinInputRequest>();
    {
        let mut agent_guard = agent.lock().await;
        agent_guard.set_stdin_request_tx(stdin_req_tx);
    }
    let _stdin_forwarder = {
        let client_event_tx = client_event_tx.clone();
        let stdin_responses = stdin_responses.clone();
        let tool_call_id = String::new();
        tokio::spawn(async move {
            while let Some(req) = stdin_req_rx.recv().await {
                let request_id = req.request_id.clone();
                stdin_responses
                    .lock()
                    .await
                    .insert(request_id.clone(), req.response_tx);
                let _ = client_event_tx.send(ServerEvent::StdinRequest {
                    request_id,
                    prompt: req.prompt,
                    is_password: req.is_password,
                    tool_call_id: tool_call_id.clone(),
                });
            }
        })
    };

    // Do not drain global bus traffic until the client has completed its first
    // subscribe. Under heavy swarm file-activity load, ignored bus frames can
    // otherwise monopolize the select loop before the initial subscribe/read.
    let mut client_subscribed = false;
    let mut pending_request = Some(initial_request);

    loop {
        let request = if let Some(request) = pending_request.take() {
            request
        } else {
            line.clear();
            tokio::select! {
            biased;
            // Prioritize direct client I/O so subscribe/ping/message requests do not get
            // starved behind noisy background bus traffic.
            frame = frame_reader.read(&mut reader, MAX_CLIENT_FRAME_BYTES) => {
                let n = match frame {
                    Ok(FrameRead::Line(line_value)) => {
                        line.push_str(&line_value);
                        line_value.len()
                    }
                    // The oversized frame was already drained, so the stream is
                    // back on a frame boundary. Reject this one request and keep
                    // serving the session rather than dropping the connection.
                    Ok(FrameRead::TooLarge { limit }) => {
                        crate::logging::error(&format!(
                            "Client sent an oversized frame (limit {} bytes); rejecting request",
                            limit
                        ));
                        continue;
                    }
                    Ok(FrameRead::Eof) => 0,
                    Err(e) => {
                        crate::logging::error(&format!("Client read error: {}", e));
                        break;
                    }
                };
                if n == 0 {
                    break; // Client disconnected
                }
                let mut connections = client_connections.write().await;
                if let Some(info) = connections.get_mut(&client_connection_id) {
                    info.last_seen = Instant::now();
                }
            }
            done = processing_done_rx.recv() => {
                if let Some((done_id, result, completion_report)) = done {
                    if Some(done_id) != processing_message_id {
                        crate::logging::warn(&format!(
                            "Done event id={} doesn't match processing_message_id={:?}, dropping",
                            done_id, processing_message_id
                        ));
                        continue;
                    }
                    crate::logging::info(&format!(
                        "Processing done for message id={}, result={}",
                        done_id,
                        if result.is_ok() { "ok" } else { "err" }
                    ));
                    processing_message_id = None;
                    processing_task = None;
                    client_is_processing = false;
                    {
                        let mut connections = client_connections.write().await;
                        if let Some(info) = connections.get_mut(&client_connection_id) {
                            info.is_processing = false;
                            info.current_tool_name = None;
                        }
                    }

                    let done_session = processing_session_id.take();
                    match result {
                        Ok(()) => {
                            if let Some(session_id) = done_session.as_deref() {
                                update_member_status_with_report(
                                    session_id,
                                    "ready",
                                    None,
                                    completion_report,
                                    &swarm_members,
                                    &swarms_by_id,
                                    Some(&event_history),
                                    Some(&event_counter),
                                    Some(&swarm_event_tx),
                                )
                                .await;
                            }
                        }
                        Err(e) => {
                            if let Some(session_id) = done_session.as_deref() {
                                update_member_status(
                                    session_id,
                                    if e.is::<crate::agent::TurnInterrupted>() { "stopped" } else { "failed" },
                                    Some(truncate_detail(&e.to_string(), 120)),
                                    &swarm_members,
                                    &swarms_by_id,
                                    Some(&event_history),
                                    Some(&event_counter),
                                    Some(&swarm_event_tx),
                                )
                                .await;
                            }
                            let retry_after_secs = e.downcast_ref::<StreamError>().and_then(|se| se.retry_after_secs);
                            if retry_after_secs.is_some() {
                                crate::telemetry::record_error(crate::telemetry::ErrorCategory::RateLimited);
                            } else {
                                let msg = e.to_string();
                                let lower = msg.to_lowercase();
                                if lower.contains("timeout") {
                                    crate::telemetry::record_error(crate::telemetry::ErrorCategory::ProviderTimeout);
                                } else if crate::provider::error_looks_like_credential_failure(&msg)
                                    || lower.contains("403 forbidden")
                                {
                                    // Use the shared credential-failure classifier instead of a
                                    // bare `contains("auth")`: that substring also matched
                                    // unrelated errors (e.g. any message mentioning "author" or
                                    // OAuth flow noise) and inflated the auth_failed telemetry
                                    // counter.
                                    crate::telemetry::record_error(crate::telemetry::ErrorCategory::AuthFailed);
                                }
                            }
                        }
                    }
                } else {
                    break;
                }
                continue;
            }
            disconnect_signal = disconnect_rx.recv() => {
                if disconnect_signal.is_some() {
                    crate::logging::info(&format!(
                        "Client connection {} was superseded; disconnecting old owner of session {}",
                        client_connection_id, client_session_id
                    ));
                    break;
                }
                continue;
            }
            // Forward bus events to this client
            bus_event = bus_rx.recv(), if client_subscribed => {
                match bus_event {
                    Ok(BusEvent::ModelsUpdated) => {
                        let Some(event) = try_available_models_updated_event(&agent) else {
                            crate::logging::info(&format!(
                                "Skipping ModelsUpdated push for busy connection {}",
                                client_connection_id
                            ));
                            continue;
                        };
                        // Compare on an age-insensitive key: route details carry
                        // cosmetic "12m ago" cache ages that tick on their own,
                        // and a raw byte compare treated that drift as a real
                        // catalog change, fanning a full repaint out to every
                        // connected client.
                        let dedup_key = available_models_dedup_key(&event);
                        if last_available_models_snapshot.as_ref() == Some(&dedup_key) {
                            continue;
                        }
                        let encoded_len = crate::protocol::encode_event(&event).len();
                        if encoded_len > MAX_LIVE_AVAILABLE_MODELS_UPDATE_BYTES {
                            // Don't drop the catalog update entirely: clients still
                            // need fresh model names for the picker. Strip the heavy
                            // route expansion and ship a names-only snapshot; the TUI
                            // rebuilds fallback routes for missing models locally.
                            let slim_event = names_only_available_models_event(&event);
                            let slim_encoded =
                                slim_event.as_ref().map(crate::protocol::encode_event);
                            match (slim_event, slim_encoded) {
                                (Some(slim_event), Some(slim_encoded))
                                    if slim_encoded.len()
                                        <= MAX_LIVE_AVAILABLE_MODELS_UPDATE_BYTES =>
                                {
                                    crate::logging::info(&format!(
                                        "Downgrading oversized bus AvailableModelsUpdated frame to names-only for connection {} ({} -> {} bytes)",
                                        client_connection_id,
                                        encoded_len,
                                        slim_encoded.len()
                                    ));
                                    let _ = client_event_tx.send(slim_event);
                                }
                                _ => {
                                    crate::logging::warn(&format!(
                                        "Skipping oversized bus AvailableModelsUpdated frame for connection {} ({} bytes)",
                                        client_connection_id, encoded_len
                                    ));
                                }
                            }
                            last_available_models_snapshot = Some(dedup_key);
                            continue;
                        }
                        let _ = client_event_tx.send(event);
                        last_available_models_snapshot = Some(dedup_key);
                    }
                    Ok(BusEvent::BatchProgress(progress)) => {
                        if progress.session_id == client_session_id {
                            let _ = client_event_tx.send(ServerEvent::BatchProgress { progress });
                        }
                    }
                    Ok(BusEvent::SidePanelUpdated(update)) => {
                        if update.session_id == client_session_id {
                            let _ = client_event_tx.send(ServerEvent::SidePanelState {
                                snapshot: update.snapshot,
                            });
                        }
                    }
                    Ok(BusEvent::CompactionFinished) => {
                        let agent = Arc::clone(&agent);
                        let tx = client_event_tx.clone();
                        tokio::spawn(async move {
                            if let Some(event) = poll_agent_compaction_completion(agent).await {
                                let _ = tx.send(event);
                            }
                        });
                    }
                    _ => {}
                }
                continue;
            }
            // Handle client debug commands from debug socket
            debug_cmd = debug_cmd_rx.recv() => {
                if let Some((request_id, command)) = debug_cmd
                    && client_event_tx
                        .send(ServerEvent::ClientDebugRequest {
                            id: request_id,
                            command,
                        })
                        .is_err()
                {
                    let _ = client_debug_response_tx.send((
                        request_id,
                        "No TUI client connected".to_string(),
                    ));
                }
                continue;
            }
            }

            match decode_request(&line) {
                Ok(r) => r,
                Err(e) => {
                    let event = ServerEvent::Error {
                        id: 0,
                        message: format!("Invalid request: {}", e),
                        retry_after_secs: None,
                    };
                    let json = encode_event(&event);
                    let mut w = writer.lock().await;
                    if w.write_all(json.as_bytes()).await.is_err() || w.flush().await.is_err() {
                        break;
                    }
                    continue;
                }
            }
        };
        let request_decoded_at = Instant::now();
        let request_id = request.id();
        let request_kind = request_type_from_line(&line);
        let request_lifecycle_logged = !request_type_is_read_only(&request_kind);
        let request_lifecycle_start = Instant::now();
        let _request_watchdog = RequestHandlerWatchdog::spawn(RequestHandlerWatchdogContext {
            request_id,
            request_kind: request_kind.clone(),
            client_session_id: client_session_id.clone(),
            client_connection_id: client_connection_id.clone(),
            client_instance_id: current_client_instance_id.clone(),
            client_is_processing,
            message_id: processing_message_id,
            processing_session_id: processing_session_id.clone(),
            line_bytes: line.len(),
            lifecycle_logged: request_lifecycle_logged,
        });
        if request_lifecycle_logged {
            let mut fields = server_request_lifecycle_fields(ServerRequestLifecycleFields {
                phase: "received",
                request_id,
                request_kind: &request_kind,
                client_session_id: &client_session_id,
                client_connection_id: &client_connection_id,
                client_instance_id: current_client_instance_id.as_deref(),
                client_is_processing,
                message_id: processing_message_id,
                processing_session_id: processing_session_id.as_deref(),
                line_bytes: line.len(),
            });
            fields.extend(request_payload_summary(&request_kind, &line));
            crate::logging::event_info("SERVER_REQUEST_LIFECYCLE", fields);
        }
        if let Some(fields) = interrupt_request_log_fields(
            &request,
            &client_session_id,
            client_is_processing,
            processing_message_id,
            processing_task.is_some(),
            line.len(),
        ) {
            crate::logging::info(&format!("SERVER_INTERRUPT_REQUEST_DECODED {}", fields));
        }

        // A cancellation request must never be gated on writing an Ack to the client.
        // The normal Ack path takes the shared outbound writer before dispatching the
        // request. During heavy streaming, history replay, or client-side backpressure,
        // that writer can be busy long enough that an already-decoded cancel would sit
        // behind outbound bytes instead of signalling the agent's lock-free cancel
        // handle. Queue the Ack through the event channel and signal cancellation first.
        if let Request::Cancel { id } = request {
            let ack_queued = client_event_tx.send(ServerEvent::Ack { id }).is_ok();
            crate::logging::info(&format!(
                "SERVER_INTERRUPT_CANCEL_PRE_ACK_DISPATCH id={} session={} ack_queued={} decoded_to_dispatch_ms={}",
                id,
                client_session_id,
                ack_queued,
                request_decoded_at.elapsed().as_millis()
            ));
            let cancel_dispatch_start = Instant::now();
            cancel_processing_message(
                &mut ProcessingState {
                    client_is_processing: &mut client_is_processing,
                    message_id: &mut processing_message_id,
                    session_id: &mut processing_session_id,
                    task: &mut processing_task,
                },
                &session_control,
                &client_event_tx,
                &SwarmStatusRefs {
                    members: &swarm_members,
                    swarms_by_id: &swarms_by_id,
                    event_history: &event_history,
                    event_counter: &event_counter,
                    event_tx: &swarm_event_tx,
                },
                Some(id),
                Some(request_decoded_at),
            )
            .await;
            crate::logging::info(&format!(
                "SERVER_INTERRUPT_CANCEL_PRE_ACK_DONE id={} session={} dispatch_ms={} total_since_decode_ms={}",
                id,
                client_session_id,
                cancel_dispatch_start.elapsed().as_millis(),
                request_decoded_at.elapsed().as_millis()
            ));
            if !client_is_processing {
                let mut connections = client_connections.write().await;
                if let Some(info) = connections.get_mut(&client_connection_id) {
                    info.is_processing = false;
                    info.current_tool_name = None;
                }
            }
            if request_lifecycle_logged {
                log_request_lifecycle_handled(
                    ServerRequestLifecycleFields {
                        phase: "handled",
                        request_id,
                        request_kind: &request_kind,
                        client_session_id: &client_session_id,
                        client_connection_id: &client_connection_id,
                        client_instance_id: current_client_instance_id.as_deref(),
                        client_is_processing,
                        message_id: processing_message_id,
                        processing_session_id: processing_session_id.as_deref(),
                        line_bytes: line.len(),
                    },
                    request_lifecycle_start,
                    request_decoded_at,
                );
            }
            continue;
        }

        // Send ack
        let ack = ServerEvent::Ack { id: request.id() };
        let json = encode_event(&ack);
        {
            let ack_start = Instant::now();
            let mut w = writer.lock().await;
            if w.write_all(json.as_bytes()).await.is_err() || w.flush().await.is_err() {
                if request_lifecycle_logged {
                    let mut fields =
                        server_request_lifecycle_fields(ServerRequestLifecycleFields {
                            phase: "ack_write_failed",
                            request_id,
                            request_kind: &request_kind,
                            client_session_id: &client_session_id,
                            client_connection_id: &client_connection_id,
                            client_instance_id: current_client_instance_id.as_deref(),
                            client_is_processing,
                            message_id: processing_message_id,
                            processing_session_id: processing_session_id.as_deref(),
                            line_bytes: line.len(),
                        });
                    fields.push((
                        "ack_write_ms".to_string(),
                        ack_start.elapsed().as_millis().to_string(),
                    ));
                    crate::logging::event_warn("SERVER_REQUEST_LIFECYCLE", fields);
                }
                break;
            }
            if request_lifecycle_logged {
                let mut fields = server_request_lifecycle_fields(ServerRequestLifecycleFields {
                    phase: "acked",
                    request_id,
                    request_kind: &request_kind,
                    client_session_id: &client_session_id,
                    client_connection_id: &client_connection_id,
                    client_instance_id: current_client_instance_id.as_deref(),
                    client_is_processing,
                    message_id: processing_message_id,
                    processing_session_id: processing_session_id.as_deref(),
                    line_bytes: line.len(),
                });
                fields.push((
                    "ack_write_ms".to_string(),
                    ack_start.elapsed().as_millis().to_string(),
                ));
                fields.push((
                    "since_decode_ms".to_string(),
                    request_decoded_at.elapsed().as_millis().to_string(),
                ));
                crate::logging::event_info("SERVER_REQUEST_LIFECYCLE", fields);
            }
        }

        match request {
            Request::Message {
                id,
                content,
                images,
                system_reminder,
            } => {
                if !client_is_processing {
                    let mut connections = client_connections.write().await;
                    if let Some(info) = connections.get_mut(&client_connection_id) {
                        info.is_processing = true;
                        info.current_tool_name = None;
                    }
                }
                sync_hook_client_env(&client_session_id, &client_connections).await;
                start_processing_message(
                    ProcessingMessage {
                        id,
                        content,
                        images,
                        system_reminder,
                    },
                    &client_session_id,
                    &mut ProcessingState {
                        client_is_processing: &mut client_is_processing,
                        message_id: &mut processing_message_id,
                        session_id: &mut processing_session_id,
                        task: &mut processing_task,
                    },
                    &agent,
                    &client_event_tx,
                    &processing_done_tx,
                    &SwarmStatusRefs {
                        members: &swarm_members,
                        swarms_by_id: &swarms_by_id,
                        event_history: &event_history,
                        event_counter: &event_counter,
                        event_tx: &swarm_event_tx,
                    },
                )
                .await;
            }

            Request::Cancel { id } => {
                cancel_processing_message(
                    &mut ProcessingState {
                        client_is_processing: &mut client_is_processing,
                        message_id: &mut processing_message_id,
                        session_id: &mut processing_session_id,
                        task: &mut processing_task,
                    },
                    &session_control,
                    &client_event_tx,
                    &SwarmStatusRefs {
                        members: &swarm_members,
                        swarms_by_id: &swarms_by_id,
                        event_history: &event_history,
                        event_counter: &event_counter,
                        event_tx: &swarm_event_tx,
                    },
                    Some(id),
                    Some(request_decoded_at),
                )
                .await;
                if !client_is_processing {
                    let mut connections = client_connections.write().await;
                    if let Some(info) = connections.get_mut(&client_connection_id) {
                        info.is_processing = false;
                        info.current_tool_name = None;
                    }
                }
            }

            Request::SoftInterrupt {
                id,
                content,
                images,
                urgent,
            } => {
                queue_soft_interrupt(
                    id,
                    content,
                    images,
                    urgent,
                    SoftInterruptSource::User,
                    &session_control,
                    &client_event_tx,
                );
            }

            Request::CancelSoftInterrupts { id } => {
                clear_soft_interrupts(id, &client_session_id, &session_control, &client_event_tx);
            }

            Request::BackgroundTool { id } => {
                move_tool_to_background(id, &session_control, &client_event_tx);
            }

            Request::Clear { id } => {
                if reject_if_agent_busy_for_request(
                    id,
                    "clear",
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &client_event_tx,
                ) {
                    continue;
                }
                handle_clear_session(
                    id,
                    client_selfdev,
                    &mut client_session_id,
                    &client_connection_id,
                    &agent,
                    &provider,
                    &registry,
                    &sessions,
                    &shutdown_signals,
                    &soft_interrupt_queues,
                    &client_connections,
                    &swarm_members,
                    &swarms_by_id,
                    &file_touch,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &swarm_plans,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &client_event_tx,
                )
                .await;
                session_control = refresh_session_control_handle(
                    &client_session_id,
                    &agent,
                    &shutdown_signals,
                    &soft_interrupt_queues,
                )
                .await;
            }

            Request::Rewind { id, message_index } => {
                if client_is_processing {
                    let _ = client_event_tx.send(ServerEvent::Error {
                        id,
                        message: "Cannot rewind while a turn is processing.".to_string(),
                        retry_after_secs: None,
                    });
                    continue;
                }

                let rewind_result = {
                    let mut agent_guard = agent.lock().await;
                    agent_guard.rewind_to_message(message_index)
                };

                match rewind_result {
                    Ok(removed) => {
                        crate::logging::info(&format!(
                            "Rewound session {} to message {} (removed {})",
                            client_session_id, message_index, removed
                        ));
                        if handle_get_history(
                            id,
                            &client_session_id,
                            client_is_processing,
                            &agent,
                            &provider,
                            &sessions,
                            &client_connections,
                            &client_count,
                            &writer,
                            &server_name,
                            &server_icon,
                            None,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                        // The truncated History replaces the client transcript
                        // (dropping the inline plan graph); re-send the plan so
                        // the diagram comes back.
                        send_swarm_plan_to_session(
                            &client_session_id,
                            &swarm_members,
                            &swarm_plans,
                        )
                        .await;
                    }
                    Err(message) => {
                        let _ = client_event_tx.send(ServerEvent::Error {
                            id,
                            message,
                            retry_after_secs: None,
                        });
                    }
                }
            }

            Request::RewindUndo { id } => {
                if client_is_processing {
                    let _ = client_event_tx.send(ServerEvent::Error {
                        id,
                        message: "Cannot undo rewind while a turn is processing.".to_string(),
                        retry_after_secs: None,
                    });
                    continue;
                }

                let undo_result = {
                    let mut agent_guard = agent.lock().await;
                    agent_guard.undo_rewind()
                };

                match undo_result {
                    Ok(restored) => {
                        crate::logging::info(&format!(
                            "Undid rewind for session {} (restored {})",
                            client_session_id, restored
                        ));
                        if handle_get_history(
                            id,
                            &client_session_id,
                            client_is_processing,
                            &agent,
                            &provider,
                            &sessions,
                            &client_connections,
                            &client_count,
                            &writer,
                            &server_name,
                            &server_icon,
                            None,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                        // Same as rewind: restore the inline plan graph after
                        // the transcript replacement.
                        send_swarm_plan_to_session(
                            &client_session_id,
                            &swarm_members,
                            &swarm_plans,
                        )
                        .await;
                    }
                    Err(message) => {
                        let _ = client_event_tx.send(ServerEvent::Error {
                            id,
                            message,
                            retry_after_secs: None,
                        });
                    }
                }
            }

            Request::Ping { id } => {
                let json = encode_event(&ServerEvent::Pong { id });
                let mut w = writer.lock().await;
                if w.write_all(json.as_bytes()).await.is_err() || w.flush().await.is_err() {
                    break;
                }
            }

            Request::GetState { id } => {
                if handle_get_state(
                    id,
                    &client_session_id,
                    client_is_processing,
                    &sessions,
                    &writer,
                )
                .await
                .is_err()
                {
                    break;
                }
            }

            Request::Subscribe {
                id,
                working_dir: subscribe_working_dir,
                selfdev,
                target_session_id,
                client_instance_id,
                client_has_local_history,
                allow_session_takeover,
                swarm_enabled: subscribe_swarm_enabled,
                terminal_env,
            } => {
                if let Err(message) =
                    required_subscribe_working_dir(subscribe_working_dir.as_deref())
                {
                    let _ = client_event_tx.send(ServerEvent::Error {
                        id,
                        message,
                        retry_after_secs: None,
                    });
                    continue;
                }
                if !client_subscribed
                    && target_session_id.is_none()
                    && let Some(enabled) = subscribe_swarm_enabled
                {
                    swarm_enabled = enabled;
                }
                current_client_instance_id = client_instance_id.clone();
                {
                    let mut connections = client_connections.write().await;
                    if let Some(info) = connections.get_mut(&client_connection_id) {
                        info.client_instance_id = client_instance_id.clone();
                        // Record the client's terminal env so spawn/focus hooks
                        // target the client's terminal, not the server's stale
                        // startup env (#405). Only overwrite when the client sent
                        // something, so reconnects without env don't clobber it.
                        if !terminal_env.is_empty() {
                            info.terminal_env = terminal_env.clone();
                        }
                    }
                }
                // Hooks fired while binding the session (e.g. `session_start` on
                // resume) run in this server, so point them at this client's
                // terminal rather than the server's startup env (#405).
                //
                // Only seed the registry for a session that actually exists: the
                // target id comes from the peer, and an entry for a session this
                // connection never binds would outlive it.
                let target_is_live = match target_session_id.as_deref() {
                    Some(target) => crate::session::session_exists(target),
                    None => false,
                };
                let hook_session_id = match target_session_id.as_deref() {
                    Some(target) if target_is_live => Some(target),
                    Some(_) => None,
                    None => Some(client_session_id.as_str()),
                };
                if let Some(hook_session_id) = hook_session_id {
                    crate::hooks::set_session_client_env(hook_session_id, terminal_env.clone());
                }
                if let Some(target_session_id) = target_session_id {
                    if target_is_live {
                        let pre_resume_session_id = client_session_id.clone();
                        agent = handle_resume_session(
                            id,
                            target_session_id.clone(),
                            subscribe_working_dir.as_deref(),
                            client_instance_id.as_deref(),
                            client_has_local_history,
                            allow_session_takeover,
                            &mut client_selfdev,
                            &mut client_session_id,
                            &client_connection_id,
                            &agent,
                            &provider,
                            &registry,
                            &sessions,
                            &shutdown_signals,
                            &soft_interrupt_queues,
                            &client_connections,
                            &client_debug_state,
                            &swarm_members,
                            &swarms_by_id,
                            &file_touch,
                            &channel_subscriptions,
                            &channel_subscriptions_by_session,
                            &swarm_plans,
                            &swarm_coordinators,
                            &client_count,
                            &writer,
                            &server_name,
                            &server_icon,
                            &client_event_tx,
                            &mcp_pool,
                            &event_history,
                            &event_counter,
                            &swarm_event_tx,
                        )
                        .await?;
                        session_control = refresh_session_control_handle(
                            &client_session_id,
                            &agent,
                            &shutdown_signals,
                            &soft_interrupt_queues,
                        )
                        .await;
                        if client_session_id == target_session_id {
                            handle_subscribe(
                                id,
                                subscribe_working_dir,
                                selfdev,
                                false,
                                &mut client_selfdev,
                                &client_session_id,
                                &client_connection_id,
                                &friendly_name,
                                &agent,
                                &registry,
                                swarm_enabled,
                                &swarm_members,
                                &swarms_by_id,
                                &channel_subscriptions,
                                &channel_subscriptions_by_session,
                                &swarm_plans,
                                &swarm_coordinators,
                                &client_event_tx,
                                &mcp_pool,
                                &event_history,
                                &event_counter,
                                &swarm_event_tx,
                            )
                            .await;
                            if let Some(snapshot) = try_available_models_snapshot(&agent) {
                                last_available_models_snapshot = Some(snapshot);
                            }
                        } else {
                            crate::logging::warn(&format!(
                                "Target-aware subscribe failed to bind {} from temporary {}; closing temporary client connection {}",
                                target_session_id, pre_resume_session_id, client_connection_id
                            ));
                            break;
                        }
                    } else {
                        // Never silently substitute a fresh temporary session
                        // for a requested target that no longer exists. Doing so
                        // disconnects the TUI from the work it is trying to resume
                        // and makes a reconnect look successful.
                        let _ = client_event_tx.send(ServerEvent::Error {
                            id,
                            message: format!(
                                "requested session '{}' does not exist on the server",
                                target_session_id
                            ),
                            retry_after_secs: None,
                        });
                        continue;
                    }
                } else {
                    handle_subscribe(
                        id,
                        subscribe_working_dir,
                        selfdev,
                        true,
                        &mut client_selfdev,
                        &client_session_id,
                        &client_connection_id,
                        &friendly_name,
                        &agent,
                        &registry,
                        swarm_enabled,
                        &swarm_members,
                        &swarms_by_id,
                        &channel_subscriptions,
                        &channel_subscriptions_by_session,
                        &swarm_plans,
                        &swarm_coordinators,
                        &client_event_tx,
                        &mcp_pool,
                        &event_history,
                        &event_counter,
                        &swarm_event_tx,
                    )
                    .await;
                    if let Some(snapshot) = try_available_models_snapshot(&agent) {
                        last_available_models_snapshot = Some(snapshot);
                    }
                }
                client_subscribed = true;
            }

            Request::GetHistory { id } => {
                if handle_get_history(
                    id,
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &provider,
                    &sessions,
                    &client_connections,
                    &client_count,
                    &writer,
                    &server_name,
                    &server_icon,
                    None,
                )
                .await
                .is_err()
                {
                    break;
                }
                // Follow the History payload with the current swarm plan: a
                // session-changing History clears the client's plan snapshot
                // (and the inline plan graph), so re-send it afterwards
                // instead of leaving the graph blank until the next plan
                // mutation broadcast.
                send_swarm_plan_to_session(&client_session_id, &swarm_members, &swarm_plans).await;
                if let Some(snapshot) = try_available_models_snapshot(&agent) {
                    last_available_models_snapshot = Some(snapshot);
                }
            }

            Request::GetSessionTranscript { id, session_id } => {
                if handle_get_session_transcript(
                    id,
                    &session_id,
                    &client_session_id,
                    &agent,
                    &writer,
                )
                .await
                .is_err()
                {
                    break;
                }
            }

            Request::GetModelCatalog { id } => {
                if handle_get_model_catalog(id, &client_session_id, &agent, &provider, &writer)
                    .await
                    .is_err()
                {
                    break;
                }
                if let Some(snapshot) = try_available_models_snapshot(&agent) {
                    last_available_models_snapshot = Some(snapshot);
                }
            }

            Request::GetCompactedHistory {
                id,
                visible_messages,
            } => {
                if handle_get_compacted_history(
                    id,
                    &client_session_id,
                    &agent,
                    &writer,
                    visible_messages,
                )
                .await
                .is_err()
                {
                    break;
                }
            }

            Request::DebugCommand { id, .. } => {
                let _ = client_event_tx.send(ServerEvent::Error {
                    id,
                    message: "debug_command is only supported on the debug socket".to_string(),
                    retry_after_secs: None,
                });
            }

            Request::Reload { id, force } => {
                handle_reload(
                    id,
                    force,
                    &client_session_id,
                    &agent,
                    &swarm_members,
                    &client_event_tx,
                )
                .await;
            }

            Request::ResumeSession {
                id,
                session_id,
                client_instance_id,
                client_has_local_history,
                allow_session_takeover,
            } => {
                let resume_working_dir = {
                    let agent_guard = agent.lock().await;
                    agent_guard.working_dir().map(str::to_string)
                };
                current_client_instance_id = client_instance_id.clone();
                {
                    let mut connections = client_connections.write().await;
                    if let Some(info) = connections.get_mut(&client_connection_id) {
                        info.client_instance_id = client_instance_id.clone();
                    }
                }
                agent = handle_resume_session(
                    id,
                    session_id,
                    resume_working_dir.as_deref(),
                    client_instance_id.as_deref(),
                    client_has_local_history,
                    allow_session_takeover,
                    &mut client_selfdev,
                    &mut client_session_id,
                    &client_connection_id,
                    &agent,
                    &provider,
                    &registry,
                    &sessions,
                    &shutdown_signals,
                    &soft_interrupt_queues,
                    &client_connections,
                    &client_debug_state,
                    &swarm_members,
                    &swarms_by_id,
                    &file_touch,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &swarm_plans,
                    &swarm_coordinators,
                    &client_count,
                    &writer,
                    &server_name,
                    &server_icon,
                    &client_event_tx,
                    &mcp_pool,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                )
                .await?;
                session_control = refresh_session_control_handle(
                    &client_session_id,
                    &agent,
                    &shutdown_signals,
                    &soft_interrupt_queues,
                )
                .await;
                if let Some(snapshot) = try_available_models_snapshot(&agent) {
                    last_available_models_snapshot = Some(snapshot);
                }
            }

            Request::ResumeAllSessions { id } => {
                super::client_actions::handle_resume_all_sessions(
                    id,
                    &sessions,
                    &swarm_members,
                    &swarms_by_id,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &client_event_tx,
                )
                .await;
            }

            Request::CycleModel { id, direction } => {
                handle_cycle_model(id, direction, &agent, &client_event_tx).await;
            }

            Request::RefreshModels { id } => {
                handle_refresh_models(id, &provider, &agent, &client_event_tx).await;
            }

            Request::SetPremiumMode { id, mode } => {
                handle_set_premium_mode(id, mode, &agent, &client_event_tx).await;
            }

            Request::SetModel { id, model } => {
                handle_set_model(id, model, &agent, &client_event_tx).await;
            }

            Request::SetRoute { id, selection } => {
                handle_set_route(id, selection, &agent, &client_event_tx).await;
            }

            Request::SetSubagentModel { id, model } => {
                if reject_if_agent_busy_for_request(
                    id,
                    "set_subagent_model",
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &client_event_tx,
                ) {
                    continue;
                }
                handle_set_subagent_model(id, model, &agent, &client_event_tx).await;
            }

            Request::RunSubagent {
                id,
                prompt,
                subagent_type,
                model,
                session_id,
            } => {
                handle_run_subagent(
                    id,
                    prompt,
                    subagent_type,
                    model,
                    session_id,
                    &agent,
                    &client_event_tx,
                );
            }

            Request::SetReasoningEffort {
                id,
                effort,
                target_session_id,
            } => {
                if let Some(target_session_id) = target_session_id {
                    let target_agent = { sessions.read().await.get(&target_session_id).cloned() };
                    if let Some(target_agent) = target_agent {
                        handle_set_reasoning_effort(id, effort, &target_agent, &client_event_tx)
                            .await;
                    } else {
                        let _ = client_event_tx.send(ServerEvent::ReasoningEffortChanged {
                            id,
                            effort: None,
                            error: Some(format!("target session not found: {target_session_id}")),
                        });
                    }
                } else {
                    handle_set_reasoning_effort(id, effort, &agent, &client_event_tx).await;
                }
            }

            Request::SetServiceTier { id, service_tier } => {
                handle_set_service_tier(id, service_tier, &agent, &client_event_tx).await;
            }

            Request::SetTransport { id, transport } => {
                handle_set_transport(id, transport, &agent, &client_event_tx).await;
            }

            Request::SetCompactionMode { id, mode } => {
                handle_set_compaction_mode(id, mode, &agent, &client_event_tx).await;
            }

            Request::RenameSession { id, title } => {
                if reject_if_agent_busy_for_request(
                    id,
                    "rename_session",
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &client_event_tx,
                ) {
                    continue;
                }
                handle_rename_session(
                    id,
                    title,
                    &agent,
                    &client_session_id,
                    &swarm_members,
                    &client_event_tx,
                )
                .await;
            }

            Request::NotifyAuthChanged {
                id,
                provider: provider_hint,
                auth,
                prefer_strongest,
            } => {
                handle_notify_auth_changed(
                    id,
                    provider_hint,
                    auth,
                    prefer_strongest,
                    &provider,
                    &provider_template,
                    &sessions,
                    &client_session_id,
                    &agent,
                    &client_event_tx,
                )
                .await;
            }

            Request::SwitchAnthropicAccount { id, label } => {
                handle_switch_anthropic_account(id, label, &agent, &client_event_tx).await;
            }

            Request::SwitchOpenAiAccount { id, label } => {
                handle_switch_openai_account(id, label, &agent, &client_event_tx).await;
            }

            Request::SetFeature {
                id,
                feature,
                enabled,
            } => {
                if reject_if_agent_busy_for_request(
                    id,
                    "set_feature",
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &client_event_tx,
                ) {
                    continue;
                }
                handle_set_feature(
                    id,
                    feature,
                    enabled,
                    &agent,
                    &client_session_id,
                    &friendly_name,
                    &mut swarm_enabled,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_coordinators,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &swarm_plans,
                    &client_event_tx,
                )
                .await;
            }

            Request::Split { id } => {
                handle_split(id, &client_session_id, &client_event_tx).await;
            }

            Request::Transfer { id } => {
                if reject_if_agent_busy_for_request(
                    id,
                    "transfer",
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &client_event_tx,
                ) {
                    continue;
                }
                handle_transfer(id, &client_session_id, &agent, &client_event_tx).await;
            }

            Request::Compact { id } => {
                handle_compact(id, &agent, &client_event_tx);
            }

            Request::TriggerMemoryExtraction { id } => {
                if reject_if_agent_busy_for_request(
                    id,
                    "trigger_memory_extraction",
                    &client_session_id,
                    client_is_processing,
                    &agent,
                    &client_event_tx,
                ) {
                    continue;
                }
                handle_trigger_memory_extraction(id, &agent, &client_event_tx).await;
            }

            // Agent-to-agent communication
            Request::AgentRegister { id, .. } => {
                let _ = client_event_tx.send(ServerEvent::Done { id });
            }

            Request::StdinResponse {
                id,
                request_id,
                input,
            } => {
                handle_stdin_response(id, request_id, input, &stdin_responses, &client_event_tx)
                    .await;
            }

            Request::AgentTask { id, task, .. } => {
                handle_agent_task(
                    id,
                    task,
                    &client_session_id,
                    &agent,
                    &AgentTaskContext {
                        client_event_tx: &client_event_tx,
                        swarm_members: &swarm_members,
                        swarms_by_id: &swarms_by_id,
                        event_history: &event_history,
                        event_counter: &event_counter,
                        swarm_event_tx: &swarm_event_tx,
                    },
                )
                .await;
            }

            Request::AgentCapabilities { id } => {
                let _ = client_event_tx.send(ServerEvent::Done { id });
            }

            Request::AgentContext { id } => {
                let _ = client_event_tx.send(ServerEvent::Done { id });
            }

            Request::NotifySession {
                id,
                session_id,
                message,
            } => {
                handle_notify_session(
                    id,
                    session_id,
                    message,
                    NotifySessionContext {
                        sessions: &sessions,
                        soft_interrupt_queues: &soft_interrupt_queues,
                        client_connections: &client_connections,
                        swarm_members: &swarm_members,
                        swarms_by_id: &swarms_by_id,
                        event_history: &event_history,
                        event_counter: &event_counter,
                        swarm_event_tx: &swarm_event_tx,
                        client_event_tx: &client_event_tx,
                    },
                )
                .await;
            }

            Request::Transcript {
                id,
                text,
                mode,
                session_id,
            } => {
                match super::debug::inject_transcript(
                    id,
                    text,
                    mode,
                    session_id,
                    &client_connections,
                    &client_debug_state,
                    &swarm_members,
                )
                .await
                {
                    Ok(event) => {
                        let _ = client_event_tx.send(event);
                    }
                    Err(error) => {
                        let _ = client_event_tx.send(ServerEvent::Error {
                            id,
                            message: error.to_string(),
                            retry_after_secs: None,
                        });
                    }
                }
            }

            Request::InputShell { id, command } => {
                handle_input_shell(id, command, &agent, &client_event_tx);
            }

            // === Agent communication ===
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
                    &swarm_members,
                    &swarms_by_id,
                    &shared_context,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                    &swarm_members,
                    &shared_context,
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
                    &sessions,
                    &soft_interrupt_queues,
                    &swarm_members,
                    &swarms_by_id,
                    &channel_subscriptions,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &client_connections,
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
                    &swarm_members,
                    &swarms_by_id,
                    &file_touch,
                    &sessions,
                    &client_connections,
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
                    &swarm_members,
                    &channel_subscriptions,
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
                    &swarm_members,
                    &channel_subscriptions,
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
                    &swarm_members,
                    &swarms_by_id,
                    &shared_context,
                    &swarm_plans,
                    &swarm_coordinators,
                    &sessions,
                    &soft_interrupt_queues,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &swarm_mutation_runtime,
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
                    &swarm_members,
                    &swarms_by_id,
                    &shared_context,
                    &swarm_plans,
                    &swarm_coordinators,
                    &sessions,
                    &soft_interrupt_queues,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &swarm_mutation_runtime,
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
                    &swarm_members,
                    &shared_context,
                    &swarm_coordinators,
                    &sessions,
                    &soft_interrupt_queues,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &swarm_mutation_runtime,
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
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                    &sessions,
                    &global_session_id,
                    &provider_template,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_coordinators,
                    &swarm_plans,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &mcp_pool,
                    &soft_interrupt_queues,
                    &swarm_mutation_runtime,
                    &client_connections,
                )
                .await;
            }

            Request::CommListModels {
                id,
                session_id: req_session_id,
            } => {
                super::comm_session::handle_comm_list_models(
                    id,
                    &req_session_id,
                    &sessions,
                    &provider_template,
                    |event| {
                        let _ = client_event_tx.send(event);
                    },
                )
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
                    &sessions,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_coordinators,
                    &swarm_plans,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &soft_interrupt_queues,
                    &swarm_mutation_runtime,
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
                    &sessions,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_coordinators,
                    &swarm_plans,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &swarm_mutation_runtime,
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
                    &sessions,
                    &swarm_members,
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
                    &sessions,
                    &swarm_members,
                    &client_connections,
                    &file_touch,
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
                    Some(report),
                    tldr,
                    &swarm_members,
                    &swarms_by_id,
                    Some(&event_history),
                    Some(&event_counter),
                    Some(&swarm_event_tx),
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
                    &swarm_members,
                    &swarm_plans,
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
                    &sessions,
                    &swarm_members,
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
                        swarm_members: &swarm_members,
                        swarms_by_id: &swarms_by_id,
                        swarm_plans: &swarm_plans,
                        swarm_coordinators: &swarm_coordinators,
                        event_history: &event_history,
                        event_counter: &event_counter,
                        swarm_event_tx: &swarm_event_tx,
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
                    &sessions,
                    &soft_interrupt_queues,
                    &client_connections,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &swarm_mutation_runtime,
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
                    &sessions,
                    &global_session_id,
                    &provider_template,
                    &soft_interrupt_queues,
                    &client_connections,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &mcp_pool,
                    &swarm_mutation_runtime,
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
                    &sessions,
                    &soft_interrupt_queues,
                    &client_connections,
                    &swarm_members,
                    &swarms_by_id,
                    &swarm_plans,
                    &swarm_coordinators,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
                    &swarm_mutation_runtime,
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
                    &swarm_members,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                    &swarm_members,
                    &channel_subscriptions,
                    &channel_subscriptions_by_session,
                    &event_history,
                    &event_counter,
                    &swarm_event_tx,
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
                        swarm_members: &swarm_members,
                        swarms_by_id: &swarms_by_id,
                        swarm_event_tx: &swarm_event_tx,
                        await_members_runtime: &await_members_runtime,
                    },
                )
                .await;
            }

            // These are handled via channels, not direct requests from TUI
            Request::DesktopCommand { id, .. } => {
                let _ = client_event_tx.send(ServerEvent::Error {
                    id,
                    message: "Desktop commands require a separate connection".to_string(),
                    retry_after_secs: None,
                });
            }
            Request::ClientDebugCommand { id, .. } => {
                handle_client_debug_command(id, &client_event_tx).await;
            }
            Request::ClientDebugResponse { id, output } => {
                handle_client_debug_response(id, output, &client_debug_response_tx);
            }
        }
        if request_lifecycle_logged {
            log_request_lifecycle_handled(
                ServerRequestLifecycleFields {
                    phase: "handled",
                    request_id,
                    request_kind: &request_kind,
                    client_session_id: &client_session_id,
                    client_connection_id: &client_connection_id,
                    client_instance_id: current_client_instance_id.as_deref(),
                    client_is_processing,
                    message_id: processing_message_id,
                    processing_session_id: processing_session_id.as_deref(),
                    line_bytes: line.len(),
                },
                request_lifecycle_start,
                request_decoded_at,
            );
        }
    }

    // W-04: this connection is ending, so the session's engagement-scope
    // state must not outlive it — SESSION_SCOPES otherwise keeps one entry
    // per session for the life of the server process. Scope state is keyed
    // by session, not connection, so mirror the successor check
    // `cleanup_client_connection` performs: if another client is still
    // attached to the same session, its scope stays installed.
    let scope_has_live_successor = {
        let connections = client_connections.read().await;
        connections.values().any(|info| {
            info.session_id == client_session_id && info.client_id != client_connection_id
        })
    };
    if !scope_has_live_successor {
        crate::tool::scope::clear_session_scope(&client_session_id);
    }

    cleanup_client_connection(
        &sessions,
        &client_session_id,
        client_is_processing,
        &mut processing_task,
        event_handle,
        &swarm_members,
        &swarms_by_id,
        &swarm_coordinators,
        &swarm_plans,
        &file_touch,
        &channel_subscriptions,
        &channel_subscriptions_by_session,
        &client_debug_state,
        &client_debug_id,
        &client_connections,
        &client_connection_id,
        &shutdown_signals,
        &soft_interrupt_queues,
        &event_history,
        &event_counter,
        &swarm_event_tx,
    )
    .await?;
    Ok(())
}

async fn start_processing_message(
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
        && let Err(error) = super::reload_recovery::mark_delivered_if_matching_continuation(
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
        let auto_title_input = if result.is_ok() {
            super::auto_title::prepare_auto_title_input(
                &agent,
                &content,
                completion_report.as_deref(),
            )
        } else {
            None
        };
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
            super::auto_title::spawn_background_auto_title(
                agent_ref,
                session_id,
                members,
                fallback_tx,
                title_input,
            );
        }
    }));
}

/// Owns a turn's event delivery while the caller holds the session's agent
/// lock. Earlier turns drain before later turns can publish to the session.
pub(super) struct TurnEventRelay<'a> {
    members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    session_id: &'a str,
    fallback_tx: Option<&'a mpsc::UnboundedSender<ServerEvent>>,
}

impl<'a> TurnEventRelay<'a> {
    pub(super) fn new(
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

    pub(super) async fn send(&self, event: ServerEvent) {
        if let Some(fallback_tx) = self.fallback_tx {
            if super::state::fanout_session_event(self.members, self.session_id, event.clone())
                .await
                == 0
            {
                let _ = fallback_tx.send(event);
            }
        } else {
            super::state::fanout_session_event(self.members, self.session_id, event).await;
        }
    }

    pub(super) async fn run(
        &self,
        agent: &mut Agent,
        content: &str,
        images: Vec<(String, String)>,
        system_reminder: Option<String>,
    ) -> Result<()> {
        let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
        let result = {
            let turn = std::panic::AssertUnwindSafe(process_locked_message_streaming_mpsc(
                agent,
                content,
                images,
                system_reminder,
                stream_tx,
            ))
            .catch_unwind();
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

pub(super) fn turn_terminal_event(id: u64, result: &Result<()>) -> (&'static str, ServerEvent) {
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

async fn cancel_processing_message(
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

fn try_available_models_snapshot(agent: &Arc<Mutex<Agent>>) -> Option<String> {
    let event = try_available_models_updated_event(agent)?;
    Some(available_models_dedup_key(&event))
}

/// Build a names-only copy of an `AvailableModelsUpdated` event by dropping the
/// per-model route expansion. Used when the fully-routed frame exceeds the live
/// update size cap so clients still receive fresh model names.
fn names_only_available_models_event(event: &ServerEvent) -> Option<ServerEvent> {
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

fn queue_soft_interrupt(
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

fn clear_soft_interrupts(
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

fn move_tool_to_background(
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
pub(super) async fn process_message_streaming_mpsc(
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

async fn process_locked_message_streaming_mpsc(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn text_delta(text: &str) -> ServerEvent {
        ServerEvent::TextDelta {
            text: text.to_string(),
        }
    }

    /// A writer queue of capacity 1, pre-filled so every forward blocks
    /// or fails until the test drains it — the stalled-client fixture.
    fn stalled_writer() -> (
        tokio::sync::mpsc::Sender<ServerEvent>,
        tokio::sync::mpsc::Receiver<ServerEvent>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::channel::<ServerEvent>(1);
        tx.try_send(ServerEvent::Ack { id: 0 })
            .expect("fresh channel has room for the filler event");
        (tx, rx)
    }

    /// Run the pump task until it has consumed everything sent so far
    /// and parked on the full writer queue.
    ///
    /// The coalescing assertions below are only meaningful once both
    /// deltas sit merged in the pump's pending buffer, and the writer
    /// queue must stay full until that moment: freeing a slot earlier
    /// lets the pump flush a partial delta, so the test outcome hinged
    /// on whether a fixed 200 ms sleep happened to cover the pump's
    /// scheduling latency — a coin flip that fails on a stalled runner.
    /// These tests run on tokio's current-thread runtime, where each
    /// yield hands the runtime to the pump until it parks, so the loop
    /// makes consumption deterministic rather than timed; the short
    /// sleeps are margin for the pump's own wakeups, not the mechanism.
    async fn settle_pump() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn pump_coalesces_deltas_behind_a_full_queue_without_losing_text() {
        let (inbox_tx, inbox_rx) = tokio::sync::mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, mut writer_rx) = stalled_writer();
        let pump = spawn_client_event_pump(
            inbox_rx,
            writer_tx,
            "test-conn".to_string(),
            Duration::from_millis(50),
        );
        inbox_tx.send(text_delta("a")).expect("inbox open");
        inbox_tx.send(text_delta("b")).expect("inbox open");
        // Both deltas must be merged into the pending buffer before any
        // writer slot frees; settle_pump runs the pump to that point.
        settle_pump().await;
        // Close the producer side before draining: the only flush paths
        // left (writer reserve, shutdown tail flush) both send the
        // single merged pending event, never a partial one.
        drop(inbox_tx);
        // Free the single writer slot: the coalesced buffer must arrive
        // as ONE delta, in order, with nothing lost.
        match writer_rx.recv().await {
            Some(ServerEvent::Ack { id: 0 }) => {}
            other => panic!("expected the filler Ack, got {other:?}"),
        }
        match writer_rx.recv().await {
            Some(ServerEvent::TextDelta { text }) => assert_eq!(text, "ab"),
            other => panic!("expected one coalesced TextDelta, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(5), pump)
            .await
            .expect("pump exits once producers are gone")
            .expect("pump task panicked");
    }

    #[tokio::test]
    async fn pump_holds_small_coalesced_deltas_for_a_stalled_writer() {
        // Under the cap, a stalled writer is NOT a disconnect: the pump
        // keeps the text coalesced and delivers it when the writer
        // recovers. This pins the "nothing is lost" half of the policy.
        let (inbox_tx, inbox_rx) = tokio::sync::mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, mut writer_rx) = stalled_writer();
        let pump = spawn_client_event_pump(
            inbox_rx,
            writer_tx,
            "test-conn".to_string(),
            Duration::from_millis(50),
        );
        inbox_tx.send(text_delta("x")).expect("inbox open");
        inbox_tx.send(text_delta("y")).expect("inbox open");
        // Run the pump until both deltas are merged in its pending
        // buffer (see settle_pump); with the writer stalled and the
        // inbox still open it has no exit path, so this is a state
        // assertion, not a timing one.
        settle_pump().await;
        assert!(
            !pump.is_finished(),
            "pump must wait, not disconnect, while under the coalescing cap"
        );
        // Close the producer side before freeing a writer slot, so the
        // held buffer flushes as the one merged delta (see the
        // coalescing test above).
        drop(inbox_tx);
        match writer_rx.recv().await {
            Some(ServerEvent::Ack { id: 0 }) => {}
            other => panic!("expected the filler Ack, got {other:?}"),
        }
        match writer_rx.recv().await {
            Some(ServerEvent::TextDelta { text }) => assert_eq!(text, "xy"),
            other => panic!("expected the held coalesced TextDelta, got {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(5), pump)
            .await
            .expect("pump exits once producers are gone")
            .expect("pump task panicked");
    }

    #[tokio::test]
    async fn pump_disconnects_when_coalesced_deltas_pass_the_cap_behind_a_stalled_writer() {
        // W-05 residual regression: before the cap, this exact traffic
        // (endless deltas, writer never draining) accumulated in the
        // pump's coalescing buffer without bound. Now crossing
        // MAX_COALESCED_DELTA_BYTES applies the blocked-event policy and
        // the pump disconnects the stream (drops the inbox) instead.
        let (inbox_tx, inbox_rx) = tokio::sync::mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, _writer_rx) = stalled_writer();
        let pump = spawn_client_event_pump(
            inbox_rx,
            writer_tx,
            "test-conn".to_string(),
            Duration::from_millis(50),
        );
        let chunk = "x".repeat(64 * 1024);
        // 17 x 64 KiB = 1,114,112 bytes > 1 MiB cap.
        for _ in 0..17 {
            inbox_tx
                .send(ServerEvent::TextDelta {
                    text: chunk.clone(),
                })
                .expect("inbox open while the pump is alive");
        }
        tokio::time::timeout(Duration::from_secs(10), pump)
            .await
            .expect("pump must disconnect a client whose deltas pass the cap")
            .expect("pump task panicked");
        assert!(
            inbox_tx.send(text_delta("late")).is_err(),
            "a disconnected pump drops the producer inbox"
        );
    }
}
