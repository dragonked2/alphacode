use super::ClientConnectionInfo;
use super::client_lifecycle::process_message_streaming_mpsc;
use super::swarm::{
    WorkerCancelOutcome, attach_worker_run_abort, begin_worker_run, cancel_worker_runs,
    cas_coordinator, wait_worker_runs_exited,
};
use super::swarm_mutation_state::{
    PersistedSwarmMutationResponse, SwarmMutationRuntime, begin_or_replay, finish_request,
    request_key,
};
use super::{
    SessionInterruptQueues, SwarmEvent, SwarmEventType, SwarmMember, SwarmState, VersionedPlan,
    append_swarm_completion_report_instructions, broadcast_swarm_plan, broadcast_swarm_status,
    create_headless_session, fanout_session_event, persist_swarm_state_for, record_swarm_event,
    record_swarm_event_for_session, remove_background_tool_signal,
    remove_session_channel_subscriptions, remove_session_from_swarm,
    remove_session_interrupt_queue, set_member_task_label, truncate_detail, update_member_status,
    update_member_status_with_report,
};
use crate::alphacode_app_core::agent::Agent;
use crate::alphacode_app_core::config::SwarmSpawnMode;
use crate::alphacode_app_core::protocol::{NotificationType, ServerEvent};
use crate::alphacode_app_core::provider::Provider;
use crate::alphacode_app_core::session::Session;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Instant;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;
type ChannelSubscriptions = Arc<RwLock<HashMap<String, HashMap<String, HashSet<String>>>>>;
type ClientConnections = Arc<RwLock<HashMap<String, ClientConnectionInfo>>>;

/// Serialize spawn admission through member registration within one swarm.
/// Without a reservation or lock, many recursive agents can all observe the same
/// free slot and burst past the configured limit before any child is registered.
/// Weak entries avoid retaining locks for swarms that are no longer active.
fn spawn_admission_lock(swarm_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Weak<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut locks = locks
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(swarm_id).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(swarm_id.to_string(), Arc::downgrade(&lock));
    lock
}

/// Admission check for one spawn: recursive-spawn gate, hard member cap,
/// and the configured live-agent RAM budget. Returns the refusal message,
/// or `None` when the spawn may proceed. This is the single choke-point
/// check: `spawn_swarm_agent` runs it under the admission lock so every
/// spawn path (explicit spawn AND plan `assign_next` prefer_spawn /
/// spawn_if_needed, which previously bypassed all of it) is bounded, and
/// concurrent spawns cannot all observe the same free slot.
async fn spawn_admission_error(
    req_session_id: &str,
    swarm_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    configured_live_agent_limit: usize,
) -> Option<String> {
    let members = swarm_members.read().await;
    let Some(requester) = members.get(req_session_id) else {
        return Some("Not in a swarm.".to_string());
    };
    if requester.swarm_id.as_deref() != Some(swarm_id) {
        return Some("Not in a swarm.".to_string());
    }
    let is_root = requester.report_back_to_session_id.is_none();
    let root_session_id = super::swarm::swarm_ancestors(&members, req_session_id)
        .last()
        .cloned()
        .unwrap_or_else(|| req_session_id.to_string());
    // Count both all live members for the absolute hard cap and live spawned
    // agents for the configurable RAM-safety cap. User-created roots do not
    // consume worker slots; every recursively spawned descendant does.
    let (live_member_count, live_spawned_agent_count) = members
        .values()
        .filter(|member| member.swarm_id.as_deref() == Some(swarm_id))
        .filter(|member| super::member_consumes_swarm_capacity(member))
        .fold((0usize, 0usize), |(members, spawned), member| {
            (
                members + 1,
                spawned + usize::from(member.report_back_to_session_id.is_some()),
            )
        });
    drop(members);

    // Light and ad hoc swarms are deliberately one-level fan-out: only the
    // root session may create workers. Recursive spawning is an explicit
    // deep-swarm capability, keyed from the root's effort rather than the
    // requesting child's effort so a worker cannot opt itself into
    // unbounded growth.
    if !is_root {
        let root_is_deep = crate::session_effort::session_effort(&root_session_id)
            .as_deref()
            .is_some_and(crate::prompt::is_deep_swarm_effort);
        if !root_is_deep {
            return Some(format!(
                "Recursive swarm spawning is disabled for light and ad hoc swarms. Only the root session ({root_session_id}) may spawn agents unless that root is running in swarm-deep mode."
            ));
        }
    }

    // Keep an absolute hard ceiling even when the configurable limit is disabled.
    if live_member_count >= super::MAX_SWARM_MEMBERS {
        return Some(format!(
            "Swarm member limit reached (hard max {}). This swarm already has {live_member_count} live members; it cannot spawn more. Let existing agents finish and free up capacity, or narrow the task decomposition before spawning further.",
            super::MAX_SWARM_MEMBERS
        ));
    }

    // `swarm_max_concurrent_agents` is the machine-safety budget shared by
    // run_plan and deep recursive spawning.
    let live_agent_limit = (configured_live_agent_limit > 0)
        .then(|| configured_live_agent_limit.min(super::MAX_SWARM_MEMBERS));
    if live_agent_limit.is_some_and(|limit| live_spawned_agent_count >= limit) {
        let limit = live_agent_limit.unwrap_or(super::MAX_SWARM_MEMBERS);
        return Some(format!(
            "Swarm live-agent limit reached (max {limit}, configured by agents.swarm_max_concurrent_agents). This swarm already has {live_spawned_agent_count} active spawned agents. Let existing agents finish or stop them before spawning more."
        ));
    }
    None
}

/// Copy the coordinator's engagement scope policy (and grant provenance) to
/// a freshly spawned worker, server-side, BEFORE its initial-message turn
/// is dispatched. The tool-side inherit in `communicate` runs only after
/// the spawn response returns, so a worker started on an initial message
/// could issue network tool calls with the scope gate as a no-op for its
/// first turn. Inherit-never-widen, mirroring the tool-side rules: no
/// coordinator policy installs nothing; a worker's own policy is untouched
/// unless it was inherited from this coordinator (refresh).
fn inherit_coordinator_scope_server_side(
    coordinator_session_id: &str,
    worker_session_id: &str,
) -> bool {
    if worker_session_id.is_empty() || worker_session_id == coordinator_session_id {
        return false;
    }
    let Some(policy) = crate::tool::scope::session_scope_policy(coordinator_session_id) else {
        return false;
    };
    if crate::tool::scope::session_scope_policy(worker_session_id).is_some() {
        let inherited_from_this_coordinator =
            crate::tool::scope::session_scope_grant(worker_session_id).is_some_and(|grant| {
                grant.source.starts_with(&format!(
                    "inherited_from_coordinator:{coordinator_session_id} "
                )) || grant.source == format!("inherited_from_coordinator:{coordinator_session_id}")
            });
        if !inherited_from_this_coordinator {
            return false;
        }
    }
    match crate::tool::scope::session_scope_grant(coordinator_session_id) {
        Some(grant) => {
            let inherited = crate::tool::scope::ScopeGrant {
                source: format!(
                    "inherited_from_coordinator:{coordinator_session_id} via {}",
                    grant.source
                ),
                summary: grant.summary,
                granted_at: grant.granted_at,
            };
            crate::tool::scope::set_session_scope_with_grant(worker_session_id, policy, inherited);
        }
        None => crate::tool::scope::set_session_scope(worker_session_id, Some(policy)),
    }
    crate::logging::info(&format!(
        "[server:spawn] worker {worker_session_id} inherited engagement scope from coordinator {coordinator_session_id} before initial dispatch"
    ));
    true
}

/// Look up the most recent terminal env snapshot for the live client connection
/// driving `session_id`, so spawn hooks target that client's terminal instead
/// of the long-lived server's stale startup env (#405). Prefers the most
/// recently seen connection when a session has more than one client attached.
async fn client_terminal_env_for_session(
    session_id: &str,
    client_connections: &ClientConnections,
) -> Vec<(String, String)> {
    let connections = client_connections.read().await;
    connections
        .values()
        .filter(|info| info.session_id == session_id && !info.terminal_env.is_empty())
        .max_by_key(|info| info.last_seen)
        .map(|info| info.terminal_env.clone())
        .unwrap_or_default()
}

/// Mirror the attached client's terminal env into the hooks registry before a
/// turn runs, so turn and tool hooks target that client's terminal instead of
/// the server's startup env (#405). A missing snapshot keeps the last one.
pub(super) async fn sync_hook_client_env(session_id: &str, client_connections: &ClientConnections) {
    let env = client_terminal_env_for_session(session_id, client_connections).await;
    if !env.is_empty() {
        crate::hooks::set_session_client_env(session_id, env);
    }
}

fn create_visible_spawn_session(
    working_dir: Option<&str>,
    model_override: Option<&str>,
    provider_key_override: Option<&str>,
    route_api_method_override: Option<&str>,
    effort_override: Option<&str>,
    selfdev_requested: bool,
) -> anyhow::Result<(String, PathBuf)> {
    let cwd = working_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let mut session = Session::create(None, None);
    session.working_dir = Some(cwd.display().to_string());
    if let Some(model) = model_override {
        session.model = Some(model.to_string());
    }
    if let Some(provider_key) = provider_key_override {
        session.provider_key = Some(provider_key.to_string());
    }
    if let Some(route_api_method) = route_api_method_override
        .map(str::trim)
        .filter(|route| !route.is_empty())
    {
        session.route_api_method = Some(route_api_method.to_string());
    }
    if let Some(effort) = effort_override.map(str::trim).filter(|e| !e.is_empty()) {
        // Persisted effort is restored (and validated against the resolved
        // provider/model) by `restore_reasoning_effort_from_session` when the
        // headed client attaches to this session.
        session.reasoning_effort = Some(effort.to_string());
    }
    if selfdev_requested {
        session.set_canary("self-dev");
    }
    session.save()?;

    Ok((session.id.clone(), cwd))
}

async fn resolve_spawn_working_dir(
    requested_working_dir: Option<String>,
    req_session_id: &str,
    sessions: &SessionAgents,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> Option<String> {
    if requested_working_dir
        .as_deref()
        .is_some_and(|dir| !dir.trim().is_empty())
    {
        return requested_working_dir;
    }

    if let Some(agent_dir) = {
        let agent_sessions = sessions.read().await;
        agent_sessions.get(req_session_id).and_then(|agent| {
            agent
                .try_lock()
                .ok()
                .and_then(|agent_guard| agent_guard.working_dir().map(str::to_string))
        })
    } && !agent_dir.trim().is_empty()
    {
        return Some(agent_dir);
    }

    swarm_members
        .read()
        .await
        .get(req_session_id)
        .and_then(|member| member.working_dir.as_ref())
        .map(|dir| dir.display().to_string())
        .filter(|dir| !dir.trim().is_empty())
}

/// Launch a headed window for `session_id`, exporting the given spawn context
/// (`ALPHACODE_SPAWN_KIND`, swarm/coordinator ids, ...) to spawn hooks and
/// spawned terminals so external programs can reroute the window.
fn spawn_visible_session_window_with_context(
    session_id: &str,
    cwd: &std::path::Path,
    selfdev_requested: bool,
    provider_key: Option<&str>,
    context: &crate::session_launch::SessionSpawnContext,
) -> anyhow::Result<bool> {
    let exe = crate::build::client_update_candidate(selfdev_requested)
        .map(|(path, _label)| path)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("alphacode"));
    if selfdev_requested {
        crate::session_launch::spawn_selfdev_in_new_terminal_with_context(
            &exe,
            session_id,
            cwd,
            provider_key,
            context,
        )
    } else {
        crate::session_launch::spawn_resume_in_new_terminal_with_context(
            &exe,
            session_id,
            cwd,
            provider_key,
            context,
        )
    }
}

fn provider_key_for_spawn_model(
    model: Option<&str>,
    provider_key_override: Option<&str>,
) -> Option<String> {
    if let Some(provider_key) = provider_key_override
        .map(str::trim)
        .filter(|provider_key| !provider_key.is_empty())
    {
        return Some(provider_key.to_string());
    }

    let model = model?.trim();
    if model.is_empty() {
        return None;
    }

    if let Some((prefix, _rest)) = model.split_once(':') {
        let prefix = prefix.trim();
        if crate::provider::provider_from_model_key(prefix).is_some()
            || crate::provider_catalog::resolve_openai_compatible_profile_selection(prefix)
                .is_some()
            || crate::config::config().providers.contains_key(prefix)
        {
            return Some(prefix.to_string());
        }
    }

    crate::provider::provider_for_model(model).map(str::to_string)
}

/// The model/auth identity a spawned swarm agent should inherit from its
/// coordinator. Resolved with a persisted-session fallback so it stays correct
/// even when the coordinator agent is mid-turn (its mutex held), which is the
/// common case because spawns are issued from inside the coordinator's turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CoordinatorSpawnIdentity {
    pub model: Option<String>,
    pub provider_key: Option<String>,
    pub route_api_method: Option<String>,
    pub is_canary: bool,
}

/// The resolved model + auth route a spawned swarm agent should be created
/// with, after reconciling `agents.swarm_model` config against the
/// coordinator's identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SwarmSpawnSelection {
    pub model: Option<String>,
    pub provider_key: Option<String>,
    pub route_api_method: Option<String>,
}

/// Resolve the coordinator's model/auth identity without blocking on its agent
/// mutex. During an active coordinator turn the agent lock is held for the
/// whole turn, so `try_lock` fails exactly when a spawn is issued. We fall back
/// to the persisted session snapshot so spawned agents still inherit the
/// coordinator's model, provider key, and auth route instead of silently
/// dropping to the config default (e.g. Claude OAuth instead of the API route).
async fn resolve_coordinator_spawn_identity(
    req_session_id: &str,
    sessions: &SessionAgents,
) -> CoordinatorSpawnIdentity {
    if let Some(agent) = {
        let agent_sessions = sessions.read().await;
        agent_sessions.get(req_session_id).cloned()
    } && let Ok(agent_guard) = agent.try_lock()
    {
        return CoordinatorSpawnIdentity {
            model: Some(agent_guard.provider_model()),
            provider_key: agent_guard.session_provider_key(),
            route_api_method: agent_guard.session_route_api_method(),
            is_canary: agent_guard.is_canary(),
        };
    }

    // Agent busy (mid-turn) or not resident: read the authoritative persisted
    // session snapshot instead of falling back to config defaults.
    match Session::load_startup_stub(req_session_id) {
        Ok(session) => {
            let identity = CoordinatorSpawnIdentity {
                model: session.model.clone(),
                provider_key: session.provider_key.clone(),
                route_api_method: session.route_api_method.clone(),
                is_canary: session.is_canary,
            };
            crate::logging::info(&format!(
                "Swarm spawn: coordinator {} agent busy/unavailable, inheriting identity from persisted session (model={:?} provider_key={:?} route={:?} canary={})",
                req_session_id,
                identity.model,
                identity.provider_key,
                identity.route_api_method,
                identity.is_canary,
            ));
            identity
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "Swarm spawn: failed to load persisted coordinator session {} for model inheritance: {} (spawned agent will use server defaults)",
                req_session_id, error
            ));
            CoordinatorSpawnIdentity::default()
        }
    }
}

/// Split a configured swarm model that carries an explicit auth-route prefix
/// (`openai-api:`, `openai-oauth:`, `claude-api:`, `claude-oauth:`) into a
/// structured selection so spawned sessions pin the exact provider + auth
/// method instead of guessing from the bare model name.
///
/// Example: `agents.swarm_model = "openai-api:gpt-5.5"` resolves to
/// `model = gpt-5.5`, `provider_key = openai-api-key`,
/// `route_api_method = openai-api-key`, which makes every spawned agent use
/// GPT-5.5 on the OpenAI API key route regardless of the coordinator's model.
///
/// Returns `None` for models without such a prefix, or for prefixes that carry
/// no API-vs-OAuth decision (bare provider aliases, OpenRouter, Copilot, ...).
/// Those keep their prefixed model and route correctly via the existing
/// session-restore path.
fn explicit_route_for_configured_model(model: &str) -> Option<SwarmSpawnSelection> {
    let (_, prefix, bare) = crate::provider::explicit_model_provider_prefix(model)?;
    let bare = bare.trim();
    if bare.is_empty() {
        return None;
    }
    // Only the dual-auth (Anthropic/OpenAI OAuth-vs-API) prefixes carry an
    // explicit credential decision worth pinning. The canonical parser maps the
    // prefix to its stable route id, which `ModelRouteApiMethod::parse` round-
    // trips back to the exact auth method when the spawned session is restored.
    let route_id =
        crate::alphacode_provider_core::AuthRoute::parse_explicit_credential_prefix(prefix)?
            .route_api_method();
    Some(SwarmSpawnSelection {
        model: Some(bare.to_string()),
        provider_key: Some(route_id.to_string()),
        route_api_method: Some(route_id.to_string()),
    })
}

/// True when a model string is one of the "inherit the coordinator" sentinels.
fn is_inherit_sentinel(model: &str) -> bool {
    let trimmed = model.trim();
    trimmed.eq_ignore_ascii_case("inherit") || trimmed.eq_ignore_ascii_case("coordinator")
}

/// True when a model string is the "auto" sentinel: resolve against the live
/// route catalog (availability first, then cost) instead of naming a model.
/// The `swarm` tool schema advertises this behaviour, so the resolver must
/// honour it — treating `auto` as a literal model name spawns a worker on a
/// nonexistent model (or silently degrades it onto a fallback route).
fn is_auto_sentinel(model: &str) -> bool {
    model.trim().eq_ignore_ascii_case("auto")
}

/// Resolve an `auto` model request against the live route catalog: pick the
/// cheapest available route (see
/// [`crate::alphacode_provider_core::pick_auto_route`] for the ranking) and
/// reconcile it against the coordinator exactly like an explicit request for
/// that route, so route pinning (explicit auth-route prefixes) behaves the
/// same whether the model was named or auto-picked. Returns the selection,
/// the picked route's routable id, and a human-readable reason for the log.
/// `None` when the catalog has no available route at all.
#[cfg(test)]
fn auto_spawn_selection(
    routes: &[crate::alphacode_provider_core::ModelRoute],
    coordinator: &CoordinatorSpawnIdentity,
) -> Option<(SwarmSpawnSelection, String, String)> {
    auto_spawn_selection_excluding(routes, coordinator, &HashSet::new())
}

/// [`auto_spawn_selection`] with routes already assigned to other workers in
/// this swarm removed from consideration.
///
/// `auto` used to resolve every worker in a fan-out onto the same cheapest
/// route, so a coordinator spawning eight agents got eight copies of one model
/// while the rest of the catalog sat idle. Passing the routes already in use
/// spreads the fan-out across distinct available models, and only falls back
/// to reuse when every available route is already assigned.
fn auto_spawn_selection_excluding(
    routes: &[crate::alphacode_provider_core::ModelRoute],
    coordinator: &CoordinatorSpawnIdentity,
    in_use: &HashSet<String>,
) -> Option<(SwarmSpawnSelection, String, String)> {
    // `in_use` holds bare model ids as reported by each worker's provider
    // (`agent.provider_model()`), while the picker excludes `routable_id`s
    // (provider-prefixed). Translate, so a worker already using the automatic
    // free route alias excludes every route serving that model rather than
    // silently surviving the filter under a different id.
    let excluded: HashSet<String> = routes
        .iter()
        .filter(|route| in_use.contains(&route.model))
        .map(crate::alphacode_provider_core::ModelRoute::routable_id)
        .collect();
    let index = crate::alphacode_provider_core::pick_auto_route(routes, &excluded)
        // Every available route is already assigned: reuse one rather than
        // failing the spawn.
        .or_else(|| crate::alphacode_provider_core::pick_auto_route(routes, &HashSet::new()))?;
    let route = &routes[index];
    let routable_id = route.routable_id();
    let reason = match route.estimated_reference_cost_micros() {
        Some(micros) => format!(
            "cheapest available route: {} via {} [{}] (~${:.2}/ref-task)",
            route.model,
            route.provider,
            route.api_method,
            micros as f64 / 1_000_000.0
        ),
        None => format!(
            "available route without cost metadata: {} via {} [{}]",
            route.model, route.provider, route.api_method
        ),
    };
    let selection = selection_for_concrete_model(routable_id.clone(), coordinator);
    Some((selection, routable_id, reason))
}

/// The route catalog for spawn decisions, from the same sources
/// `comm_list_models` reports: the coordinator agent's live catalog when its
/// lock is free, otherwise the provider template's catalog.
async fn spawn_route_catalog(
    req_session_id: &str,
    sessions: &SessionAgents,
    provider_template: &Arc<dyn Provider>,
) -> Vec<crate::alphacode_provider_core::ModelRoute> {
    let agent = {
        let agent_sessions = sessions.read().await;
        agent_sessions.get(req_session_id).cloned()
    };
    match agent.as_ref().and_then(|agent| agent.try_lock().ok()) {
        Some(agent_guard) => agent_guard.model_routes(),
        None => provider_template.model_routes(),
    }
}

/// Every model currently assigned to a live worker in the coordinator's swarm.
///
/// Used to keep an `auto` fan-out from stacking all workers on the same
/// cheapest route. Members that have already finished or failed free their
/// route so a later spawn can reuse it. The coordinator's own route is not
/// excluded: a worker on the coordinator's model is legitimate, it just should
/// not be the only thing the fan-out ever produces.
async fn live_swarm_routes(
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    req_session_id: &str,
) -> HashSet<String> {
    let members = swarm_members.read().await;
    let swarm_id = members.get(req_session_id).and_then(|m| m.swarm_id.clone());
    let Some(swarm_id) = swarm_id else {
        return HashSet::new();
    };
    members
        .values()
        .filter(|member| member.swarm_id.as_deref() == Some(swarm_id.as_str()))
        .filter(|member| member.session_id != req_session_id)
        .filter(|member| {
            !matches!(
                member.status.as_str(),
                "completed" | "failed" | "stopped" | "cancelled" | "done"
            )
        })
        .filter_map(|member| member.runtime.model.clone())
        .collect()
}

/// Best-effort `(model, provider, api_method)` identity of a spawn selection
/// within the catalog, for the failover picker. Matches on the routable id
/// first, then on the bare model name. When the selection names no catalog
/// route (e.g. an inherited coordinator model the catalog lists under a
/// different id), the provider/method come back empty, which the picker
/// treats as "unknown method" and handles conservatively.
fn catalog_identity_for_selection(
    routes: &[crate::alphacode_provider_core::ModelRoute],
    selection: &SwarmSpawnSelection,
) -> (String, String, String) {
    let Some(model) = selection
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    else {
        return (String::new(), String::new(), String::new());
    };
    if let Some(route) = routes
        .iter()
        .find(|route| route.routable_id() == model || route.model == model)
    {
        return (
            route.model.clone(),
            route.provider.clone(),
            route.api_method.clone(),
        );
    }
    (model.to_string(), String::new(), String::new())
}

/// Selection that inherits the coordinator's model, provider key, and route.
fn inherit_coordinator_selection(coordinator: &CoordinatorSpawnIdentity) -> SwarmSpawnSelection {
    SwarmSpawnSelection {
        model: coordinator.model.clone(),
        provider_key: coordinator
            .provider_key
            .clone()
            .or_else(|| provider_key_for_spawn_model(coordinator.model.as_deref(), None)),
        route_api_method: coordinator.route_api_method.clone(),
    }
}

/// Selection for a concrete model string (optionally route-prefixed like
/// `openai-api:gpt-5.5`), reconciled against the coordinator's identity.
fn selection_for_concrete_model(
    model: String,
    coordinator: &CoordinatorSpawnIdentity,
) -> SwarmSpawnSelection {
    // Users may name a product model token (the label a picker row shows)
    // instead of the internal routing id. Resolve it before it is forwarded
    // upstream, where a display label is not a routable model.
    if let Some(resolved) =
        crate::alphacode_app_core::agent::free_pool_rotation::resolve_public_model_token(&model)
    {
        return selection_for_concrete_model(resolved.to_string(), coordinator);
    }
    // A model may pin an explicit provider + auth route via a prefix
    // (e.g. "openai-api:gpt-5.5"). Honor it directly so spawned agents do
    // NOT inherit the coordinator's model/auth and instead use the
    // requested model on the requested API route.
    if let Some(selection) = explicit_route_for_configured_model(&model) {
        return selection;
    }

    // A concrete model only inherits the coordinator's provider_key/route
    // when it targets the same model; otherwise the route would point at
    // the wrong provider/auth mode.
    if coordinator.model.as_deref() == Some(model.as_str()) {
        SwarmSpawnSelection {
            model: Some(model.clone()),
            provider_key: coordinator
                .provider_key
                .clone()
                .or_else(|| provider_key_for_spawn_model(Some(&model), None)),
            route_api_method: coordinator.route_api_method.clone(),
        }
    } else {
        SwarmSpawnSelection {
            provider_key: provider_key_for_spawn_model(Some(&model), None),
            model: Some(model),
            route_api_method: None,
        }
    }
}

fn resolve_swarm_spawn_selection(
    requested_model: Option<String>,
    configured_swarm_model: Option<String>,
    coordinator: &CoordinatorSpawnIdentity,
) -> SwarmSpawnSelection {
    // A per-spawn requested model (the `model` param on `swarm spawn`) takes
    // precedence over the `agents.swarm_model` config pin. An explicit
    // `inherit`/`coordinator` request forces coordinator inheritance even when
    // the config pins a different model.
    let requested_model = requested_model
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    if let Some(requested) = requested_model {
        if is_inherit_sentinel(&requested) {
            return inherit_coordinator_selection(coordinator);
        }
        // Defensive fallback: callers should pre-resolve `auto` against the live
        // route catalog, but if it leaks through treat it as inherit rather than
        // attempting to spawn a nonexistent literal "auto" model.
        if is_auto_sentinel(&requested) {
            return inherit_coordinator_selection(coordinator);
        }
        return selection_for_concrete_model(requested, coordinator);
    }

    // Treat empty strings and the explicit "inherit"/"coordinator" sentinels as
    // "no override": spawned swarm agents should inherit the coordinator's model
    // unless `agents.swarm_model` is deliberately set to a concrete model. This
    // avoids the surprising case where a stale `swarm_model` config pins every
    // spawned agent to an unrelated model/provider.
    let configured_swarm_model = configured_swarm_model
        .filter(|model| !model.trim().is_empty() && !is_inherit_sentinel(model));

    match configured_swarm_model {
        Some(model) if is_auto_sentinel(&model) => inherit_coordinator_selection(coordinator),
        Some(model) => selection_for_concrete_model(model, coordinator),
        None => inherit_coordinator_selection(coordinator),
    }
}

/// Whether a resolved swarm selection would spawn on a *different* route
/// than the coordinator's own authenticated one. Only then is it meaningful
/// to re-spawn on the coordinator's route when the requested one fails
/// (audit S2): retrying the same route would just fail again.
fn swarm_spawn_differs_from_coordinator(
    selection: &SwarmSpawnSelection,
    coordinator: &CoordinatorSpawnIdentity,
) -> bool {
    let same_model = match (selection.model.as_deref(), coordinator.model.as_deref()) {
        (Some(a), Some(b)) => a == b,
        (None, None) => true,
        _ => false,
    };
    !(same_model
        && selection.provider_key == coordinator.provider_key
        && selection.route_api_method == coordinator.route_api_method)
}

fn persist_headed_startup_message(session_id: &str, message: &str) {
    crate::logging::info(&format!(
        "Headed spawn: persisting startup submission for {session_id} (chars={}) to client-input handoff file",
        message.chars().count(),
    ));
    crate::client_input::save_startup_submission_for_session(
        session_id,
        message.to_string(),
        Vec::new(),
    );
}

fn clear_headed_startup_message(session_id: &str) {
    if let Ok(alphacode_dir) = crate::storage::alphacode_dir() {
        let path = alphacode_dir.join(format!("client-input-{}", session_id));
        let _ = std::fs::remove_file(path);
    }
}

fn cleanup_prepared_visible_spawn_session(session_id: &str) {
    clear_headed_startup_message(session_id);
    if let Ok(path) = crate::session::session_path(session_id) {
        let _ = std::fs::remove_file(path);
    }
    if let Ok(path) = crate::session::session_journal_path(session_id) {
        let _ = std::fs::remove_file(path);
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_visible_spawn_session<F>(
    working_dir: Option<&str>,
    model_override: Option<&str>,
    provider_key_override: Option<&str>,
    route_api_method_override: Option<&str>,
    effort_override: Option<&str>,
    selfdev_requested: bool,
    startup_message: Option<&str>,
    launch_visible: F,
) -> anyhow::Result<(String, bool)>
where
    F: FnOnce(&str, &std::path::Path, bool, Option<&str>) -> anyhow::Result<bool>,
{
    let provider_key = provider_key_for_spawn_model(model_override, provider_key_override);
    let (new_session_id, cwd) = create_visible_spawn_session(
        working_dir,
        model_override,
        provider_key.as_deref(),
        route_api_method_override,
        effort_override,
        selfdev_requested,
    )?;

    if let Some(message) = startup_message {
        persist_headed_startup_message(&new_session_id, message);
    }

    match launch_visible(
        &new_session_id,
        &cwd,
        selfdev_requested,
        provider_key.as_deref(),
    ) {
        Ok(launched) => {
            if !launched {
                cleanup_prepared_visible_spawn_session(&new_session_id);
            }
            Ok((new_session_id, launched))
        }
        Err(error) => {
            cleanup_prepared_visible_spawn_session(&new_session_id);
            Err(error)
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "visible spawn registration updates swarm state, event history, and UI delivery metadata together"
)]
async fn register_visible_spawned_member(
    session_id: &str,
    swarm_id: &str,
    working_dir: Option<&str>,
    has_startup_message: bool,
    report_back_to_session_id: Option<&str>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
) {
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let now = Instant::now();
    let friendly_name = crate::id::extract_session_name(session_id)
        .map(|name| name.to_string())
        .unwrap_or_else(|| session_id.to_string());
    let (status, detail) = if has_startup_message {
        ("running".to_string(), Some("startup queued".to_string()))
    } else {
        ("spawned".to_string(), Some("launching client".to_string()))
    };

    {
        let mut members = swarm_members.write().await;
        members.insert(
            session_id.to_string(),
            SwarmMember {
                session_id: session_id.to_string(),
                event_tx,
                event_txs: HashMap::new(),
                working_dir: working_dir.map(PathBuf::from),
                swarm_id: Some(swarm_id.to_string()),
                swarm_enabled: true,
                status,
                detail,
                task_label: None,
                friendly_name: Some(friendly_name),
                report_back_to_session_id: report_back_to_session_id.map(str::to_string),
                latest_completion_report: None,
                role: "agent".to_string(),
                joined_at: now,
                last_status_change: now,
                is_headless: false,
                output_tail: None,
                todo_progress: None,
                todo_items: Vec::new(),
                runtime: crate::protocol::SwarmMemberRuntime::default(),
            },
        );
    }

    {
        let mut swarms = swarms_by_id.write().await;
        swarms
            .entry(swarm_id.to_string())
            .or_insert_with(HashSet::new)
            .insert(session_id.to_string());
    }

    record_swarm_event_for_session(
        session_id,
        SwarmEventType::MemberChange {
            action: "joined".to_string(),
        },
        swarm_members,
        event_history,
        event_counter,
        swarm_event_tx,
    )
    .await;
    broadcast_swarm_status(swarm_id, swarm_members, swarms_by_id).await;
}

/// Shared context for one headless-spawn attempt, so the primary spawn and
/// every fallback attempt in the chain call `create_headless_session` with
/// identical wiring and differ only in the route selection.
struct HeadlessSpawnContext<'a> {
    sessions: &'a SessionAgents,
    global_session_id: &'a Arc<RwLock<String>>,
    provider_template: &'a Arc<dyn Provider>,
    cmd: &'a str,
    swarm_members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &'a Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &'a Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &'a Arc<RwLock<HashMap<String, VersionedPlan>>>,
    soft_interrupt_queues: &'a SessionInterruptQueues,
    coordinator_is_canary: bool,
    spawn_effort: Option<String>,
    mcp_pool: &'a Arc<crate::mcp::SharedMcpPool>,
    req_session_id: &'a str,
}

/// One headless-spawn attempt on `selection`'s route; returns the new
/// session id. Extracted from `spawn_swarm_agent` so the failover chain can
/// retry the identical spawn on alternate routes.
async fn attempt_headless_spawn(
    ctx: &HeadlessSpawnContext<'_>,
    selection: &SwarmSpawnSelection,
) -> anyhow::Result<String> {
    let result_json = create_headless_session(
        ctx.sessions,
        ctx.global_session_id,
        ctx.provider_template,
        ctx.cmd,
        ctx.swarm_members,
        ctx.swarms_by_id,
        ctx.swarm_coordinators,
        ctx.swarm_plans,
        ctx.soft_interrupt_queues,
        ctx.coordinator_is_canary,
        selection.model.clone(),
        selection.provider_key.clone(),
        selection.route_api_method.clone(),
        ctx.spawn_effort.clone(),
        Some(Arc::clone(ctx.mcp_pool)),
        Some(ctx.req_session_id.to_string()),
    )
    .await?;
    serde_json::from_str::<serde_json::Value>(&result_json)
        .ok()
        .and_then(|value| {
            value
                .get("session_id")
                .and_then(|session_id| session_id.as_str())
                .map(|session_id| session_id.to_string())
        })
        .ok_or_else(|| anyhow::anyhow!("Failed to parse spawned session id"))
}

/// Maximum alternate routes the spawn failover chain tries after the primary
/// route fails, before falling back to the coordinator's own route. Bounded
/// so a catalog-wide outage fails the spawn promptly instead of burning one
/// session-creation attempt per route.
const MAX_SPAWN_FALLBACK_ALTERNATES: usize = 2;

#[expect(
    clippy::too_many_arguments,
    reason = "server-side swarm spawning needs session, swarm state, provider, and event sinks together"
)]
pub(super) async fn spawn_swarm_agent(
    req_session_id: &str,
    swarm_id: &str,
    working_dir: Option<String>,
    initial_message: Option<String>,
    spawn_mode: Option<SwarmSpawnMode>,
    requested_model: Option<String>,
    requested_effort: Option<String>,
    label: Option<String>,
    sessions: &SessionAgents,
    global_session_id: &Arc<RwLock<String>>,
    provider_template: &Arc<dyn Provider>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
    mcp_pool: &Arc<crate::mcp::SharedMcpPool>,
    soft_interrupt_queues: &SessionInterruptQueues,
    client_connections: &ClientConnections,
) -> anyhow::Result<String> {
    // Admission choke-point: hold this swarm's admission lock through
    // member registration and run the capacity/recursive check here, so
    // BOTH spawn paths (explicit spawn and assign_next) are bounded and
    // concurrent spawns serialize against the same population snapshot.
    let admission_lock = spawn_admission_lock(swarm_id);
    let _admission_guard = admission_lock.lock().await;
    if let Some(message) = spawn_admission_error(
        req_session_id,
        swarm_id,
        swarm_members,
        crate::config::config().agents.swarm_max_concurrent_agents,
    )
    .await
    {
        return Err(anyhow::anyhow!(message));
    }
    let resolved_working_dir =
        resolve_spawn_working_dir(working_dir, req_session_id, sessions, swarm_members).await;
    let coordinator = resolve_coordinator_spawn_identity(req_session_id, sessions).await;
    let coordinator_is_canary = coordinator.is_canary;
    // Capture the requesting client's terminal env so spawn hooks place the new
    // window in the terminal the user is attached to, not the server's stale
    // startup env (#405).
    let client_terminal_env =
        client_terminal_env_for_session(req_session_id, client_connections).await;
    let agents_config = &crate::config::config().agents;
    let mut requested_model = requested_model;
    // Use the live route picker by default to spread swarm workers across
    // available models/providers and avoid concentrating requests on the
    // coordinator's rate-limited route. Explicit choices still take priority.
    // Precedence: explicit per-spawn request > `agents.swarm_model` >
    // `[models] swarm`/`default` preference (capability-checked
    // against the cached catalog when one has synced) > `auto`.
    let mut configured_swarm_model = agents_config
        .swarm_model
        .clone()
        .or_else(|| {
            crate::alphacode_platform::agent_models::preferred_model(
                &crate::alphacode_platform::cached_catalog(),
                &crate::alphacode_platform::model_prefs(),
                crate::alphacode_platform::agent_models::AgentRole::SwarmWorker,
                None,
            )
            .map(|resolved| {
                crate::logging::info(&format!(
                    "Swarm spawn model from [models] preference: {}",
                    resolved.explanation
                ));
                resolved.route_key
            })
        })
        .or_else(|| Some("auto".to_string()));
    let resolved_spawn_mode = spawn_mode.unwrap_or(agents_config.swarm_spawn_mode);
    // `auto` resolution: the tool schema promises that `auto` selects from
    // live availability and cost metadata, but the pure resolver below only
    // knows concrete models and the inherit sentinels — left alone it would
    // spawn a worker on a literal model named "auto". Resolve `auto` (whether
    // requested per-spawn or pinned via `agents.swarm_model`) against the
    // live catalog first and hand the resolver the picked routable id, so
    // every downstream path (visible spawn, headless spawn, failover chain)
    // sees a concrete route. When the catalog has no available route, fall
    // back to coordinator inheritance rather than a literal "auto".
    let requested_is_auto = requested_model.as_deref().is_some_and(is_auto_sentinel);
    let configured_is_auto = !requested_is_auto
        && requested_model
            .as_deref()
            .is_none_or(|model| model.trim().is_empty())
        && configured_swarm_model
            .as_deref()
            .is_some_and(is_auto_sentinel);
    if requested_is_auto || configured_is_auto {
        let routes = spawn_route_catalog(req_session_id, sessions, provider_template).await;
        // Routes already assigned to live workers in this swarm. Spreading an
        // `auto` fan-out across distinct routes avoids eight copies of one
        // model while the rest of the connected catalog sits unused.
        let in_use = live_swarm_routes(swarm_members, req_session_id).await;
        match auto_spawn_selection_excluding(&routes, &coordinator, &in_use) {
            Some((_selection, routable_id, reason)) => {
                crate::logging::info(&format!(
                    "Swarm spawn auto resolution: {reason} -> spawn model {routable_id}"
                ));
                if requested_is_auto {
                    requested_model = Some(routable_id);
                } else {
                    configured_swarm_model = Some(routable_id);
                }
            }
            None => {
                crate::logging::warn(
                    "Swarm spawn auto resolution: route catalog has no available route; falling back to coordinator inheritance",
                );
                if requested_is_auto {
                    requested_model = Some("inherit".to_string());
                } else {
                    configured_swarm_model = None;
                }
            }
        }
    }
    let selection = resolve_swarm_spawn_selection(
        requested_model.clone(),
        configured_swarm_model.clone(),
        &coordinator,
    );
    let spawn_model = selection.model.clone();
    let spawn_provider_key = selection.provider_key.clone();
    let spawn_route_api_method = selection.route_api_method.clone();
    // Quality first: an unspecified spawn effort must not fall through to a
    // cheap provider default. Default workers to the strongest ordinary rung
    // so delegated work reasons at full depth; an explicit value (or a swarm
    // sentinel) still wins, and each provider clamps to what its model
    // advertises.
    let spawn_effort = requested_effort
        .as_deref()
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(str::to_string)
        .or_else(|| {
            Some(
                crate::alphacode_provider_core::reasoning::strongest_selectable_effort(
                    crate::alphacode_provider_core::OPENAI_SELECTABLE_EFFORTS,
                )?
                .to_string(),
            )
        });
    crate::logging::info(&format!(
        "Swarm spawn model resolution: requested_model={:?} requested_effort={:?} configured_swarm_model={:?} coordinator_model={:?} coordinator_provider_key={:?} coordinator_route={:?} -> spawn_model={:?} spawn_provider_key={:?} spawn_route={:?}",
        requested_model,
        spawn_effort,
        configured_swarm_model,
        coordinator.model,
        coordinator.provider_key,
        coordinator.route_api_method,
        spawn_model,
        spawn_provider_key,
        spawn_route_api_method,
    ));

    let startup_message = initial_message
        .as_deref()
        .map(append_swarm_completion_report_instructions);

    let visible_spawn = match resolved_spawn_mode {
        // Inline workers run in-process like headless ones; the difference is
        // purely how the coordinator renders them (a live inline gallery).
        //
        // `Auto` lands here too. It used to take the visible branch — "try a
        // window, else fall back" — so a coordinator that said `auto` (or 28 of
        // the tool's own spawns, per the schema's `auto` suggestion) got a pile
        // of new terminal windows instead of in-process workers. Window creation
        // is now strictly opt-in via `visible`; `auto` means "in-process, no
        // window", the same guarantee `headless`/`inline` give, which is what
        // callers relying on "no surprise windows" were asking for. A user who
        // wants windows asks for `visible`.
        SwarmSpawnMode::Headless | SwarmSpawnMode::Inline | SwarmSpawnMode::Auto => {
            Err(anyhow::anyhow!("headless spawn requested"))
        }
        SwarmSpawnMode::Visible => prepare_visible_spawn_session(
            resolved_working_dir.as_deref(),
            spawn_model.as_deref(),
            spawn_provider_key.as_deref(),
            spawn_route_api_method.as_deref(),
            spawn_effort.as_deref(),
            coordinator_is_canary,
            startup_message.as_deref(),
            |session_id, cwd, selfdev_requested, provider_key| {
                // Tag the headed window as a swarm-agent spawn so spawn hooks
                // and terminals can identify and reroute it (ALPHACODE_SPAWN_*).
                let context = crate::session_launch::SessionSpawnContext::kind("swarm-agent")
                    .env("ALPHACODE_SPAWN_SWARM_ID", swarm_id)
                    .env("ALPHACODE_SPAWN_COORDINATOR_SESSION_ID", req_session_id)
                    .with_client_terminal_env(client_terminal_env.clone());
                spawn_visible_session_window_with_context(
                    session_id,
                    cwd,
                    selfdev_requested,
                    provider_key,
                    &context,
                )
            },
        ),
    };

    let (new_session_id, is_headless_fallback) = match visible_spawn {
        Ok((new_session_id, true)) => Ok((new_session_id, false)),
        Ok((_, false)) | Err(_) => {
            let cmd = if let Some(ref dir) = resolved_working_dir {
                format!("create_session:{dir}")
            } else {
                "create_session".to_string()
            };
            let headless_ctx = HeadlessSpawnContext {
                sessions,
                global_session_id,
                provider_template,
                cmd: &cmd,
                swarm_members,
                swarms_by_id,
                swarm_coordinators,
                swarm_plans,
                soft_interrupt_queues,
                coordinator_is_canary,
                spawn_effort: spawn_effort.clone(),
                mcp_pool,
                req_session_id,
            };
            let headless_result = attempt_headless_spawn(&headless_ctx, &selection)
                .await
                .map(|session_id| (session_id, true));

            // Degraded-mode failover chain (audit S2, extended): a worker
            // model that cannot spawn on its own route (unauthenticated
            // provider, unresolvable model id, a route quirk) used to abort
            // the entire fan-out, so a coordinator asking for four workers
            // could end up with zero findings and no member. The chain tries,
            // in order: up to MAX_SPAWN_FALLBACK_ALTERNATES catalog alternates
            // from the shared failover picker (same model on another auth
            // method first, then sibling models, then other providers; a
            // credential failure excludes every route behind the broken
            // credential), then the coordinator's own authenticated route
            // when the failed selection differs from it. The chain also runs
            // when the failed selection IS the coordinator's route — that
            // case previously had no fallback at all, so a dead inherited
            // route guaranteed the spawn (and the swarm) died with it. Every
            // hop is logged with its reason; if the whole chain fails, the
            // original error is returned so the caller sees the failure of
            // the route it actually asked for.
            match headless_result {
                Ok(ok) => Ok(ok),
                Err(primary_err) => {
                    let routes =
                        spawn_route_catalog(req_session_id, sessions, provider_template).await;
                    let credential_failure =
                        crate::alphacode_provider_core::error_looks_like_credential_failure(
                            &format!("{primary_err:#}"),
                        );
                    let mut current_identity = catalog_identity_for_selection(&routes, &selection);
                    let mut recovered: Option<String> = None;
                    for _ in 0..MAX_SPAWN_FALLBACK_ALTERNATES {
                        let Some(index) =
                            crate::alphacode_provider_core::pick_next_fallback_route_with_options(
                                &routes,
                                &current_identity.0,
                                &current_identity.1,
                                &current_identity.2,
                                crate::alphacode_provider_core::FallbackPickOptions {
                                    credential_failure,
                                },
                            )
                        else {
                            break;
                        };
                        let route = &routes[index];
                        let alternate =
                            selection_for_concrete_model(route.routable_id(), &coordinator);
                        crate::logging::warn(&format!(
                            "Swarm worker spawn failed on model {:?} ({:#}); failing over to {} ({} via {} [{}])",
                            spawn_model,
                            primary_err,
                            route.routable_id(),
                            route.model,
                            route.provider,
                            route.api_method
                        ));
                        match attempt_headless_spawn(&headless_ctx, &alternate).await {
                            Ok(session_id) => {
                                crate::logging::info(&format!(
                                    "Swarm worker spawned in degraded mode on {} (requested {:?} could not spawn)",
                                    route.routable_id(),
                                    spawn_model
                                ));
                                recovered = Some(session_id);
                                break;
                            }
                            Err(alternate_err) => {
                                crate::logging::warn(&format!(
                                    "Swarm worker failover attempt on {} also failed: {:#}",
                                    route.routable_id(),
                                    alternate_err
                                ));
                                current_identity = (
                                    route.model.clone(),
                                    route.provider.clone(),
                                    route.api_method.clone(),
                                );
                            }
                        }
                    }
                    if recovered.is_none()
                        && swarm_spawn_differs_from_coordinator(&selection, &coordinator)
                    {
                        crate::logging::warn(&format!(
                            "Swarm worker spawn failed on model {:?} ({:#}); retrying on the coordinator's authenticated route",
                            spawn_model, primary_err
                        ));
                        match attempt_headless_spawn(
                            &headless_ctx,
                            &inherit_coordinator_selection(&coordinator),
                        )
                        .await
                        {
                            Ok(session_id) => {
                                crate::logging::info(&format!(
                                    "Swarm worker spawned in degraded mode on the coordinator's model {:?} (requested {:?} could not spawn)",
                                    coordinator.model, spawn_model
                                ));
                                recovered = Some(session_id);
                            }
                            Err(coordinator_err) => {
                                crate::logging::warn(&format!(
                                    "Swarm worker spawn on the coordinator's route also failed: {:#}",
                                    coordinator_err
                                ));
                            }
                        }
                    }
                    match recovered {
                        Some(session_id) => Ok((session_id, true)),
                        None => Err(primary_err),
                    }
                }
            }
        }
    }?;

    // Scope inheritance BEFORE any initial-message dispatch below (and
    // before plan broadcast/persist): the worker's first turn must already
    // be fail-closed under the coordinator's policy.
    inherit_coordinator_scope_server_side(req_session_id, &new_session_id);

    let startup_message = startup_message.clone();
    {
        let mut plans = swarm_plans.write().await;
        if let Some(plan) = plans.get_mut(swarm_id)
            && (!plan.items.is_empty() || !plan.participants.is_empty())
        {
            plan.participants.insert(req_session_id.to_string());
            plan.participants.insert(new_session_id.clone());
        }
    }

    broadcast_swarm_plan(
        swarm_id,
        Some("participant_spawned".to_string()),
        swarm_plans,
        swarm_members,
        swarms_by_id,
    )
    .await;
    if !is_headless_fallback {
        register_visible_spawned_member(
            &new_session_id,
            swarm_id,
            resolved_working_dir.as_deref(),
            startup_message.is_some(),
            Some(req_session_id),
            swarm_members,
            swarms_by_id,
            event_history,
            event_counter,
            swarm_event_tx,
        )
        .await;
    }
    // Label the worker with what it was spawned for so the swarm strip and
    // member lists can show the task, not just the animal name. An explicit
    // spawn `label` wins; otherwise the label is derived from the raw prompt
    // (before completion-report boilerplate is appended).
    if let Some(label_text) = label.as_deref().or(initial_message.as_deref()) {
        set_member_task_label(&new_session_id, label_text, swarm_members).await;
    }
    let swarm_state = SwarmState {
        members: Arc::clone(swarm_members),
        swarms_by_id: Arc::clone(swarms_by_id),
        plans: Arc::clone(swarm_plans),
        coordinators: Arc::clone(swarm_coordinators),
    };
    persist_swarm_state_for(swarm_id, &swarm_state).await;

    if let Some(initial_msg) = startup_message
        && is_headless_fallback
    {
        record_swarm_event_for_session(
            &new_session_id,
            SwarmEventType::MemberChange {
                action: "joined".to_string(),
            },
            swarm_members,
            event_history,
            event_counter,
            swarm_event_tx,
        )
        .await;

        let agent_arc = {
            let agent_sessions = sessions.read().await;
            agent_sessions.get(&new_session_id).cloned()
        };
        if let Some(agent_arc) = agent_arc {
            let sid_clone = new_session_id.clone();
            let swarm_members2 = Arc::clone(swarm_members);
            let swarms_by_id2 = Arc::clone(swarms_by_id);
            let event_history2 = Arc::clone(event_history);
            let event_counter2 = Arc::clone(event_counter);
            let swarm_event_tx2 = swarm_event_tx.clone();
            // Retain the run in the worker registry so `stop` can cancel
            // and await this turn instead of requeueing under it.
            let (run_guard, run_token) = begin_worker_run(&sid_clone);
            let run_id = run_guard.id();
            let run_task = tokio::spawn(async move {
                let _run_guard = run_guard;
                if run_token.is_cancelled() {
                    return;
                }
                update_member_status(
                    &sid_clone,
                    "running",
                    Some(truncate_detail(&initial_msg, 120)),
                    &swarm_members2,
                    &swarms_by_id2,
                    Some(&event_history2),
                    Some(&event_counter2),
                    Some(&swarm_event_tx2),
                )
                .await;
                let event_tx = super::session_event_fanout_sender(
                    sid_clone.clone(),
                    Arc::clone(&swarm_members2),
                );
                let start_message_index = {
                    let agent = agent_arc.lock().await;
                    agent.message_count()
                };
                let result = process_message_streaming_mpsc(
                    Arc::clone(&agent_arc),
                    &initial_msg,
                    vec![],
                    None,
                    event_tx,
                )
                .await;
                let completion_report = if result.is_ok() {
                    let agent = agent_arc.lock().await;
                    agent.latest_assistant_text_after(start_message_index)
                } else {
                    None
                };
                // A cancelled (stopped) turn must not flip member status
                // back to ready/failed: stop teardown owns the member now.
                if run_token.is_cancelled() {
                    return;
                }
                let (new_status, new_detail) = match result {
                    Ok(()) => ("ready", None),
                    Err(ref error) => ("failed", Some(truncate_detail(&error.to_string(), 120))),
                };
                update_member_status_with_report(
                    &sid_clone,
                    new_status,
                    new_detail,
                    completion_report,
                    &swarm_members2,
                    &swarms_by_id2,
                    Some(&event_history2),
                    Some(&event_counter2),
                    Some(&swarm_event_tx2),
                )
                .await;
            });
            if attach_worker_run_abort(run_id, run_task.abort_handle()) {
                run_task.abort();
            }
        }
    }

    Ok(new_session_id)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_comm_spawn(
    id: u64,
    req_session_id: String,
    working_dir: Option<String>,
    initial_message: Option<String>,
    request_nonce: Option<String>,
    spawn_mode: Option<SwarmSpawnMode>,
    model: Option<String>,
    effort: Option<String>,
    label: Option<String>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    sessions: &SessionAgents,
    global_session_id: &Arc<RwLock<String>>,
    provider_template: &Arc<dyn Provider>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    _channel_subscriptions: &ChannelSubscriptions,
    _channel_subscriptions_by_session: &ChannelSubscriptions,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
    mcp_pool: &Arc<crate::mcp::SharedMcpPool>,
    soft_interrupt_queues: &SessionInterruptQueues,
    swarm_mutation_runtime: &SwarmMutationRuntime,
    client_connections: &ClientConnections,
) {
    // Admission (lock + capacity) is enforced inside spawn_swarm_agent,
    // the choke-point shared with assign_next; ensure_* here only resolves
    // the swarm and coordinator slot.
    let swarm_id = match ensure_spawn_coordinator_swarm(
        id,
        &req_session_id,
        client_event_tx,
        swarm_members,
        swarms_by_id,
        swarm_coordinators,
        swarm_plans,
        crate::config::config().agents.swarm_max_concurrent_agents,
    )
    .await
    {
        Some(swarm_id) => swarm_id,
        None => return,
    };

    let mutation_key = request_key(
        &req_session_id,
        "spawn",
        &[
            swarm_id.clone(),
            working_dir.clone().unwrap_or_default(),
            initial_message.clone().unwrap_or_default(),
            request_nonce.clone().unwrap_or_default(),
            spawn_mode
                .map(|mode| format!("{mode:?}"))
                .unwrap_or_default(),
            model.clone().unwrap_or_default(),
            effort.clone().unwrap_or_default(),
            label.clone().unwrap_or_default(),
        ],
    );
    let Some(mutation_state) = begin_or_replay(
        swarm_mutation_runtime,
        &mutation_key,
        "spawn",
        &req_session_id,
        id,
        client_event_tx,
    )
    .await
    else {
        return;
    };

    let response = match spawn_swarm_agent(
        &req_session_id,
        &swarm_id,
        working_dir,
        initial_message,
        spawn_mode,
        model,
        effort,
        label,
        sessions,
        global_session_id,
        provider_template,
        swarm_members,
        swarms_by_id,
        swarm_coordinators,
        swarm_plans,
        event_history,
        event_counter,
        swarm_event_tx,
        mcp_pool,
        soft_interrupt_queues,
        client_connections,
    )
    .await
    {
        Ok(new_session_id) => PersistedSwarmMutationResponse::Spawn { new_session_id },
        Err(error) => PersistedSwarmMutationResponse::Error {
            message: format!("Failed to spawn agent: {error}"),
            retry_after_secs: None,
        },
    };

    finish_request(swarm_mutation_runtime, &mutation_state, response).await;
}

/// Handle `comm_list_models`: report the model routes available for spawning
/// swarm agents, plus the requester's current model (the spawn default) and
/// any `agents.swarm_model` config pin. Read-only, so it needs no coordinator
/// check or mutation dedup. Uses the requester's live agent catalog when its
/// lock is free, otherwise falls back to the provider template's catalog.
pub(super) async fn handle_comm_list_models(
    id: u64,
    req_session_id: &str,
    sessions: &SessionAgents,
    provider_template: &Arc<dyn Provider>,
    send_event: impl FnOnce(ServerEvent),
) {
    let coordinator = resolve_coordinator_spawn_identity(req_session_id, sessions).await;

    let agent = {
        let agent_sessions = sessions.read().await;
        agent_sessions.get(req_session_id).cloned()
    };
    let model_routes = match agent.as_ref().and_then(|agent| agent.try_lock().ok()) {
        Some(agent_guard) => agent_guard.model_routes(),
        // Agent busy (mid-turn, the common case for tool calls) or not
        // resident: the provider template exposes the same route catalog.
        None => provider_template.model_routes(),
    };

    send_event(ServerEvent::CommListModelsResponse {
        id,
        current_model: coordinator.model,
        configured_swarm_model: crate::config::config().agents.swarm_model.clone(),
        model_routes,
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_comm_stop(
    id: u64,
    req_session_id: String,
    target_session: String,
    force: bool,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    sessions: &SessionAgents,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    channel_subscriptions: &ChannelSubscriptions,
    channel_subscriptions_by_session: &ChannelSubscriptions,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
    soft_interrupt_queues: &SessionInterruptQueues,
    swarm_mutation_runtime: &SwarmMutationRuntime,
) {
    // Stopping is authorized per-target by ownership (the requester is the
    // target's spawner or a transitive ancestor) rather than by the swarm-level
    // coordinator slot, so that any parent can stop agents in its own subtree.
    // We only require the requester to be a member of a swarm here; the concrete
    // permission check happens below via `stop_allowed`.
    let swarm_id = {
        let members = swarm_members.read().await;
        members
            .get(&req_session_id)
            .and_then(|member| member.swarm_id.clone())
    };
    let Some(swarm_id) = swarm_id else {
        let _ = client_event_tx.send(ServerEvent::Error {
            id,
            message: "Not in a swarm.".to_string(),
            retry_after_secs: None,
        });
        return;
    };

    let target_session =
        match resolve_stop_target_session(&swarm_id, &target_session, swarm_members).await {
            Ok(target_session) => target_session,
            Err(message) => {
                let _ = client_event_tx.send(ServerEvent::Error {
                    id,
                    message,
                    retry_after_secs: None,
                });
                return;
            }
        };

    let stop_allowed = {
        let members = swarm_members.read().await;
        members
            .get(&target_session)
            .map(|member| {
                swarm_stop_allowed_by_owner(&req_session_id, member, force)
                    || (!force
                        && super::swarm_is_self_or_ancestor(
                            &members,
                            &req_session_id,
                            &target_session,
                        ))
            })
            .unwrap_or(false)
    };
    if !stop_allowed {
        let _ = client_event_tx.send(ServerEvent::Error {
            id,
            message: format!(
                "Refusing to stop session '{target_session}' because it was not spawned by this coordinator. Pass force=true to stop a non-owned/user-created swarm session explicitly."
            ),
            retry_after_secs: None,
        });
        return;
    }

    let _ = fanout_session_event(
        swarm_members,
        &target_session,
        ServerEvent::SessionCloseRequested {
            reason: format!("Stopped by coordinator {req_session_id}"),
        },
    )
    .await;

    let mutation_key = request_key(&req_session_id, "stop", &[swarm_id, target_session.clone()]);
    let Some(mutation_state) = begin_or_replay(
        swarm_mutation_runtime,
        &mutation_key,
        "stop",
        &req_session_id,
        id,
        client_event_tx,
    )
    .await
    else {
        return;
    };

    // Cancel the worker BEFORE tearing anything down. The old order removed
    // the session/member and salvaged (requeued) its assignments while the
    // run task — whose JoinHandle was discarded at dispatch — kept
    // executing tools, so the replacement worker and the "stopped" worker
    // could both work the same node. Now: mark stopping, fire the run
    // token + turn-cancel signals, await exit (abort after grace), and
    // only then teardown/requeue. If the run still has not exited, fence
    // teardown behind an exit watcher and report stopping instead of
    // pretending the stop completed.
    {
        let mut members = swarm_members.write().await;
        if let Some(member) = members.get_mut(&target_session) {
            member.status = "stopping".to_string();
            member.detail = Some(format!("Stopped by coordinator {req_session_id}"));
            member.last_status_change = Instant::now();
        }
    }
    let cancel_outcome =
        cancel_worker_runs(&target_session, std::time::Duration::from_secs(2)).await;
    if let WorkerCancelOutcome::StillRunning { first_claim } = cancel_outcome {
        if first_claim {
            let watcher_target = target_session.clone();
            let watcher_sessions = Arc::clone(sessions);
            let watcher_members = Arc::clone(swarm_members);
            let watcher_swarms = Arc::clone(swarms_by_id);
            let watcher_coordinators = Arc::clone(swarm_coordinators);
            let watcher_plans = Arc::clone(swarm_plans);
            let watcher_channels = Arc::clone(channel_subscriptions);
            let watcher_channels_by_session = Arc::clone(channel_subscriptions_by_session);
            let watcher_history = Arc::clone(event_history);
            let watcher_counter = Arc::clone(event_counter);
            let watcher_event_tx = swarm_event_tx.clone();
            let watcher_queues = Arc::clone(soft_interrupt_queues);
            tokio::spawn(async move {
                wait_worker_runs_exited(&watcher_target).await;
                teardown_stopped_session(
                    &watcher_target,
                    &watcher_sessions,
                    &watcher_members,
                    &watcher_swarms,
                    &watcher_coordinators,
                    &watcher_plans,
                    &watcher_channels,
                    &watcher_channels_by_session,
                    &watcher_history,
                    &watcher_counter,
                    &watcher_event_tx,
                    &watcher_queues,
                )
                .await;
            });
        }
        finish_request(
            swarm_mutation_runtime,
            &mutation_state,
            PersistedSwarmMutationResponse::Error {
                message: format!(
                    "Session '{target_session}' is stopping: its worker turn has not exited \
                     yet, so its assignments stay fenced (not requeued) until it confirms \
                     exit, at which point teardown completes automatically."
                ),
                retry_after_secs: Some(2),
            },
        )
        .await;
        return;
    }

    let removed_any = teardown_stopped_session(
        &target_session,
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
    )
    .await;

    let response = if removed_any {
        PersistedSwarmMutationResponse::Done
    } else {
        PersistedSwarmMutationResponse::Error {
            message: format!("Unknown session '{target_session}'"),
            retry_after_secs: None,
        }
    };
    finish_request(swarm_mutation_runtime, &mutation_state, response).await;
}

/// Tear down a stopped session whose worker run has confirmed exit (or never
/// had one): remove the agent, member, swarm membership (salvaging/requeueing
/// its assignments), and channel subscriptions. Returns whether anything was
/// removed. Must not run while the worker is still executing — see
/// `handle_comm_stop`'s cancel/fence logic.
#[allow(clippy::too_many_arguments)]
async fn teardown_stopped_session(
    target_session: &str,
    sessions: &SessionAgents,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    channel_subscriptions: &ChannelSubscriptions,
    channel_subscriptions_by_session: &ChannelSubscriptions,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
    soft_interrupt_queues: &SessionInterruptQueues,
) -> bool {
    let removed_agent = super::remove_session_entry(sessions, target_session).await;
    let removed_live_agent = removed_agent.is_some();
    if let Some(agent_arc) = removed_agent {
        remove_session_interrupt_queue(soft_interrupt_queues, target_session).await;
        remove_background_tool_signal(target_session);
        if let Ok(mut agent) = agent_arc.try_lock() {
            agent.mark_closed();
            let memory_enabled = agent.memory_enabled();
            let transcript = if memory_enabled {
                Some(agent.build_transcript_for_extraction())
            } else {
                None
            };
            let sid = target_session.to_string();
            let working_dir = agent.working_dir().map(|dir| dir.to_string());
            drop(agent);
            if let Some(transcript) = transcript {
                crate::memory_agent::trigger_final_extraction_with_dir(
                    transcript,
                    sid,
                    working_dir,
                );
            }
        }
    }

    let (removed_swarm_id, removed_name) = {
        let mut members = swarm_members.write().await;
        if let Some(member) = members.remove(target_session) {
            (member.swarm_id, member.friendly_name)
        } else {
            (None, None)
        }
    };
    if let Some(ref swarm_id) = removed_swarm_id {
        record_swarm_event(
            event_history,
            event_counter,
            swarm_event_tx,
            target_session.to_string(),
            removed_name.clone(),
            Some(swarm_id.clone()),
            SwarmEventType::MemberChange {
                action: "left".to_string(),
            },
        )
        .await;
        remove_session_from_swarm(
            target_session,
            swarm_id,
            swarm_members,
            swarms_by_id,
            swarm_coordinators,
            swarm_plans,
        )
        .await;
    }
    remove_session_channel_subscriptions(
        target_session,
        channel_subscriptions,
        channel_subscriptions_by_session,
    )
    .await;

    removed_live_agent || removed_swarm_id.is_some()
}

fn swarm_stop_allowed_by_owner(
    req_session_id: &str,
    target_member: &SwarmMember,
    force: bool,
) -> bool {
    force || target_member.report_back_to_session_id.as_deref() == Some(req_session_id)
}

async fn resolve_stop_target_session(
    swarm_id: &str,
    target: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> std::result::Result<String, String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("target_session is required.".to_string());
    }

    let members = swarm_members.read().await;
    if members
        .get(target)
        .is_some_and(|member| member.swarm_id.as_deref() == Some(swarm_id))
    {
        return Ok(target.to_string());
    }

    let mut matches = members
        .iter()
        .filter(|(_, member)| member.swarm_id.as_deref() == Some(swarm_id))
        .filter(|(session_id, member)| {
            member.friendly_name.as_deref() == Some(target)
                || session_id.starts_with(target)
                || session_id.ends_with(target)
        })
        .map(|(session_id, member)| {
            (
                session_id.clone(),
                member
                    .friendly_name
                    .as_deref()
                    .unwrap_or(session_id)
                    .to_string(),
            )
        })
        .collect::<Vec<_>>();
    matches.sort_by(|a, b| a.0.cmp(&b.0));

    match matches.len() {
        0 => Err(format!(
            "Unknown swarm session '{target}'. Use an exact session ID, unique friendly name, or unique session ID prefix/suffix."
        )),
        1 => Ok(matches.remove(0).0),
        _ => Err(format!(
            "Ambiguous swarm session '{target}' matched: {}. Use an exact session ID.",
            matches
                .iter()
                .map(|(session_id, friendly)| format!("{friendly} [{session_id}]"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn swarm_member_status_is_stale_for_coordination(status: &str) -> bool {
    matches!(
        status,
        "crashed" | "failed" | "stopped" | "closed" | "disconnected"
    )
}

#[allow(clippy::too_many_arguments)]
async fn ensure_spawn_coordinator_swarm(
    id: u64,
    req_session_id: &str,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    configured_live_agent_limit: usize,
) -> Option<String> {
    let (swarm_id, from_name, is_root, coordinator_id, coordinator_is_stale) = {
        let members = swarm_members.read().await;
        let swarm_id = members
            .get(req_session_id)
            .and_then(|member| member.swarm_id.clone());
        let from_name = members
            .get(req_session_id)
            .and_then(|member| member.friendly_name.clone());
        // A session is a "root" when it has no spawner/owner above it.
        let is_root = members
            .get(req_session_id)
            .and_then(|member| member.report_back_to_session_id.clone())
            .is_none();
        let coordinator_id = if let Some(ref swarm_id) = swarm_id {
            let coordinators = swarm_coordinators.read().await;
            coordinators.get(swarm_id).cloned()
        } else {
            None
        };
        let coordinator_is_stale = coordinator_id.as_ref().is_some_and(|coordinator| {
            !members.get(coordinator).is_some_and(|member| {
                // A coordinator is stale for slot-reclaim purposes when it left
                // the swarm, reached a terminal status, or can no longer be
                // reached at all (every event channel closed). The last case
                // catches a wedged coordinator whose client died without a
                // clean status transition; without it the slot stays blocked
                // until the status sweep happens to notice.
                let unreachable = member.event_tx.is_closed()
                    && member.event_txs.values().all(|tx| tx.is_closed());
                member.swarm_id.as_deref() == swarm_id.as_deref()
                    && !swarm_member_status_is_stale_for_coordination(&member.status)
                    && !unreachable
            })
        });
        (
            swarm_id,
            from_name,
            is_root,
            coordinator_id,
            coordinator_is_stale,
        )
    };

    let Some(swarm_id) = swarm_id else {
        let _ = client_event_tx.send(ServerEvent::Error {
            id,
            message: "Not in a swarm.".to_string(),
            retry_after_secs: None,
        });
        return None;
    };

    // Capacity/recursive admission: shared choke-point check. This call
    // is advisory (fast refusal with a client error event); the
    // authoritative check runs again inside spawn_swarm_agent under the
    // admission lock, which is also what bounds assign_next spawns.
    if let Some(message) = spawn_admission_error(
        req_session_id,
        &swarm_id,
        swarm_members,
        configured_live_agent_limit,
    )
    .await
    {
        let _ = client_event_tx.send(ServerEvent::Error {
            id,
            message,
            retry_after_secs: None,
        });
        return None;
    }

    // Coordinator-slot election is now only about the swarm-level coordinator used
    // for shared plan operations (propose/approve/assign). Only a root session
    // (depth 0, no spawner) claims it, and only when the slot is empty or stale.
    // Authorized deep-swarm descendants coordinate their own subtree via
    // report-back ownership and never disturb the swarm-level coordinator slot.
    if is_root && coordinator_id.as_deref() != Some(req_session_id) {
        let should_claim = coordinator_id.is_none() || coordinator_is_stale;
        if should_claim {
            // CAS election (seeder model): claim only if the slot still
            // holds exactly the coordinator we liveness-checked. The old
            // check-then-insert let a stale-check loser displace a winner
            // installed in between.
            let promoted = {
                let mut coordinators = swarm_coordinators.write().await;
                cas_coordinator(
                    &mut coordinators,
                    &swarm_id,
                    coordinator_id.as_deref(),
                    Some(req_session_id),
                )
                .is_some()
            };

            if promoted {
                {
                    let mut members = swarm_members.write().await;
                    if let Some(member) = members.get_mut(req_session_id) {
                        member.role = "coordinator".to_string();
                    }
                }
                let swarm_state = SwarmState {
                    members: Arc::clone(swarm_members),
                    swarms_by_id: Arc::clone(swarms_by_id),
                    plans: Arc::clone(swarm_plans),
                    coordinators: Arc::clone(swarm_coordinators),
                };
                persist_swarm_state_for(&swarm_id, &swarm_state).await;
                broadcast_swarm_status(&swarm_id, swarm_members, swarms_by_id).await;
                let _ = client_event_tx.send(ServerEvent::Notification {
                    from_session: req_session_id.to_string(),
                    from_name,
                    notification_type: NotificationType::Message {
                        scope: Some("swarm".to_string()),
                        channel: None,
                        tldr: None,
                    },
                    message: "You are the coordinator for this swarm.".to_string(),
                });
            }
        }
    }

    Some(swarm_id)
}

#[cfg(test)]
#[path = "comm_session/auto_resolution_tests.rs"]
mod auto_resolution_tests;
