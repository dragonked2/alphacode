//! Stateful request dispatch, separated from connection I/O.
use super::*;

pub(super) struct DispatchContext<'a> {
    pub(super) agent: &'a mut Arc<Mutex<Agent>>,
    pub(super) await_members_runtime: &'a AwaitMembersRuntime,
    pub(super) channel_subscriptions: &'a ChannelSubscriptions,
    pub(super) channel_subscriptions_by_session: &'a ChannelSubscriptions,
    pub(super) client_connection_id: &'a String,
    pub(super) client_connections: &'a Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    pub(super) client_count: &'a Arc<RwLock<usize>>,
    pub(super) client_debug_response_tx: &'a broadcast::Sender<(u64, String)>,
    pub(super) client_debug_state: &'a Arc<RwLock<ClientDebugState>>,
    pub(super) client_event_tx: &'a mpsc::UnboundedSender<ServerEvent>,
    pub(super) client_is_processing: &'a mut bool,
    pub(super) client_selfdev: &'a mut bool,
    pub(super) client_session_id: &'a mut String,
    pub(super) client_subscribed: &'a mut bool,
    pub(super) current_client_instance_id: &'a mut Option<String>,
    pub(super) event_counter: &'a Arc<std::sync::atomic::AtomicU64>,
    pub(super) event_history: &'a Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    pub(super) file_touch: &'a FileTouchService,
    pub(super) friendly_name: &'a Option<String>,
    pub(super) global_session_id: &'a Arc<RwLock<String>>,
    pub(super) last_available_models_snapshot: &'a mut Option<String>,
    pub(super) mcp_pool: &'a Arc<crate::mcp::SharedMcpPool>,
    pub(super) processing_done_tx: &'a mpsc::Sender<(u64, Result<()>, Option<String>)>,
    pub(super) processing_message_id: &'a mut Option<u64>,
    pub(super) processing_session_id: &'a mut Option<String>,
    pub(super) processing_task: &'a mut Option<tokio::task::JoinHandle<()>>,
    pub(super) provider: &'a Arc<dyn Provider>,
    pub(super) provider_template: &'a Arc<dyn Provider>,
    pub(super) registry: &'a Registry,
    pub(super) request_decoded_at: std::time::Instant,
    pub(super) server_icon: &'a String,
    pub(super) server_name: &'a String,
    pub(super) session_control: &'a mut SessionControlHandle,
    pub(super) sessions: &'a SessionAgents,
    pub(super) shared_context: &'a Arc<RwLock<HashMap<String, HashMap<String, SharedContext>>>>,
    pub(super) shutdown_signals: &'a Arc<RwLock<HashMap<String, InterruptSignal>>>,
    pub(super) soft_interrupt_queues: &'a SessionInterruptQueues,
    pub(super) stdin_responses:
        &'a Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<String>>>>,
    pub(super) swarm_coordinators: &'a Arc<RwLock<HashMap<String, String>>>,
    pub(super) swarm_enabled: &'a mut bool,
    pub(super) swarm_event_tx: &'a broadcast::Sender<SwarmEvent>,
    pub(super) swarm_members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub(super) swarm_mutation_runtime: &'a SwarmMutationRuntime,
    pub(super) swarm_plans: &'a Arc<RwLock<HashMap<String, VersionedPlan>>>,
    pub(super) swarms_by_id: &'a Arc<RwLock<HashMap<String, HashSet<String>>>>,
    pub(super) writer: &'a Arc<Mutex<crate::alphacode_app_core::transport::WriteHalf>>,
}

pub(super) enum DispatchOutcome {
    Handled,
    Continue,
    Disconnect,
}

pub(super) async fn dispatch(
    request: Request,
    ctx: &mut DispatchContext<'_>,
) -> Result<DispatchOutcome> {
    match &request {
        Request::Message { .. }
        | Request::Cancel { .. }
        | Request::SoftInterrupt { .. }
        | Request::CancelSoftInterrupts { .. }
        | Request::BackgroundTool { .. }
        | Request::Clear { .. }
        | Request::Rewind { .. }
        | Request::RewindUndo { .. }
        | Request::Ping { .. }
        | Request::GetState { .. }
        | Request::Subscribe { .. }
        | Request::GetHistory { .. }
        | Request::GetSessionTranscript { .. }
        | Request::GetModelCatalog { .. }
        | Request::GetCompactedHistory { .. }
        | Request::DebugCommand { .. }
        | Request::Reload { .. }
        | Request::ResumeSession { .. }
        | Request::ResumeAllSessions { .. }
        | Request::CycleModel { .. }
        | Request::RefreshModels { .. }
        | Request::SetPremiumMode { .. }
        | Request::SetModel { .. }
        | Request::SetRoute { .. }
        | Request::SetSubagentModel { .. }
        | Request::RunSubagent { .. }
        | Request::SetReasoningEffort { .. }
        | Request::SetServiceTier { .. }
        | Request::SetTransport { .. }
        | Request::SetCompactionMode { .. }
        | Request::SetDispatchPolicy { .. }
        | Request::RenameSession { .. }
        | Request::NotifyAuthChanged { .. }
        | Request::SwitchAnthropicAccount { .. }
        | Request::SwitchOpenAiAccount { .. }
        | Request::SetFeature { .. }
        | Request::Split { .. }
        | Request::Transfer { .. }
        | Request::Compact { .. }
        | Request::TriggerMemoryExtraction { .. }
        | Request::AgentRegister { .. }
        | Request::StdinResponse { .. }
        | Request::AgentTask { .. }
        | Request::AgentCapabilities { .. }
        | Request::AgentContext { .. }
        | Request::NotifySession { .. }
        | Request::Transcript { .. }
        | Request::InputShell { .. }
        | Request::DesktopCommand { .. }
        | Request::ClientDebugCommand { .. }
        | Request::ClientDebugResponse { .. } => sessions::dispatch(request, ctx).await,
        Request::CommShare { .. }
        | Request::CommRead { .. }
        | Request::CommMessage { .. }
        | Request::CommList { .. }
        | Request::CommListChannels { .. }
        | Request::CommChannelMembers { .. }
        | Request::CommProposePlan { .. }
        | Request::CommApprovePlan { .. }
        | Request::CommRejectPlan { .. }
        | Request::CommSeedGraph { .. }
        | Request::CommExpandNode { .. }
        | Request::CommCompleteNode { .. }
        | Request::CommInjectGap { .. }
        | Request::CommSpawn { .. }
        | Request::CommListModels { .. }
        | Request::CommStop { .. }
        | Request::CommAssignRole { .. }
        | Request::CommSummary { .. }
        | Request::CommStatus { .. }
        | Request::CommReport { .. }
        | Request::CommPlanStatus { .. }
        | Request::CommReadContext { .. }
        | Request::CommResyncPlan { .. }
        | Request::CommAssignTask { .. }
        | Request::CommAssignNext { .. }
        | Request::CommTaskControl { .. }
        | Request::CommSubscribeChannel { .. }
        | Request::CommUnsubscribeChannel { .. }
        | Request::CommAwaitMembers { .. } => communication::dispatch(request, ctx).await,
    }
}

mod communication;
mod sessions;
