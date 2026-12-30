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
use crate::alphacode_app_core::protocol::{Request, ServerEvent, decode_request};
use crate::alphacode_app_core::provider::Provider;
use crate::alphacode_app_core::tool::Registry;
use crate::alphacode_app_core::transport::Stream;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tokio::io::BufReader;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;
type ChannelSubscriptions = Arc<RwLock<HashMap<String, HashMap<String, HashSet<String>>>>>;
const RELOAD_STARTING_GUARD_MAX_AGE: Duration = Duration::from_secs(30);
const REQUEST_HANDLER_STALL_THRESHOLDS_MS: [u64; 3] = [2_000, 10_000, 60_000];
const MAX_LIVE_AVAILABLE_MODELS_UPDATE_BYTES: usize = 64 * 1024;

fn forward_available_models_update(
    event: ServerEvent,
    last_snapshot: &mut Option<String>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    client_connection_id: &str,
) {
    // Ignore cosmetic relative-age changes so refreshes do not repaint every
    // connected picker when the route catalog itself is unchanged.
    let dedup_key = available_models_dedup_key(&event);
    if last_snapshot.as_ref() == Some(&dedup_key) {
        return;
    }

    let encoded_len = crate::protocol::encode_event(&event).len();
    if encoded_len > MAX_LIVE_AVAILABLE_MODELS_UPDATE_BYTES {
        let slim_event = names_only_available_models_event(&event);
        let slim_encoded = slim_event.as_ref().map(crate::protocol::encode_event);
        match (slim_event, slim_encoded) {
            (Some(slim_event), Some(slim_encoded))
                if slim_encoded.len() <= MAX_LIVE_AVAILABLE_MODELS_UPDATE_BYTES =>
            {
                crate::logging::info(&format!(
                    "Downgrading oversized bus AvailableModelsUpdated frame for connection {} ({} -> {} bytes)",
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
        *last_snapshot = Some(dedup_key);
        return;
    }

    let _ = client_event_tx.send(event);
    *last_snapshot = Some(dedup_key);
}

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
    let mut pending_models_update = false;
    let mut models_update_retry = tokio::time::interval(Duration::from_millis(250));
    models_update_retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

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
            // Bounded write (see client_writer): a stalled client must
            // not wedge this task holding the writer lock forever.
            if let Err(error) = write_direct_event(&writer_clone, &event).await {
                // A broken pipe here is routine (client reload/disconnect mid
                // broadcast), so keep the line short: a full Debug dump of e.g.
                // a SwarmStatus event prints every member and floods the log.
                let event_desc = format!("{:?}", std::mem::discriminant(&event));
                crate::logging::warn(&format!(
                    "event_forwarder write failed for connection {} while sending {}: {}",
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
                    tool_call_id: req.tool_call_id,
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
                    match done_event_disposition(done_id, processing_message_id) {
                        DoneEventDisposition::StaleAfterCancel => {
                            // The cancel path already cleared the id and the
                            // processing flags; this completion is the
                            // cancelled task reporting late. Not an error,
                            // and clearing again is idempotent — do it so a
                            // stuck "Working" indicator cannot survive.
                            crate::logging::debug(&format!(
                                "Done event id={done_id} arrived after cancel cleared processing state; ignoring"
                            ));
                            client_is_processing = false;
                            if let Some(session_id) = processing_session_id.take() {
                                crate::tool::clear_session_one_shot_dispatch_policy(
                                    &session_id,
                                );
                            }
                            let mut connections = client_connections.write().await;
                            if let Some(info) = connections.get_mut(&client_connection_id) {
                                info.is_processing = false;
                                info.current_tool_name = None;
                            }
                            continue;
                        }
                        DoneEventDisposition::Superseded => {
                            crate::logging::warn(&format!(
                                "Done event id={} doesn't match processing_message_id={:?}, dropping",
                                done_id, processing_message_id
                            ));
                            continue;
                        }
                        DoneEventDisposition::Current => {}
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
                    // A custom agent's one-shot dispatch policy covers
                    // exactly the turn it launched; drop it now so the
                    // restriction cannot leak into ordinary turns. The
                    // sticky `/mode` underneath is kept.
                    if let Some(session_id) = done_session.as_deref() {
                        crate::tool::clear_session_one_shot_dispatch_policy(session_id);
                    }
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
                        if let Some(event) = try_available_models_updated_event(&agent) {
                            pending_models_update = false;
                            forward_available_models_update(
                                event,
                                &mut last_available_models_snapshot,
                                &client_event_tx,
                                &client_connection_id,
                            );
                        } else if !pending_models_update {
                            crate::logging::info(&format!(
                                "Deferring ModelsUpdated push for busy connection {}",
                                client_connection_id
                            ));
                            pending_models_update = true;
                        }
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
                    // A remote client renders todos from the server, not from a
                    // local file it does not own. Previously the only consumer
                    // of this bus event was the swarm strip, so a client's todo
                    // panel only ever reflected the session's first snapshot.
                    Ok(BusEvent::TodoUpdated(event)) => {
                        if event.session_id == client_session_id {
                            let _ = client_event_tx.send(ServerEvent::TodosUpdated {
                                session_id: event.session_id,
                                todos: event.todos,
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
            _ = models_update_retry.tick(), if pending_models_update => {
                if let Some(event) = try_available_models_updated_event(&agent) {
                    pending_models_update = false;
                    forward_available_models_update(
                        event,
                        &mut last_available_models_snapshot,
                        &client_event_tx,
                        &client_connection_id,
                    );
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
                    if write_direct_event(&writer, &event).await.is_err() {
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
        {
            let ack_start = Instant::now();
            if write_direct_event(&writer, &ack).await.is_err() {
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

        match requests::dispatch(
            request,
            &mut requests::DispatchContext {
                agent: &mut agent,
                await_members_runtime: &await_members_runtime,
                channel_subscriptions: &channel_subscriptions,
                channel_subscriptions_by_session: &channel_subscriptions_by_session,
                client_connection_id: &client_connection_id,
                client_connections: &client_connections,
                client_count: &client_count,
                client_debug_response_tx: &client_debug_response_tx,
                client_debug_state: &client_debug_state,
                client_event_tx: &client_event_tx,
                client_is_processing: &mut client_is_processing,
                client_selfdev: &mut client_selfdev,
                client_session_id: &mut client_session_id,
                client_subscribed: &mut client_subscribed,
                current_client_instance_id: &mut current_client_instance_id,
                event_counter: &event_counter,
                event_history: &event_history,
                file_touch: &file_touch,
                friendly_name: &friendly_name,
                global_session_id: &global_session_id,
                last_available_models_snapshot: &mut last_available_models_snapshot,
                mcp_pool: &mcp_pool,
                processing_done_tx: &processing_done_tx,
                processing_message_id: &mut processing_message_id,
                processing_session_id: &mut processing_session_id,
                processing_task: &mut processing_task,
                provider: &provider,
                provider_template: &provider_template,
                registry: &registry,
                request_decoded_at,
                server_icon: &server_icon,
                server_name: &server_name,
                session_control: &mut session_control,
                sessions: &sessions,
                shared_context: &shared_context,
                shutdown_signals: &shutdown_signals,
                soft_interrupt_queues: &soft_interrupt_queues,
                stdin_responses: &stdin_responses,
                swarm_coordinators: &swarm_coordinators,
                swarm_enabled: &mut swarm_enabled,
                swarm_event_tx: &swarm_event_tx,
                swarm_members: &swarm_members,
                swarm_mutation_runtime: &swarm_mutation_runtime,
                swarm_plans: &swarm_plans,
                swarms_by_id: &swarms_by_id,
                writer: &writer,
            },
        )
        .await?
        {
            requests::DispatchOutcome::Handled => {}
            requests::DispatchOutcome::Continue => continue,
            requests::DispatchOutcome::Disconnect => break,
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

    // Scope/guard registry cleanup lives in cleanup_client_connection,
    // AFTER the processing task is aborted: clearing scope here left a
    // still-running turn's network tools ungated for the whole cleanup
    // window, and a successor attaching between check and clear lost its
    // fresh policy.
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

#[derive(Debug, PartialEq, Eq)]
enum DoneEventDisposition {
    Current,
    /// No message is processing: the cancel path cleared the id before the
    /// cancelled task's completion arrived (80+ WARNs in session evidence).
    StaleAfterCancel,
    /// A different message is processing; this completion must not clear it.
    Superseded,
}

fn done_event_disposition(
    done_id: u64,
    processing_message_id: Option<u64>,
) -> DoneEventDisposition {
    match processing_message_id {
        Some(id) if id == done_id => DoneEventDisposition::Current,
        Some(_) => DoneEventDisposition::Superseded,
        None => DoneEventDisposition::StaleAfterCancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_event_disposition_distinguishes_cancel_from_superseded() {
        assert_eq!(
            done_event_disposition(7, Some(7)),
            DoneEventDisposition::Current
        );
        assert_eq!(
            done_event_disposition(7, None),
            DoneEventDisposition::StaleAfterCancel
        );
        assert_eq!(
            done_event_disposition(7, Some(8)),
            DoneEventDisposition::Superseded
        );
    }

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
    async fn pump_never_drops_token_usage_behind_a_full_queue() {
        let (inbox_tx, inbox_rx) = tokio::sync::mpsc::unbounded_channel::<ServerEvent>();
        let (writer_tx, mut writer_rx) = stalled_writer();
        let pump = spawn_client_event_pump(
            inbox_rx,
            writer_tx,
            "test-conn".to_string(),
            Duration::from_secs(5),
        );
        inbox_tx
            .send(ServerEvent::TokenUsage {
                input: 10,
                output: 20,
                cache_read_input: None,
                cache_creation_input: None,
            })
            .expect("inbox open");
        settle_pump().await;
        drop(inbox_tx);
        match writer_rx.recv().await {
            Some(ServerEvent::Ack { id: 0 }) => {}
            other => panic!("expected the filler Ack, got {other:?}"),
        }
        match writer_rx.recv().await {
            Some(ServerEvent::TokenUsage { input, output, .. }) => {
                assert_eq!((input, output), (10, 20));
            }
            other => panic!("expected the held TokenUsage, got {other:?}"),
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

mod requests;

mod event_pump;
use event_pump::spawn_client_event_pump;

mod processing;
pub(super) use processing::{TurnEventRelay, process_message_streaming_mpsc, turn_terminal_event};
use processing::{
    cancel_processing_message, clear_soft_interrupts, move_tool_to_background,
    names_only_available_models_event, queue_soft_interrupt, start_processing_message,
    try_available_models_snapshot,
};
