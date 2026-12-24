#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::background::TaskResult;
use crate::alphacode_app_core::plan::PlanItem;
use crate::alphacode_app_core::protocol::{
    AgentInfo, AgentStatusSnapshot, AwaitedMemberStatus, CommDeliveryMode, ContextEntry,
    HistoryMessage, PlanGraphStatus, Request, ServerEvent, SwarmChannelInfo, TaskGraphNodeSpec,
    ToolCallSummary, comm_cleanup_candidate_session_ids, default_comm_await_target_statuses,
    default_comm_cleanup_target_statuses, default_comm_run_await_statuses,
    format_comm_awaited_members_with_reports, format_comm_channels, format_comm_context_entries,
    format_comm_context_history, format_comm_members, format_comm_plan_followup,
    format_comm_plan_status, format_comm_status_snapshot, format_comm_tool_summary,
    latest_assistant_comm_report, resolve_optional_comm_target_session,
};
use crate::alphacode_swarm_core::validate_swarm_tldr;
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

const REQUEST_ID: u64 = 1;

/// Default number of workers `run_plan` keeps active at once for a **light**-mode
/// plan. Light mode is the cheap fan-out preset, so this stays small. Deep mode
/// instead uses `agents.swarm_max_concurrent_agents` (configurable and shared
/// with the server's recursive-spawn RAM safety guard).
const LIGHT_MODE_DEFAULT_CONCURRENCY: usize = 4;
const MAX_SWARM_WAIT_MINUTES: u64 = 24 * 60;

/// Minimum delay between consecutive spawn requests to avoid bursting the
/// provider's rate limit. Most providers allow ~2-5 concurrent requests; a
/// 120ms stagger keeps the first wave under most rate limits while still
/// saturating a small pool quickly.
const SPAWN_STAGGER_DELAY_MS: u64 = 120;

/// Number of rate-limit (429) failures since the last recovery before the
/// adaptive concurrency controller backs off. Successful assignments do not
/// erase evidence of provider throttling; recovery resets this count.
const RATE_LIMIT_BACKOFF_THRESHOLD: u32 = 3;

/// Recovery time (in coordination loops) before the adaptive controller
/// attempts to restore full concurrency after a backoff event.
const RATE_LIMIT_RECOVERY_LOOPS: u32 = 5;

/// Adaptive concurrency state for rate-limit-aware spawn scheduling.
/// Tracks observed failures and adjusts the effective concurrency limit
/// to stay under provider rate limits without manual tuning.
#[derive(Debug, Clone)]
struct AdaptiveConcurrency {
    /// The configured maximum (from config or request).
    configured_max: usize,
    /// Current effective maximum after adaptive adjustments.
    effective_max: usize,
    /// Rate-limit failures observed since the last recovery.
    rate_limit_failures_since_recovery: u32,
    /// Loops remaining before attempting to restore full concurrency.
    recovery_loops_remaining: u32,
    /// Total rate-limit hits across the entire run (for diagnostics).
    total_rate_limit_hits: u32,
    /// Total successful task assignments across the entire run.
    total_assignments: u32,
    /// Timestamp of the last spawn (for stagger enforcement).
    last_spawn_time: Option<std::time::Instant>,
}

impl AdaptiveConcurrency {
    fn new(configured_max: usize) -> Self {
        Self {
            configured_max,
            effective_max: configured_max,
            rate_limit_failures_since_recovery: 0,
            recovery_loops_remaining: 0,
            total_rate_limit_hits: 0,
            total_assignments: 0,
            last_spawn_time: None,
        }
    }

    /// Record a successful task assignment.
    fn record_assignment(&mut self) {
        self.total_assignments += 1;
        self.last_spawn_time = Some(std::time::Instant::now());
    }

    /// Record a rate-limit failure. May trigger adaptive backoff.
    fn record_rate_limit_hit(&mut self) {
        self.rate_limit_failures_since_recovery += 1;
        self.total_rate_limit_hits += 1;

        if self.rate_limit_failures_since_recovery >= RATE_LIMIT_BACKOFF_THRESHOLD
            && self.effective_max > 2
        {
            // Halve concurrency and start recovery countdown.
            self.effective_max = (self.effective_max / 2).max(2);
            self.recovery_loops_remaining = RATE_LIMIT_RECOVERY_LOOPS;
        }
    }

    /// Called at the start of each coordination loop. Manages recovery
    /// of concurrency after a backoff event.
    fn tick_recovery(&mut self) {
        if self.recovery_loops_remaining > 0 {
            self.recovery_loops_remaining -= 1;
            if self.recovery_loops_remaining == 0 {
                // Attempt to restore: increase by 25% (gradual, not sudden).
                let restored = (self.effective_max.saturating_mul(5) / 4)
                    .max(self.effective_max.saturating_add(1));
                self.effective_max = restored.min(self.configured_max);
                if self.effective_max < self.configured_max {
                    self.recovery_loops_remaining = RATE_LIMIT_RECOVERY_LOOPS;
                }
                // Reset failure counter so a new burst doesn't immediately
                // re-trigger backoff at the old threshold.
                self.rate_limit_failures_since_recovery = 0;
            }
        }
    }

    /// Whether we should wait before the next spawn to avoid bursting.
    fn should_stagger(&self) -> bool {
        self.last_spawn_time.is_some_and(|last_spawn| {
            last_spawn.elapsed() < std::time::Duration::from_millis(SPAWN_STAGGER_DELAY_MS)
        })
    }

    /// How long to wait before the next spawn.
    fn stagger_delay(&self) -> std::time::Duration {
        let Some(last_spawn) = self.last_spawn_time else {
            return std::time::Duration::ZERO;
        };
        let elapsed = last_spawn.elapsed();
        let target = std::time::Duration::from_millis(SPAWN_STAGGER_DELAY_MS);
        if elapsed >= target {
            std::time::Duration::ZERO
        } else {
            target - elapsed
        }
    }

    /// The current effective concurrency limit.
    fn max_concurrent(&self) -> usize {
        self.effective_max
    }

    /// Generate a diagnostic summary for the terminal report.
    fn report(&self) -> String {
        if self.total_rate_limit_hits == 0 {
            return String::new();
        }
        let mut parts = Vec::new();
        parts.push(format!(
            "Assignment scheduling: {} assignments, {} rate-limit hits",
            self.total_assignments, self.total_rate_limit_hits
        ));
        if self.effective_max < self.configured_max {
            parts.push(format!(
                "Concurrency: {}→{} (adaptive backoff)",
                self.configured_max, self.effective_max
            ));
        }
        parts.join(" | ")
    }
}

#[cfg(test)]
#[path = "communicate/adaptive_concurrency_tests.rs"]
mod adaptive_concurrency_tests;

mod transport;
use transport::{send_request, send_request_with_timeout};

/// Propagate the coordinator session's engagement scope policy (and
/// its operator-grant record) to a worker session, verbatim.
///
/// Scope policy is keyed by session id and workers get fresh ids, so
/// without this copy a spawned worker's network tools ran with the
/// scope gate as a no-op while the coordinator was fail-closed —
/// the exact parallelism the hunt workflow promotes was the hole in
/// it. The copy is inherit-never-widen:
///
/// * No coordinator policy: nothing is installed (ordinary swarm
///   work stays unscoped, and a worker's own policy is never
///   cleared by a coordinator that has none).
/// * Worker already has its own policy: left untouched. Overwriting
///   could widen a narrower worker policy, and intersecting two
///   policies needs a scope-registry API that does not exist yet;
///   workers spawned or assigned through this coordinator inherit
///   at that point, before they run hunt work. The one refresh case
///   is a worker whose policy was inherited from *this* coordinator
///   (recognized by the grant provenance): re-copying keeps it in
///   step when the operator narrows or widens the coordinator's
///   scope mid-hunt, instead of leaving the worker on a stale,
///   possibly wider, copy.
/// * The grant record is copied with its provenance annotated as
///   inherited, so a worker finding never claims the operator
///   granted scope to the worker directly.
///
/// Returns whether a policy was installed. Callers invoke this the
/// moment a worker session id is known — before assignment where
/// the target is known up front, immediately on the spawn/assign
/// response otherwise. The residual race is a worker the server
/// starts on an initial message before the spawn response returns;
/// closing that needs the server spawn handler to copy the policy
/// before dispatching the initial message.
fn inherit_coordinator_scope(coordinator_session_id: &str, worker_session_id: &str) -> bool {
    if worker_session_id.is_empty() || worker_session_id == coordinator_session_id {
        return false;
    }
    let Some(policy) = super::scope::session_scope_policy(coordinator_session_id) else {
        return false;
    };
    if super::scope::session_scope_policy(worker_session_id).is_some() {
        let inherited_from_this_coordinator = super::scope::session_scope_grant(worker_session_id)
            .is_some_and(|grant| {
                grant.source.starts_with(&format!(
                    "inherited_from_coordinator:{coordinator_session_id} "
                )) || grant.source == format!("inherited_from_coordinator:{coordinator_session_id}")
            });
        if !inherited_from_this_coordinator {
            return false;
        }
        // Refresh path: fall through and re-copy the coordinator's
        // current policy over the stale inherited one.
    }
    match super::scope::session_scope_grant(coordinator_session_id) {
        Some(grant) => {
            let inherited = super::scope::ScopeGrant {
                source: format!(
                    "inherited_from_coordinator:{coordinator_session_id} via {}",
                    grant.source
                ),
                summary: grant.summary,
                granted_at: grant.granted_at,
            };
            super::scope::set_session_scope_with_grant(worker_session_id, policy, inherited);
        }
        None => super::scope::set_session_scope(worker_session_id, Some(policy)),
    }
    crate::logging::info(&format!(
        "[tool:communicate] worker {worker_session_id} inherited engagement scope from coordinator {coordinator_session_id}"
    ));
    true
}

/// Drop a stopped worker's scope state so per-session entries do not
/// accumulate for the life of the process. Only called after the
/// server confirms the stop; a retained or reused worker keeps its
/// inherited policy.
fn release_worker_scope(worker_session_id: &str) {
    super::scope::clear_session_scope(worker_session_id);
}

fn fresh_spawn_request_nonce(ctx: &ToolContext) -> String {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("{}-{}-{}", ctx.session_id, ctx.message_id, now_ms)
}

fn check_error(response: &ServerEvent) -> Option<&str> {
    if let ServerEvent::Error { message, .. } = response {
        Some(message)
    } else {
        None
    }
}

fn ensure_success(response: &ServerEvent) -> Result<()> {
    if let Some(message) = check_error(response) {
        Err(anyhow::anyhow!(message.to_string()))
    } else {
        Ok(())
    }
}

fn seed_node_id_collision(response: &ServerEvent) -> Option<&str> {
    let message = check_error(response)?;
    let (_, tail) = message.split_once("duplicate node id '")?;
    let (id, _) = tail.split_once('\'')?;
    (!id.is_empty()).then_some(id)
}

fn plan_graph_node_ids(summary: &PlanGraphStatus) -> HashSet<String> {
    summary
        .ready_ids
        .iter()
        .chain(&summary.blocked_ids)
        .chain(&summary.active_ids)
        .chain(&summary.completed_ids)
        .chain(&summary.failed_ids)
        .chain(&summary.cycle_ids)
        .chain(&summary.unresolved_dependency_ids)
        .cloned()
        .collect()
}

fn seed_retry_scope(ctx: &ToolContext) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    ctx.session_id.hash(&mut hasher);
    ctx.message_id.hash(&mut hasher);
    format!("seed-{:08x}", hasher.finish() as u32)
}

/// Rename only seed ids that collide with the existing durable plan, then rewrite
/// intra-batch dependency edges to follow them. The scope is stable for a tool
/// turn, so retrying the same call produces the same ids and is itself idempotent.
fn remap_conflicting_seed_nodes(
    nodes: &[TaskGraphNodeSpec],
    occupied: &HashSet<String>,
    conflicting_id: &str,
    scope: &str,
) -> (Vec<TaskGraphNodeSpec>, Vec<(String, String)>) {
    let original_ids: HashSet<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    let mut reserved = occupied.clone();
    reserved.extend(original_ids.iter().map(|id| (*id).to_string()));
    let mut mapping = HashMap::<String, String>::new();

    if occupied.contains(conflicting_id) && nodes.iter().any(|node| node.id == conflicting_id) {
        let node_id = conflicting_id.to_string();
        let base = format!("{conflicting_id}::{scope}");
        let mut candidate = base.clone();
        let mut discriminator = 2usize;
        while reserved.contains(&candidate) {
            candidate = format!("{base}-{discriminator}");
            discriminator += 1;
        }
        reserved.insert(candidate.clone());
        mapping.insert(node_id, candidate);
    }

    let remapped = nodes
        .iter()
        .cloned()
        .map(|mut node| {
            if let Some(id) = mapping.get(&node.id) {
                node.id = id.clone();
            }
            for dependency in &mut node.depends_on {
                if let Some(id) = mapping.get(dependency) {
                    *dependency = id.clone();
                }
            }
            node
        })
        .collect();
    let changes = nodes
        .iter()
        .filter_map(|node| {
            mapping
                .get(&node.id)
                .map(|mapped| (node.id.clone(), mapped.clone()))
        })
        .collect();
    (remapped, changes)
}

fn format_seed_remaps(changes: &[(String, String)]) -> String {
    changes
        .iter()
        .map(|(from, to)| format!("{from} -> {to}"))
        .collect::<Vec<_>>()
        .join(", ")
}

async fn fetch_plan_status(session_id: &str) -> Result<PlanGraphStatus> {
    let request = Request::CommPlanStatus {
        id: REQUEST_ID,
        session_id: session_id.to_string(),
    };
    match send_request(request).await {
        Ok(ServerEvent::CommPlanStatusResponse { summary, .. }) => Ok(summary),
        Ok(response) => {
            ensure_success(&response)?;
            Err(anyhow::anyhow!("No plan status returned."))
        }
        Err(e) => Err(anyhow::anyhow!("Failed to get plan status: {}", e)),
    }
}

fn format_plan_followup(summary: &PlanGraphStatus) -> String {
    format_comm_plan_followup(summary)
}

fn default_cleanup_target_statuses() -> Vec<String> {
    default_comm_cleanup_target_statuses()
}

fn default_run_await_statuses() -> Vec<String> {
    default_comm_run_await_statuses()
}

fn cleanup_candidate_session_ids(
    owner_session_id: &str,
    members: &[AgentInfo],
    target_status: &[String],
    requested_session_ids: &[String],
    force: bool,
) -> Vec<String> {
    comm_cleanup_candidate_session_ids(
        owner_session_id,
        members,
        target_status,
        requested_session_ids,
        force,
    )
}

fn auto_assignment_needs_spawn(response: &ServerEvent) -> bool {
    check_error(response).is_some_and(|message| {
        message.contains(
            "No ready or completed swarm agents are available for automatic task assignment",
        )
    })
}

async fn fetch_swarm_members(session_id: &str) -> Result<Vec<AgentInfo>> {
    let request = Request::CommList {
        id: REQUEST_ID,
        session_id: session_id.to_string(),
    };
    match send_request(request).await {
        Ok(ServerEvent::CommMembers { members, .. }) => Ok(members),
        Ok(response) => {
            ensure_success(&response)?;
            Ok(Vec::new())
        }
        Err(e) => Err(anyhow::anyhow!("Failed to list swarm members: {}", e)),
    }
}

/// Fetch the live model-route catalog (the same data `list_models` renders)
/// for the driver's automatic route decisions: failover picks and credential
/// rotations must choose from routes that are actually available *now*, not
/// from a model name baked into the plan.
async fn fetch_model_routes(
    session_id: &str,
) -> Result<(
    Option<String>,
    Vec<crate::alphacode_provider_core::ModelRoute>,
)> {
    let request = Request::CommListModels {
        id: REQUEST_ID,
        session_id: session_id.to_string(),
    };
    match send_request(request).await {
        Ok(ServerEvent::CommListModelsResponse {
            current_model,
            model_routes,
            ..
        }) => Ok((current_model, model_routes)),
        Ok(response) => {
            ensure_success(&response)?;
            Ok((None, Vec::new()))
        }
        Err(e) => Err(anyhow::anyhow!("Failed to list models: {}", e)),
    }
}

fn swarm_member_is_in_flight(member: &AgentInfo) -> bool {
    matches!(
        member.status.as_deref(),
        Some("queued" | "running" | "running_stale")
    )
}

fn coordination_in_flight_count(
    summary: &PlanGraphStatus,
    members: &[AgentInfo],
    current_session_id: &str,
) -> usize {
    summary.active_ids.len().max(
        members
            .iter()
            .filter(|member| member.session_id != current_session_id)
            .filter(|member| swarm_member_is_in_flight(member))
            .filter(|member| swarm_member_is_drivable_worker(member, current_session_id))
            .count(),
    )
}

/// Sessions `run_plan` should await as genuinely in-flight on *this* plan.
///
/// A member counts only when it is both in-flight (`queued`/`running`) **and** a
/// drivable worker for this run: headless, or owned by the coordinator
/// (`report_back_to_session_id == coordinator`). This deliberately excludes
/// independent, client-attached human sessions that merely share the swarm and
/// happen to sit in a `queued` status. Awaiting those would hang `run_plan`
/// forever even though every plan task is already terminal (they are never auto
/// driven), which is exactly the stall this scoping prevents.
///
/// Pure over an already-fetched member list so the coordination loop can reuse
/// one `CommList` snapshot for both in-flight scoping and failure-wave
/// classification.
fn in_flight_swarm_session_ids(members: &[AgentInfo], coordinator_session_id: &str) -> Vec<String> {
    members
        .iter()
        .filter(|member| member.session_id != coordinator_session_id)
        .filter(|member| swarm_member_is_in_flight(member))
        .filter(|member| swarm_member_is_drivable_worker(member, coordinator_session_id))
        .map(|member| member.session_id.clone())
        .collect()
}

/// Wait on every worker that can free capacity, including workers that were
/// already running before this dispatch wave. Preserve order and deduplicate.
fn run_plan_await_sessions(in_flight: Vec<String>, assigned: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    in_flight
        .into_iter()
        .chain(assigned)
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

#[cfg(test)]
#[path = "communicate/run_plan_await_session_tests.rs"]
mod run_plan_await_session_tests;

/// Fetch-and-filter convenience over [`in_flight_swarm_session_ids`] for call
/// sites that do not otherwise need the member snapshot.
async fn fetch_in_flight_swarm_sessions(session_id: &str) -> Result<Vec<String>> {
    let members = fetch_swarm_members(session_id).await?;
    Ok(in_flight_swarm_session_ids(&members, session_id))
}

/// Whether `member` is a worker `run_plan` can rely on to autonomously execute an
/// assignment (and therefore one it is safe to await): a spawned headless worker,
/// or one owned by the coordinator that issued the run. Foreign client-attached
/// sessions are not drivable and must not gate `run_plan` completion.
fn swarm_member_is_drivable_worker(member: &AgentInfo, coordinator_session_id: &str) -> bool {
    member.is_headless.unwrap_or(false)
        || member.report_back_to_session_id.as_deref() == Some(coordinator_session_id)
}

async fn cleanup_swarm_workers(ctx: &ToolContext, params: &CommunicateInput) -> Result<String> {
    let members = fetch_swarm_members(&ctx.session_id).await?;
    let target_status = params
        .target_status
        .clone()
        .unwrap_or_else(default_cleanup_target_statuses);
    let session_ids = params.session_ids.clone().unwrap_or_default();
    let force = params.force.unwrap_or(false);
    let candidates = cleanup_candidate_session_ids(
        &ctx.session_id,
        &members,
        &target_status,
        &session_ids,
        force,
    );

    if candidates.is_empty() {
        return Ok(format!(
            "No cleanup candidates found. Default cleanup only stops sessions spawned by this coordinator with status in [{}].",
            target_status.join(", ")
        ));
    }

    Ok(stop_swarm_sessions(ctx, candidates, force).await.describe())
}

/// Result of stopping a batch of swarm sessions: which stops succeeded and
/// which failed (with reasons). Split from the human-readable formatting so
/// callers like the mid-run capacity recovery can count freed slots.
struct WorkerCleanupOutcome {
    stopped: Vec<String>,
    failed: Vec<String>,
}

impl WorkerCleanupOutcome {
    fn describe(&self) -> String {
        let mut output = String::new();
        if self.stopped.is_empty() {
            output.push_str("Stopped no swarm workers.");
        } else {
            output.push_str(&format!(
                "Stopped {} swarm worker(s): {}",
                self.stopped.len(),
                self.stopped.join(", ")
            ));
        }
        if !self.failed.is_empty() {
            output.push_str(&format!(
                "\nFailed to stop {} worker(s): {}",
                self.failed.len(),
                self.failed.join(", ")
            ));
        }
        output
    }
}

async fn stop_swarm_sessions(
    ctx: &ToolContext,
    candidates: Vec<String>,
    force: bool,
) -> WorkerCleanupOutcome {
    let mut stopped = Vec::new();
    let mut failed = Vec::new();
    for target in candidates {
        let request = Request::CommStop {
            id: REQUEST_ID,
            session_id: ctx.session_id.clone(),
            target_session: target.clone(),
            force: Some(force),
        };
        match send_request(request).await {
            Ok(response) => match ensure_success(&response) {
                Ok(()) => {
                    release_worker_scope(&target);
                    stopped.push(target);
                }
                Err(error) => failed.push(format!("{} ({})", target, error)),
            },
            Err(error) => failed.push(format!("{} ({})", target, error)),
        }
    }
    WorkerCleanupOutcome { stopped, failed }
}

/// Free swarm member capacity mid-run by stopping finished workers owned by
/// this coordinator. `run_plan` spawns a fresh worker per node by default and
/// normally cleans up only at the end of the run, so on large plans membership
/// grows monotonically toward the swarm member cap and fresh spawns start
/// getting refused. `exclude` protects workers assigned earlier in this loop
/// whose queued status may not have propagated yet. Returns how many workers
/// were stopped.
///
/// Tradeoff: a stopped `ready` worker may have been a composite planner whose
/// synthesis node would otherwise be routed back to it (planner affinity).
/// Assignment falls back to a fresh or other eligible worker in that case,
/// which is an acceptable degradation when the alternative is aborting the run
/// at the member cap.
async fn cleanup_finished_workers_for_capacity(
    ctx: &ToolContext,
    exclude: &[String],
    reporter: &RunPlanReporter,
) -> usize {
    let Ok(members) = fetch_swarm_members(&ctx.session_id).await else {
        return 0;
    };
    let candidates: Vec<String> = cleanup_candidate_session_ids(
        &ctx.session_id,
        &members,
        &default_cleanup_target_statuses(),
        &[],
        false,
    )
    .into_iter()
    .filter(|session_id| !exclude.iter().any(|assigned| assigned == session_id))
    .collect();
    if candidates.is_empty() {
        return 0;
    }
    let outcome = stop_swarm_sessions(ctx, candidates, false).await;
    reporter
        .log(&format!("member-cap recovery: {}", outcome.describe()))
        .await;
    outcome.stopped.len()
}

/// How often the background progress card is refreshed from live plan state
/// while the driver is blocked awaiting workers.
const RUN_PLAN_PROGRESS_REFRESH_SECS: u64 = 15;

/// Whether the driver should abandon the current member-await and start a new
/// coordination loop because the plan's ready frontier grew while it was
/// blocked. Pure for unit testing.
///
/// `ready_baseline` is the set of ready item ids observed at the top of the
/// loop that started this await. Any *new* ready id means work the driver has
/// never had a chance to dispatch: a failed node re-queued via `swarm retry`,
/// a node unblocked by an externally-driven completion, or a gate-injected
/// gap. Comparing against the baseline (instead of `!ready.is_empty()`) is
/// what prevents wake storms: items that were already ready when the await
/// began (e.g. just-assigned tasks still momentarily `queued`, or ready nodes
/// that could not be assigned to any drivable worker) do not re-trigger, so a
/// permanently-stuck ready node wakes the driver at most once per await.
fn await_should_wake_for_new_ready(
    ready_baseline: &std::collections::HashSet<String>,
    summary: &PlanGraphStatus,
) -> bool {
    summary
        .ready_ids
        .iter()
        .any(|id| !ready_baseline.contains(id))
}

async fn await_swarm_progress(
    ctx: &ToolContext,
    session_ids: Vec<String>,
    timeout_minutes: u64,
    reporter: &RunPlanReporter,
    assignment_count: usize,
    ready_baseline: &std::collections::HashSet<String>,
) -> Result<()> {
    let request = Request::CommAwaitMembers {
        id: REQUEST_ID,
        session_id: ctx.session_id.clone(),
        target_status: default_run_await_statuses(),
        session_ids,
        mode: Some("any".to_string()),
        timeout_secs: Some(timeout_minutes.max(1).saturating_mul(60)),
        // run_plan needs the result inline to drive its coordination loop, so it
        // explicitly opts out of the background-by-default behavior.
        background: false,
        notify: false,
        wake: false,
    };
    let socket_timeout = std::time::Duration::from_secs(
        timeout_minutes.max(1).saturating_mul(60).saturating_add(30),
    );
    let await_members = send_request_with_timeout(request, Some(socket_timeout));
    tokio::pin!(await_members);

    // While blocked on the await (potentially many minutes), periodically
    // re-read live plan + member state and push it to the progress card.
    // Without this, worker completions and externally-assigned work (manual
    // `assign_task`) only surface at the driver's own wave boundaries, so the
    // card goes stale for the whole await. Refresh failures are ignored: the
    // card is best-effort and the await result is what drives the loop.
    let refresh_period = std::time::Duration::from_secs(RUN_PLAN_PROGRESS_REFRESH_SECS);
    let mut refresh =
        tokio::time::interval_at(tokio::time::Instant::now() + refresh_period, refresh_period);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let response = loop {
        tokio::select! {
            result = &mut await_members => break result,
            _ = refresh.tick() => {
                let summary = match fetch_plan_status(&ctx.session_id).await {
                    Ok(summary) => summary,
                    Err(_) => continue,
                };
                if reporter.is_background() {
                    let live_active = fetch_in_flight_swarm_sessions(&ctx.session_id)
                        .await
                        .map(|sessions| sessions.len())
                        .unwrap_or(0);
                    let (completed, total, message) =
                        run_plan_progress_snapshot(&summary, live_active, assignment_count);
                    reporter.progress(completed, total, message).await;
                }
                // Ready frontier grew while blocked (a `swarm retry` re-queued
                // failed nodes, an external completion unblocked work, a gate
                // injected gaps): return to the coordination loop so the new
                // work is dispatched under the normal budget instead of
                // waiting out the current wave. The abandoned await is a
                // plain request future; dropping it cancels only our wait,
                // not the workers.
                if await_should_wake_for_new_ready(ready_baseline, &summary) {
                    reporter
                        .log("ready frontier grew during await (retry/requeue or external unblock); re-entering dispatch loop")
                        .await;
                    return Ok(());
                }
            }
        }
    };

    match response {
        Ok(ServerEvent::CommAwaitMembersResponse {
            completed, summary, ..
        }) => {
            if completed {
                Ok(())
            } else {
                Err(anyhow::anyhow!(
                    "Timed out waiting for swarm progress: {}",
                    summary
                ))
            }
        }
        Ok(response) => ensure_success(&response),
        Err(e) => Err(anyhow::anyhow!(
            "Failed while awaiting swarm progress: {}",
            e
        )),
    }
}

/// Decide how many swarm workers `run_plan` keeps active at once.
///
/// Policy:
///   * an explicit `requested` limit always wins (clamped to >= 1);
///   * deep mode with no explicit limit fans out wide: use `deep_cap`, where
///     `0` means "no extra cap" (`usize::MAX`) so the whole ready set is
///     dispatched, bounded only by the swarm member cap;
///   * light mode with no explicit limit keeps the small, cheap fan-out default.
///
/// Pure and side-effect free so the concurrency contract is unit-testable
/// without a live swarm.
fn resolve_run_plan_concurrency(requested: Option<usize>, is_deep: bool, deep_cap: usize) -> usize {
    match requested {
        Some(explicit) => explicit.clamp(1, crate::alphacode_swarm_core::MAX_SWARM_MEMBERS),
        None if is_deep => {
            if deep_cap == 0 {
                usize::MAX
            } else {
                deep_cap.min(crate::alphacode_swarm_core::MAX_SWARM_MEMBERS)
            }
        }
        None => LIGHT_MODE_DEFAULT_CONCURRENCY,
    }
}

/// Running tally of how well a `run_plan` drive used its concurrency budget.
///
/// Deep mode aims for broad, evidence-backed work while using parallelism when
/// it is worth the worker and provider cost. Track peak concurrency and how
/// often open slots had no ready work so the report can distinguish available
/// capacity from a justified decision to keep work coarse-grained.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct RunPlanUtilization {
    /// Highest number of simultaneously in-flight tasks observed.
    peak_in_flight: usize,
    /// Coordination loops observed.
    loops: usize,
    /// Loops where open worker slots existed but the plan had nothing ready to
    /// dispatch into them (budget idle due to graph narrowness, not the cap).
    starved_loops: usize,
}

impl RunPlanUtilization {
    /// Record one coordination loop. `open_slots` is `None` when the budget is
    /// unbounded (`concurrency_limit == usize::MAX`): an infinite budget has no
    /// meaningful starvation denominator, so only peak parallelism is tracked.
    fn record_loop(&mut self, in_flight: usize, open_slots: Option<usize>, dispatched: usize) {
        self.loops += 1;
        self.peak_in_flight = self.peak_in_flight.max(in_flight + dispatched);
        if let Some(open_slots) = open_slots
            && open_slots > 0
            && dispatched < open_slots
        {
            self.starved_loops += 1;
        }
    }

    /// Render the utilization line for the terminal report. In deep mode a
    /// starved run also gets an actionable hint, because the fix (wider
    /// decomposition) belongs to the model reading this output.
    fn report(&self, concurrency_limit: usize, is_deep: bool) -> String {
        let limit_label = if concurrency_limit == usize::MAX {
            "unbounded".to_string()
        } else {
            concurrency_limit.to_string()
        };
        let mut line = format!(
            "Budget utilization: peak {} of {} concurrent worker slot(s); {} of {} loop(s) had idle capacity with nothing ready.",
            self.peak_in_flight, limit_label, self.starved_loops, self.loops
        );
        let mostly_starved = self.loops > 0 && self.starved_loops * 2 >= self.loops;
        let ran_narrow = self.loops >= 3 && self.peak_in_flight <= 2;
        if is_deep && (mostly_starved || ran_narrow) {
            line.push_str(
                "\nDeep-mode hint: the graph ran much narrower than the agent budget. If coverage \
                 matters, expand remaining or follow-up work into substantial independent workstreams \
                 (after accounting for added provider calls and worker setup); unused slots alone are not a reason to split work.",
            );
        }
        line
    }
}

/// Extract the background task id from its output file path
/// (`<task_id>.output`), mirroring the bash tool's convention so progress
/// updates can be routed back to the background task manager.
fn task_id_from_output_path(path: &std::path::Path) -> Option<&str> {
    path.file_name()?.to_str()?.strip_suffix(".output")
}

/// Progress/log sink for a `run_plan` execution.
///
/// In background mode this appends human-readable lines to the background
/// task's output file and pushes determinate progress (terminal/total plan
/// nodes) into the background task manager, so the UI renders a live swarm
/// progress card and `bg status` stays meaningful. In inline (blocking) mode
/// every method is a no-op.
struct RunPlanReporter {
    task_id: Option<String>,
    output_path: Option<std::path::PathBuf>,
}

impl RunPlanReporter {
    fn inline() -> Self {
        Self {
            task_id: None,
            output_path: None,
        }
    }

    fn background(output_path: &std::path::Path) -> Self {
        Self {
            task_id: task_id_from_output_path(output_path).map(str::to_string),
            output_path: Some(output_path.to_path_buf()),
        }
    }

    /// Whether this reporter feeds a live background progress card (inline
    /// reporters are no-ops, so refresh polling would be wasted requests).
    fn is_background(&self) -> bool {
        self.task_id.is_some()
    }

    async fn log(&self, line: &str) {
        let Some(path) = &self.output_path else {
            return;
        };
        use tokio::io::AsyncWriteExt;
        if let Ok(mut file) = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await
        {
            let _ = file.write_all(format!("{}\n", line).as_bytes()).await;
        }
    }

    async fn progress(&self, terminal: usize, total: usize, message: String) {
        let Some(task_id) = &self.task_id else {
            return;
        };
        let progress = crate::bus::BackgroundTaskProgress {
            kind: crate::bus::BackgroundTaskProgressKind::Determinate,
            percent: None,
            message: Some(message),
            current: Some(terminal as u64),
            total: Some(total as u64),
            unit: Some("nodes".to_string()),
            eta_seconds: None,
            updated_at: chrono::Utc::now().to_rfc3339(),
            source: crate::bus::BackgroundTaskProgressSource::Reported,
        }
        .normalize();
        let _ = crate::background::global()
            .update_progress(task_id, progress)
            .await;
    }

    /// Record an explicit checkpoint (a ALPHACODE_CHECKPOINT-style milestone) on
    /// the background task, so pause/alert moments surface as checkpoint events
    /// in the UI instead of only trailing the output log. No-op inline.
    async fn checkpoint(&self, message: &str) {
        self.log(message).await;
        let Some(task_id) = &self.task_id else {
            return;
        };
        let progress = crate::bus::BackgroundTaskProgress {
            kind: crate::bus::BackgroundTaskProgressKind::Indeterminate,
            percent: None,
            message: Some(message.to_string()),
            current: None,
            total: None,
            unit: None,
            eta_seconds: None,
            updated_at: chrono::Utc::now().to_rfc3339(),
            source: crate::bus::BackgroundTaskProgressSource::Reported,
        }
        .normalize();
        let _ = crate::background::global()
            .update_checkpoint(task_id, progress)
            .await;
    }

    /// Rewrite the output file so `summary` leads and the progressive log
    /// trails it. Background completion previews take the first ~500 chars of
    /// the output file, so the terminal summary must come first for the
    /// agent's wake notification to be useful.
    async fn finalize(&self, summary: &str) {
        let Some(path) = &self.output_path else {
            return;
        };
        let log = tokio::fs::read_to_string(path).await.unwrap_or_default();
        let content = if log.trim().is_empty() {
            format!("{}\n", summary)
        } else {
            format!("{}\n\n--- run log ---\n{}", summary, log)
        };
        let _ = tokio::fs::write(path, content).await;
    }
}

/// Per-process registry of sessions with a `run_plan` driver claimed or
/// running. The duplicate-driver guard does its check-and-insert under this
/// one lock, so two `run_plan` calls racing in the same batch cannot both
/// pass. Deliberately per-process: a stale `Running` status file left on disk
/// by a previous (reloaded/crashed) server process must never block
/// restarting the driver.
fn run_plan_driver_claims() -> &'static std::sync::Mutex<HashMap<String, RunPlanDriverClaim>> {
    static CLAIMS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, RunPlanDriverClaim>>> =
        std::sync::OnceLock::new();
    CLAIMS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

enum RunPlanDriverClaim {
    /// Claimed, background task not spawned yet.
    Starting,
    /// Driver spawned as this background task.
    Running(String),
}

enum RunPlanDriverClaimResult {
    Claimed(RunPlanClaimGuard),
    /// A driver already holds the claim. Carries its task id when known
    /// (None while the winner is still between claim and spawn).
    AlreadyRunning(Option<String>),
}

/// RAII holder for a `Starting` claim. Dropping it without
/// [`RunPlanClaimGuard::record_task`] releases the claim, so a cancelled or
/// failed startup path cannot permanently block `run_plan` for the session.
struct RunPlanClaimGuard {
    session_id: String,
    defused: bool,
}

impl RunPlanClaimGuard {
    /// Upgrade the claim to `Running(task_id)`. From here staleness is
    /// resolved via `BackgroundTaskManager::is_live_task`: once the driver
    /// task finishes (and is pruned from the live map), the next claim
    /// replaces this entry.
    fn record_task(mut self, task_id: &str) {
        let mut claims = run_plan_driver_claims()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        claims.insert(
            self.session_id.clone(),
            RunPlanDriverClaim::Running(task_id.to_string()),
        );
        self.defused = true;
    }
}

impl Drop for RunPlanClaimGuard {
    fn drop(&mut self) {
        if self.defused {
            return;
        }
        let mut claims = run_plan_driver_claims()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Only release a claim this guard still owns.
        if matches!(
            claims.get(&self.session_id),
            Some(RunPlanDriverClaim::Starting)
        ) {
            claims.remove(&self.session_id);
        }
    }
}

/// Atomically claim the `run_plan` driver slot for `session_id`.
///
/// Check-and-insert happens under one lock. An existing `Running` claim only
/// blocks while its background task is still live in this process; a claim
/// left by a finished (pruned) or pre-reload driver is replaced.
fn try_claim_run_plan_driver(
    manager: &crate::background::BackgroundTaskManager,
    session_id: &str,
) -> RunPlanDriverClaimResult {
    let mut claims = run_plan_driver_claims()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match claims.get(session_id) {
        Some(RunPlanDriverClaim::Starting) => {
            return RunPlanDriverClaimResult::AlreadyRunning(None);
        }
        Some(RunPlanDriverClaim::Running(task_id)) => {
            if manager.is_live_task(task_id) {
                return RunPlanDriverClaimResult::AlreadyRunning(Some(task_id.clone()));
            }
            // Stale claim: the driver task already finished or belonged to a
            // previous process image. Fall through and take over.
        }
        None => {}
    }
    claims.insert(session_id.to_string(), RunPlanDriverClaim::Starting);
    RunPlanDriverClaimResult::Claimed(RunPlanClaimGuard {
        session_id: session_id.to_string(),
        defused: false,
    })
}

/// Drive `run_plan` as a managed background task and return immediately.
///
/// The coordinating agent stays responsive: the plan loop runs inside the
/// shared `BackgroundTaskManager` (task id, progress card, `bg` tool
/// integration), and completion is delivered through the standard notify/wake
/// path like any other background task.
async fn run_swarm_plan_in_background(
    ctx: &ToolContext,
    params: CommunicateInput,
) -> Result<ToolOutput> {
    // Validate the plan inline so an empty/broken plan errors immediately
    // instead of as a delayed background failure.
    let initial_summary = fetch_plan_status(&ctx.session_id).await?;
    if initial_summary.item_count == 0 {
        return Ok(ToolOutput::new("No swarm plan items to run."));
    }

    // Refuse to start a second driver for the same session: two concurrent
    // run_plan loops would race on assignments and double-spawn workers. The
    // claim is check-and-insert under one lock, so two run_plan calls in the
    // same batch cannot both pass. Only drivers live in this process count; a
    // stale "running" status file left by a server reload must not block
    // restarting the driver (the claim map is per-process and dead task ids
    // fail the is_live_task check).
    let manager = crate::background::global();
    let claim = match try_claim_run_plan_driver(manager, &ctx.session_id) {
        RunPlanDriverClaimResult::Claimed(claim) => claim,
        RunPlanDriverClaimResult::AlreadyRunning(existing) => {
            return Ok(ToolOutput::new(match existing {
                Some(task_id) => format!(
                    "A swarm run_plan driver is already running for this session (task {}). \
                     Check it with `bg action=\"status\" task_id=\"{}\"` or `swarm plan_status` instead of starting another.",
                    task_id, task_id
                ),
                None => "A swarm run_plan driver is already starting for this session. \
                         Check it with `swarm plan_status` instead of starting another."
                    .to_string(),
            }));
        }
    };

    let notify = params.notify.unwrap_or(true);
    let wake = params.wake.unwrap_or(true);
    // Keep the display name free of the "·" separator used by the background
    // notification markdown header, or downstream parsing mis-splits the label.
    let display_name = format!(
        "run_plan ({} nodes, {} mode)",
        initial_summary.item_count, initial_summary.mode
    );

    let bg_ctx = ctx.clone();
    let info = crate::background::global()
        .spawn_with_notify(
            "swarm",
            Some(display_name.clone()),
            &ctx.session_id,
            notify,
            wake,
            move |output_path| async move {
                let reporter = RunPlanReporter::background(&output_path);
                match run_swarm_plan_to_terminal(&bg_ctx, &params, &reporter).await {
                    Ok(output) => {
                        reporter.finalize(&output.output).await;
                        Ok(TaskResult::completed(Some(0)))
                    }
                    Err(error) => {
                        let message = format!("run_plan failed: {}", error);
                        reporter.finalize(&message).await;
                        Ok(TaskResult::failed(None, message))
                    }
                }
            },
        )
        .await;
    claim.record_task(&info.task_id);

    let delivery_note = if wake {
        "You'll be woken with the result when the plan reaches a terminal state."
    } else if notify {
        "A notification will appear when the plan reaches a terminal state."
    } else {
        "Notifications disabled. Use the `bg` tool to check status."
    };
    let output = format!(
        "🐝 Swarm plan running in background.\n\n\
         Task ID: {}\n\
         Plan: {} node(s), {} mode\n\
         Output file: {}\n\n\
         {}\n\
         Check progress: use the `bg` tool with action=\"status\" and task_id=\"{}\", or `swarm plan_status`.\n\
         Note: this driver rides through server reloads automatically (plan state and workers live server-side); if this process itself exits, rerun `swarm run_plan` to resume driving the same plan.",
        info.task_id,
        initial_summary.item_count,
        initial_summary.mode,
        info.output_file.display(),
        delivery_note,
        info.task_id,
    );

    Ok(ToolOutput::new(output)
        .with_title(format!("Swarm run_plan in background: {}", info.task_id))
        .with_metadata(json!({
            "background": true,
            "swarm": true,
            "task_id": info.task_id,
            "display_name": display_name,
            "output_file": info.output_file.to_string_lossy(),
            "status_file": info.status_file.to_string_lossy(),
        })))
}

/// Hint appended to every `run_plan` driver failure: the driver exits without
/// the end-of-run cleanup, so spawned workers keep running even when
/// `retain_agents=false`, and the caller must know how to stop or resume them.
const RUN_PLAN_WORKER_RETENTION_HINT: &str = "\nSpawned workers were retained; run `swarm cleanup` to stop them, rerun `swarm run_plan` to resume driving the same plan, or `swarm plan_status` to inspect.";

/// Append the worker-retention hint to a driver failure message, idempotently
/// so wrappers that re-report an already-hinted error do not duplicate it.
fn with_worker_retention_hint(message: String) -> String {
    if message.ends_with(RUN_PLAN_WORKER_RETENTION_HINT) {
        message
    } else {
        format!("{message}{RUN_PLAN_WORKER_RETENTION_HINT}")
    }
}

/// How the `run_plan` assignment loop should react to a `CommAssignNext` error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignErrorAction {
    /// No more runnable work or no eligible workers: stop assigning this loop
    /// and continue with in-flight work.
    BreakGracefully,
    /// The swarm hit its total member cap so fresh spawns are refused: free
    /// finished owned workers and/or fall back to reusing ready workers instead
    /// of aborting the whole run.
    RecoverCapacity,
    /// Provider rate limit (429): back off and reduce concurrency.
    RateLimited,
    /// Anything else is a real failure.
    Fail,
}

fn classify_assign_error(message: &str) -> AssignErrorAction {
    let lower = message.to_ascii_lowercase();
    if message.contains("No runnable unassigned tasks")
        || message.contains("No ready or completed swarm agents")
    {
        AssignErrorAction::BreakGracefully
    } else if message.contains("Swarm member limit reached") {
        AssignErrorAction::RecoverCapacity
    } else if lower.contains("rate limit")
        || lower.contains("too many requests")
        || lower.contains("429")
        || lower.contains("throttl")
    {
        AssignErrorAction::RateLimited
    } else {
        AssignErrorAction::Fail
    }
}

/// Next step for a slot whose assignment was refused by the member cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapRecoveryStep {
    /// Cleanup freed capacity: retry the slot keeping the fresh-spawn preference.
    RetryFresh,
    /// Nothing was freed: retry the slot in reuse-only mode (no spawning).
    RetryReuse,
    /// Recovery already ran and the cap still refuses this slot: stop assigning
    /// this loop and continue with in-flight work.
    GiveUp,
}

/// Pure recovery policy for a member-cap refusal, keyed on how many times this
/// slot already hit the cap (`cap_hits`) and how many workers the incremental
/// cleanup freed. Kept side-effect free so the fallback contract is unit
/// testable without a live swarm.
fn cap_recovery_step(cap_hits: usize, freed: usize) -> CapRecoveryStep {
    if cap_hits > 1 {
        CapRecoveryStep::GiveUp
    } else if freed > 0 {
        CapRecoveryStep::RetryFresh
    } else {
        CapRecoveryStep::RetryReuse
    }
}

/// Count each plan node at most once as terminal: completed, failed, blocked,
/// and cycle sets overlap in places (and failed nodes appear in none of the
/// legacy three), so a plain sum both over- and under-counts.
fn plan_terminal_node_count(summary: &PlanGraphStatus) -> usize {
    summary
        .completed_ids
        .iter()
        .chain(summary.failed_ids.iter())
        .chain(summary.blocked_ids.iter())
        .chain(summary.cycle_ids.iter())
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// Numbers for the `run_plan` background progress card. Pure for unit testing.
///
/// The percent-driving pair is `(completed, total)`: only *completed* nodes
/// count toward 100%, so a run where most nodes failed reads as mostly
/// unfinished instead of "98% complete" (failed/blocked counts are surfaced in
/// the message instead). `live_active` is the count of in-flight worker
/// sessions observed from member state; the card shows whichever of plan
/// execution state (`active_ids`) or live member state is larger, so nodes
/// assigned outside this driver (e.g. manual `assign_task`) still show as
/// active.
fn run_plan_progress_snapshot(
    summary: &PlanGraphStatus,
    live_active: usize,
    assignment_count: usize,
) -> (usize, usize, String) {
    let completed = summary.completed_ids.len();
    let active = summary.active_ids.len().max(live_active);
    let message = format!(
        "completed {} · failed {} · blocked {} · active {} · assignments {}",
        completed,
        summary.failed_ids.len(),
        summary.blocked_ids.len(),
        active,
        assignment_count
    );
    (completed, summary.item_count, message)
}

/// Terminal-state summary line for `run_plan`, including failed nodes so a run
/// with failures never reads like a clean finish. Pure for unit testing.
fn format_run_plan_terminal_summary(
    loop_count: usize,
    summary: &PlanGraphStatus,
    assignment_count: usize,
) -> String {
    let mut output = format!(
        "Swarm plan reached terminal/blocked state after {} loop(s). completed={} failed={} blocked={} cycles={} active={} assignments={}",
        loop_count,
        summary.completed_ids.len(),
        summary.failed_ids.len(),
        summary.blocked_ids.len(),
        summary.cycle_ids.len(),
        summary.active_ids.len(),
        assignment_count
    );
    if summary.mode.eq_ignore_ascii_case("deep") {
        output.push_str(&format!(
            "\nGrowth: {} seeded -> {} nodes ({} machinery-grown: expansions, gate-injected gaps, gates).",
            summary.seeded_count, summary.item_count, summary.grown_count
        ));
    }
    if !summary.failed_ids.is_empty() {
        output.push_str(&format!(
            "\nFailed nodes: {}. This run did NOT finish cleanly; inspect them with `swarm plan_status` and retry or salvage before trusting the result.",
            summary.failed_ids.join(", ")
        ));
        // Recorded failure reasons make the summary self-explanatory: a wave
        // of "task failed: ... 401 Unauthorized" lines names the root cause
        // without another plan_status round-trip.
        for id in &summary.failed_ids {
            if let Some(reason) = summary.failed_reasons.get(id) {
                output.push_str(&format!("\n  {}: {}", id, reason));
            }
        }
    }
    output
}

/// Minimum number of credential-failed workers that count as a wave rather
/// than an isolated bad worker.
const CREDENTIAL_FAILURE_WAVE_MIN_WORKERS: usize = 2;

/// How recent a worker's credential failure must be (via `status_age_secs`) to
/// count toward a wave. Old failed workers from a previous, already-diagnosed
/// wave must not re-trip the breaker after the user fixes auth and retries.
const CREDENTIAL_FAILURE_WAVE_WINDOW_SECS: u64 = 60;

/// A wave of worker failures that share one credential-shaped root cause.
///
/// When dispatched workers die within seconds of assignment with 401 /
/// `invalid_grant` / `authentication_error`-style errors, the credential is
/// broken for every worker on that route: assigning more nodes only fails more
/// of the plan. Detecting the wave lets `run_plan` pause dispatching and
/// surface the one real fix instead of silently burning the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CredentialFailureWave {
    /// Failed worker sessions in the wave.
    session_ids: Vec<String>,
    /// Representative failure detail (first observed).
    sample_detail: String,
    /// Provider named by the failing workers, when known (e.g. "anthropic").
    provider: Option<String>,
}

/// Detect a credential-failure wave in a swarm member snapshot.
///
/// A wave exists when, with **zero completed plan nodes**, at least
/// [`CREDENTIAL_FAILURE_WAVE_MIN_WORKERS`] drivable workers sit in `failed`
/// status whose detail classifies as a credential failure (via the shared
/// [`crate::provider::error_looks_like_credential_failure`] classifier) and
/// whose failure is recent (`status_age_secs <= window_secs`). Pure over its
/// inputs so the breaker contract is unit-testable without a live swarm.
fn detect_credential_failure_wave(
    members: &[AgentInfo],
    coordinator_session_id: &str,
    completed_node_count: usize,
    window_secs: u64,
) -> Option<CredentialFailureWave> {
    if completed_node_count > 0 {
        return None;
    }
    let mut session_ids = Vec::new();
    let mut sample_detail: Option<String> = None;
    let mut provider: Option<String> = None;
    for member in members {
        if member.session_id == coordinator_session_id {
            continue;
        }
        if !swarm_member_is_drivable_worker(member, coordinator_session_id) {
            continue;
        }
        if member.status.as_deref() != Some("failed") {
            continue;
        }
        let Some(detail) = member.detail.as_deref() else {
            continue;
        };
        if !crate::provider::error_looks_like_credential_failure(detail) {
            continue;
        }
        // Require a known, recent failure age: stale failed workers (or ones
        // whose age did not propagate) must not re-trip the breaker.
        if !matches!(member.status_age_secs, Some(age) if age <= window_secs) {
            continue;
        }
        session_ids.push(member.session_id.clone());
        if sample_detail.is_none() {
            sample_detail = Some(detail.to_string());
        }
        if provider.is_none() {
            provider = member.provider_name.clone();
        }
    }
    if session_ids.len() < CREDENTIAL_FAILURE_WAVE_MIN_WORKERS {
        return None;
    }
    Some(CredentialFailureWave {
        session_ids,
        sample_detail: sample_detail.unwrap_or_default(),
        provider,
    })
}

/// The `alphacode login` invocation most likely to fix a credential wave for
/// `provider`, mapping provider names to their login provider keys.
fn credential_login_fix_hint(provider: Option<&str>) -> String {
    let lowered = provider.map(str::to_ascii_lowercase);
    let target = match lowered.as_deref() {
        Some("anthropic" | "claude") => "claude",
        Some("openai" | "codex") => "openai",
        Some("google" | "gemini") => "gemini",
        Some(other) if !other.trim().is_empty() => other,
        _ => "<provider>",
    };
    format!("`alphacode login --provider {target}`")
}

/// Actionable pause message for a credential-failure wave: names the failed
/// workers, the credential-shaped root cause, and the fix. Pure for unit
/// testing; used both as the run error and as the swarm broadcast body.
fn format_credential_failure_wave_error(wave: &CredentialFailureWave, window_secs: u64) -> String {
    format!(
        "run_plan paused dispatching: {count} worker(s) failed within {window_secs}s with \
         credential/auth failures and no plan node has completed (e.g. {first}: \"{sample}\"). \
         A broken credential (expired OAuth session, revoked refresh token, or invalid API key) \
         fails every worker on that route, so assigning more nodes would only fail more of the \
         plan. Fix auth first: run {login_hint} (or pin a working API-key route), then requeue \
         the failed nodes (`swarm retry`) and run `swarm run_plan` again.",
        count = wave.session_ids.len(),
        first = wave
            .session_ids
            .first()
            .map(String::as_str)
            .unwrap_or("worker"),
        sample = wave.sample_detail,
        login_hint = credential_login_fix_hint(wave.provider.as_deref()),
    )
}

/// Whether an error from a driver server round-trip is a *transport outage*
/// (server reload, socket listener restart, dropped connection) rather than
/// an application-level failure. Plan state and workers live server-side, so
/// an outage is survivable: the driver waits and reconnects instead of dying
/// and leaving the plan undriven until a human reruns `run_plan`.
fn is_transport_outage_error(error: &anyhow::Error) -> bool {
    if error.downcast_ref::<std::io::Error>().is_some() {
        return true;
    }
    let message = format!("{error:#}").to_ascii_lowercase();
    [
        "connection closed before receiving response",
        "timed out waiting for response",
        "connection refused",
        "connection reset",
        "broken pipe",
        "failed to connect",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// Backoff before the driver's next reconnect attempt after `consecutive`
/// consecutive outage observations: quick at first (a reload usually takes
/// seconds), then patient. Pure for unit testing.
fn outage_backoff_delay(consecutive: u32) -> std::time::Duration {
    let secs = match consecutive {
        0 | 1 => 2,
        2 => 5,
        3 => 10,
        4 => 15,
        _ => 30,
    };
    std::time::Duration::from_secs(secs)
}

/// Total wall-clock time the `run_plan` driver tolerates a server outage
/// before giving up. Generous enough to cover a slow server reload plus a
/// provider-catalog refresh, bounded so a genuinely dead server does not
/// leave a zombie driver running forever.
const MAX_DRIVER_OUTAGE: std::time::Duration = std::time::Duration::from_secs(600);

/// Tracks an in-progress server outage for the plan driver: when it started
/// and how many consecutive round-trips have failed, so reconnect backoff
/// and the give-up budget survive across coordination loops.
#[derive(Debug, Default)]
struct OutageTracker {
    started: Option<std::time::Instant>,
    consecutive: u32,
}

impl OutageTracker {
    /// Record a failed round-trip. Returns the delay to wait before the
    /// next attempt, or `None` when the outage budget is exhausted and the
    /// driver should give up.
    fn record_outage(&mut self) -> Option<std::time::Duration> {
        let started = *self.started.get_or_insert_with(std::time::Instant::now);
        if started.elapsed() > MAX_DRIVER_OUTAGE {
            return None;
        }
        self.consecutive = self.consecutive.saturating_add(1);
        Some(outage_backoff_delay(self.consecutive))
    }

    /// Record a successful round-trip: the outage is over.
    fn record_success(&mut self) {
        self.started = None;
        self.consecutive = 0;
    }
}

/// Why a failed plan node is eligible for automatic route failover. Only
/// provider-side failures qualify: a node that failed because its *task* is
/// wrong (bad instructions, a test that legitimately fails, a tool error)
/// must stay failed for a human to see, while a node whose *route* died says
/// nothing about the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeFailoverClass {
    /// Credential/auth failure: every route behind the same credential is
    /// broken, so the replacement must come from a different credential.
    Credential,
    /// Rate limit / throttling: the route may recover, so back off before
    /// reassigning and prefer a different route.
    RateLimit,
    /// Provider unavailable, exhausted quota, transient transport, or 5xx.
    ProviderUnavailable,
    /// Request-size / context-window failure: another provider may accept
    /// the same work with a larger window.
    RequestSize,
}

/// Classify a failed node's recorded reason for failover eligibility, using
/// the shared provider-core classifiers so the driver agrees with the rest
/// of the product about what a credential failure or a 429 looks like.
/// `None` means "not a route problem" — the failure stays terminal.
fn node_failover_class(reason: &str) -> Option<NodeFailoverClass> {
    if crate::provider::error_looks_like_credential_failure(reason) {
        return Some(NodeFailoverClass::Credential);
    }
    match crate::provider::classify_failover_error_message(reason) {
        crate::provider::FailoverDecision::None => None,
        crate::provider::FailoverDecision::RetryNextProvider => {
            Some(NodeFailoverClass::RequestSize)
        }
        crate::provider::FailoverDecision::RetryAndMarkUnavailable => {
            if reason_looks_like_rate_limit(reason) {
                Some(NodeFailoverClass::RateLimit)
            } else {
                Some(NodeFailoverClass::ProviderUnavailable)
            }
        }
    }
}

fn reason_looks_like_rate_limit(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("rate limit")
        || lower.contains("too many requests")
        || lower.contains("429")
        || lower.contains("throttl")
}

/// Backoff before reassigning a rate-limited node, growing with the number
/// of failovers already attempted for it. Pure for unit testing.
fn rate_limit_failover_backoff(prior_attempts: u32) -> std::time::Duration {
    let secs = match prior_attempts {
        0 => 5,
        1 => 15,
        _ => 30,
    };
    std::time::Duration::from_secs(secs)
}

/// Per-node automatic failover budget for one `run_plan` run. Two hops are
/// enough to escape a broken credential and a throttled provider; a node
/// that has burned three distinct routes has a deeper problem a human
/// should see, and unbounded hopping would just burn quota on every route.
const MAX_NODE_FAILOVER_ATTEMPTS: u32 = 2;

/// Run-wide automatic failover budget: a systemic outage should surface as
/// a failed run with clear reasons, not as the driver quietly cycling the
/// whole catalog for every node.
const MAX_RUN_FAILOVERS: usize = 16;

/// Driver-side bookkeeping for automatic node failovers: per-node attempt
/// counts, the routes already tried per node (never re-pick a route that
/// already failed this node), and a human-readable event log folded into
/// the terminal summary so the automation is auditable after the fact.
#[derive(Debug, Default)]
struct NodeFailoverTracker {
    attempts: HashMap<String, u32>,
    tried_routes: HashMap<String, HashSet<String>>,
    total: usize,
    events: Vec<String>,
}

impl NodeFailoverTracker {
    fn attempts_for(&self, node_id: &str) -> u32 {
        self.attempts.get(node_id).copied().unwrap_or(0)
    }

    fn can_attempt(&self, node_id: &str) -> bool {
        self.attempts_for(node_id) < MAX_NODE_FAILOVER_ATTEMPTS && self.total < MAX_RUN_FAILOVERS
    }

    fn tried_routes_for(&self, node_id: &str) -> HashSet<String> {
        self.tried_routes.get(node_id).cloned().unwrap_or_default()
    }

    fn record_attempt(&mut self, node_id: &str, route_id: &str, event: String) {
        *self.attempts.entry(node_id.to_string()).or_insert(0) += 1;
        self.tried_routes
            .entry(node_id.to_string())
            .or_default()
            .insert(route_id.to_string());
        self.total += 1;
        self.events.push(event);
    }

    fn report(&self) -> String {
        if self.events.is_empty() {
            return String::new();
        }
        let mut out = format!("\nAutomatic failovers ({}):", self.events.len());
        for event in &self.events {
            out.push_str(&format!("\n  - {event}"));
        }
        out
    }
}

/// Pick the route a failed node should fail over to. First choice is the
/// shared failover picker's answer relative to the current route identity
/// (same model on another auth method beats a provider hop; a credential
/// failure excludes every route behind the broken credential). If that
/// yields nothing new, fall back to the cheapest available route the node
/// has not already tried. Pure over its inputs for unit testing.
fn pick_failover_route<'a>(
    routes: &'a [crate::alphacode_provider_core::ModelRoute],
    current_model: Option<&str>,
    current_provider: Option<&str>,
    tried_route_ids: &HashSet<String>,
    credential_failure: bool,
) -> Option<&'a crate::alphacode_provider_core::ModelRoute> {
    if let (Some(model), Some(provider)) = (current_model, current_provider)
        && let Some(index) = crate::provider::pick_next_fallback_route_with_options(
            routes,
            model,
            provider,
            "",
            crate::provider::FallbackPickOptions { credential_failure },
        )
    {
        let route = &routes[index];
        if !tried_route_ids.contains(&route.routable_id()) {
            return Some(route);
        }
    }
    crate::provider::pick_auto_route(routes, tried_route_ids).map(|index| &routes[index])
}

/// Resolve model routes currently used by stale workers, so their first
/// redispatch can deliberately start on a different route.
fn stale_worker_route_ids(
    routes: &[crate::alphacode_provider_core::ModelRoute],
    members: &[AgentInfo],
    coordinator_session_id: &str,
) -> HashSet<String> {
    routes
        .iter()
        .filter(|route| {
            members.iter().any(|member| {
                member.status.as_deref() == Some("stale")
                    && swarm_member_is_drivable_worker(member, coordinator_session_id)
                    && member
                        .provider_model
                        .as_deref()
                        .is_some_and(|model| route.model.eq_ignore_ascii_case(model))
                    && member.provider_name.as_deref().is_some_and(|provider| {
                        crate::alphacode_provider_core::model_route_provider_labels_match(
                            &route.provider,
                            provider,
                        )
                    })
            })
        })
        .map(crate::alphacode_provider_core::ModelRoute::routable_id)
        .collect()
}

#[cfg(test)]
#[path = "communicate/failover_policy_tests.rs"]
mod failover_policy_tests;

/// Outcome of one automatic-failover pass over the plan's failed nodes.
#[derive(Debug, Default)]
struct FailoverPassOutcome {
    /// Nodes successfully re-placed on a new worker/route this pass.
    placed: usize,
    /// Nodes a failover was attempted for (spawn + replace issued).
    attempted: usize,
}

/// Best-effort broadcast of a plan-level alert to the whole swarm, so live
/// members and attached UIs see why dispatch stopped.
async fn broadcast_plan_alert(ctx: &ToolContext, message: &str) -> Result<()> {
    let request = Request::CommMessage {
        id: REQUEST_ID,
        from_session: ctx.session_id.clone(),
        message: message.to_string(),
        to_session: None,
        channel: None,
        wake: None,
        delivery: None,
        tldr: Some("run_plan paused: credential failure wave; fix auth then retry".to_string()),
    };
    match send_request(request).await {
        Ok(response) => ensure_success(&response),
        Err(e) => Err(anyhow::anyhow!("Failed to broadcast plan alert: {}", e)),
    }
}

/// Spawn a fresh worker pinned to an explicit route for a failover
/// reassignment. Mirrors `spawn_assignment_session`, but the model is the
/// failover pick rather than the run's configured model.
async fn spawn_failover_session(
    ctx: &ToolContext,
    params: &CommunicateInput,
    route_id: &str,
    node_id: &str,
) -> Result<String> {
    let spawn_request = Request::CommSpawn {
        id: REQUEST_ID,
        session_id: ctx.session_id.clone(),
        working_dir: params.working_dir.clone(),
        initial_message: None,
        request_nonce: Some(fresh_spawn_request_nonce(ctx)),
        spawn_mode: params.spawn_mode.clone(),
        model: Some(route_id.to_string()),
        effort: params.effort.clone(),
        label: Some(format!("failover: {node_id}")),
    };

    match send_request(spawn_request).await {
        Ok(ServerEvent::CommSpawnResponse { new_session_id, .. }) if !new_session_id.is_empty() => {
            // Failover workers run the same hunt node: they inherit
            // the coordinator's scope before the replace hands them
            // the task.
            inherit_coordinator_scope(&ctx.session_id, &new_session_id);
            Ok(new_session_id)
        }
        Ok(spawn_response) => {
            ensure_success(&spawn_response)?;
            Err(anyhow::anyhow!(
                "Failover spawn succeeded but new session ID was not returned."
            ))
        }
        Err(e) => Err(anyhow::anyhow!(
            "Failed to spawn failover worker for {}: {}",
            node_id,
            e
        )),
    }
}

/// One automatic-failover pass over the plan's failed nodes: every node
/// whose recorded failure is a *route* problem (credential, rate limit,
/// provider unavailable, transient transport/5xx, request size) and which
/// still has failover budget is moved to a fresh worker on an alternate route
/// automatically — the mid-run counterpart of the spawn-time failover chain. Task-level
/// failures (the shared classifiers return `None`) are never touched: they
/// stay failed for a human to see.
///
/// The move is spawn-then-`replace`: a fresh worker is created on the
/// picked route and the plan's task-control `replace` hands it the node
/// (the server refuses completed/running nodes, and the displaced worker
/// is told to stand down), so the node's recorded progress and checkpoint
/// stay attached to the plan item while the execution route changes.
async fn attempt_node_failovers(
    ctx: &ToolContext,
    params: &CommunicateInput,
    summary: &PlanGraphStatus,
    members: &[AgentInfo],
    tracker: &mut NodeFailoverTracker,
    adaptive: &mut AdaptiveConcurrency,
    reporter: &RunPlanReporter,
) -> Result<FailoverPassOutcome> {
    let eligible: Vec<(String, String, NodeFailoverClass)> = summary
        .failed_ids
        .iter()
        .filter_map(|node_id| {
            let reason = summary.failed_reasons.get(node_id)?;
            let class = node_failover_class(reason)?;
            tracker
                .can_attempt(node_id)
                .then(|| (node_id.clone(), reason.clone(), class))
        })
        .collect();
    if eligible.is_empty() {
        return Ok(FailoverPassOutcome::default());
    }

    let (catalog_current_model, routes) = match fetch_model_routes(&ctx.session_id).await {
        Ok(pair) => pair,
        Err(error) => {
            // Without a catalog there is nothing principled to pick; leave
            // the nodes failed for this loop (the pass retries next loop)
            // rather than guessing a route.
            reporter
                .log(&format!(
                    "automatic failover: could not fetch the route catalog ({error}); leaving {} failed node(s) for the next loop",
                    eligible.len()
                ))
                .await;
            return Ok(FailoverPassOutcome::default());
        }
    };
    // The route identity the run has been using: an explicit per-run model
    // pin wins; `auto`/sentinel pins defer to the catalog's current model.
    let current_model = params
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| {
            !model.is_empty()
                && !model.eq_ignore_ascii_case("auto")
                && !model.eq_ignore_ascii_case("inherit")
                && !model.eq_ignore_ascii_case("coordinator")
        })
        .map(str::to_string)
        .or(catalog_current_model);
    // Provider labels of workers currently sitting in a credential-shaped
    // failure: the picker's "current provider" for exclusion purposes.
    let failing_provider = members
        .iter()
        .filter(|member| swarm_member_is_drivable_worker(member, &ctx.session_id))
        .filter(|member| member.status.as_deref() == Some("failed"))
        .filter(|member| {
            member
                .detail
                .as_deref()
                .is_some_and(crate::provider::error_looks_like_credential_failure)
        })
        .find_map(|member| member.provider_name.clone());

    let mut outcome = FailoverPassOutcome::default();
    for (node_id, reason, class) in eligible {
        let tried = tracker.tried_routes_for(&node_id);
        let Some(route) = pick_failover_route(
            &routes,
            current_model.as_deref(),
            failing_provider.as_deref(),
            &tried,
            class == NodeFailoverClass::Credential,
        ) else {
            reporter
                .log(&format!(
                    "automatic failover: no untried available route remains for node {node_id} ({class:?}: {reason}); leaving it failed",
                ))
                .await;
            continue;
        };
        let route_id = route.routable_id();
        if class == NodeFailoverClass::RateLimit {
            // Respect the throttling provider: feed the adaptive controller
            // and wait before the replacement worker starts hammering.
            adaptive.record_rate_limit_hit();
            let backoff = rate_limit_failover_backoff(tracker.attempts_for(&node_id));
            reporter
                .log(&format!(
                    "automatic failover: node {node_id} was rate-limited; backing off {}s before reassigning on {route_id}",
                    backoff.as_secs()
                ))
                .await;
            tokio::time::sleep(backoff).await;
        }

        outcome.attempted += 1;
        let new_session = match spawn_failover_session(ctx, params, &route_id, &node_id).await {
            Ok(session_id) => session_id,
            Err(error) => {
                // A member-cap refusal is recoverable: free finished owned
                // workers (the failed predecessors usually qualify) and
                // retry the spawn once, mirroring the assignment loop.
                if error.to_string().contains("Swarm member limit reached") {
                    let freed = cleanup_finished_workers_for_capacity(ctx, &[], reporter).await;
                    if freed > 0 {
                        match spawn_failover_session(ctx, params, &route_id, &node_id).await {
                            Ok(session_id) => session_id,
                            Err(retry_error) => {
                                reporter
                                    .log(&format!(
                                        "automatic failover: spawn for node {node_id} on {route_id} failed after freeing {freed} worker(s): {retry_error}"
                                    ))
                                    .await;
                                tracker.record_attempt(
                                    &node_id,
                                    &route_id,
                                    format!(
                                        "{node_id}: failover spawn on {route_id} failed: {retry_error}"
                                    ),
                                );
                                continue;
                            }
                        }
                    } else {
                        reporter
                            .log(&format!(
                                "automatic failover: spawn for node {node_id} refused by the member cap and no finished workers could be freed"
                            ))
                            .await;
                        continue;
                    }
                } else if is_transport_outage_error(&error) {
                    // Server outage mid-pass: surface it so the driver loop
                    // applies its reconnect policy instead of burning the
                    // node's failover budget on a dead connection.
                    return Err(error);
                } else {
                    reporter
                        .log(&format!(
                            "automatic failover: spawn for node {node_id} on {route_id} failed: {error}"
                        ))
                        .await;
                    tracker.record_attempt(
                        &node_id,
                        &route_id,
                        format!("{node_id}: failover spawn on {route_id} failed: {error}"),
                    );
                    continue;
                }
            }
        };

        let replace_request = Request::CommTaskControl {
            id: REQUEST_ID,
            session_id: ctx.session_id.clone(),
            action: "replace".to_string(),
            task_id: node_id.clone(),
            target_session: Some(new_session.clone()),
            message: Some(format!(
                "Automatic failover: the previous worker failed with a {class:?} route failure ({reason}). \
                 This task has been moved to a fresh worker on route {route_id}; continue the task from its plan description and any checkpoint state."
            )),
        };
        match send_request(replace_request).await {
            Ok(ServerEvent::CommTaskControlResponse { .. }) => {
                outcome.placed += 1;
                let event = format!(
                    "{node_id}: {class:?} failure ({reason}) -> fresh worker {new_session} on {route_id}"
                );
                reporter.log(&format!("automatic failover: {event}")).await;
                tracker.record_attempt(&node_id, &route_id, event);
            }
            Ok(response) => {
                let detail = check_error(&response)
                    .map(str::to_string)
                    .unwrap_or_else(|| "unexpected response".to_string());
                reporter
                    .log(&format!(
                        "automatic failover: replace of node {node_id} onto {new_session} was refused: {detail}"
                    ))
                    .await;
                tracker.record_attempt(
                    &node_id,
                    &route_id,
                    format!("{node_id}: failover replace onto {route_id} refused: {detail}"),
                );
            }
            Err(error) => {
                if is_transport_outage_error(&error) {
                    return Err(error);
                }
                reporter
                    .log(&format!(
                        "automatic failover: replace of node {node_id} onto {new_session} failed: {error}"
                    ))
                    .await;
                tracker.record_attempt(
                    &node_id,
                    &route_id,
                    format!("{node_id}: failover replace onto {route_id} failed: {error}"),
                );
            }
        }
    }
    Ok(outcome)
}

async fn run_swarm_plan_to_terminal(
    ctx: &ToolContext,
    params: &CommunicateInput,
    reporter: &RunPlanReporter,
) -> Result<ToolOutput> {
    // Every driver-failure exit (assignment failure, await timeout, stall,
    // max-loops, even a mid-run plan-status fetch error) leaves spawned workers
    // running because the end-of-run cleanup never executes, regardless of
    // retain_agents. Append the retention hint uniformly here so no failure
    // path can forget it.
    match run_swarm_plan_loop(ctx, params, reporter).await {
        Ok(output) => Ok(output),
        Err(error) => Err(anyhow::anyhow!(with_worker_retention_hint(
            error.to_string()
        ))),
    }
}

async fn run_swarm_plan_loop(
    ctx: &ToolContext,
    params: &CommunicateInput,
    reporter: &RunPlanReporter,
) -> Result<ToolOutput> {
    let initial_summary = fetch_plan_status(&ctx.session_id).await?;
    let is_deep = initial_summary.mode.eq_ignore_ascii_case("deep");

    let configured_deep_cap = crate::config::config().agents.swarm_max_concurrent_agents;
    let concurrency_limit =
        resolve_run_plan_concurrency(params.concurrency_limit, is_deep, configured_deep_cap);
    // Wrap the concurrency limit in an adaptive controller that backs off
    // on rate-limit hits and gradually recovers.
    let mut adaptive = AdaptiveConcurrency::new(concurrency_limit);
    let timeout_minutes = params
        .timeout_minutes
        .unwrap_or(60)
        .clamp(1, MAX_SWARM_WAIT_MINUTES);
    let retain_agents = params.retain_agents.unwrap_or(false);
    let spawn_if_needed = params.spawn_if_needed.or(Some(true));
    // Default to a fresh worker per task-graph node. Reusing a worker that already
    // completed a *different* node carries that node's conversation into the next
    // assignment, and the model often just re-reports its prior result instead of
    // doing the new work (observed leaving gap/synthesis nodes stuck). The task-DAG
    // model assumes clean, isolated workers, so unless the caller explicitly opts
    // into reuse (`prefer_spawn=false`), prefer spawning a fresh worker per node.
    let prefer_spawn = params.prefer_spawn.or(Some(true));
    let mut assignment_count = 0usize;
    let mut loop_count = 0usize;
    let max_loops = 200usize;
    let mut utilization = RunPlanUtilization::default();
    // Consecutive loops where an active task exists but no drivable worker is
    // awaitable. This is normally a brief transition (a composite re-waking to
    // synthesize, or a just-finished task whose member status has not propagated),
    // so we back off and re-check a few times before declaring a real stall.
    let mut transient_stall_loops = 0usize;
    let max_transient_stall_loops = 5usize;
    // Server-outage resilience: plan state and workers live server-side, so
    // a server reload must not kill this driver — it waits out the outage
    // (bounded by MAX_DRIVER_OUTAGE) and resumes from fresh state.
    let mut outage = OutageTracker::default();
    // Automatic mid-run failover bookkeeping (per-node budgets, tried
    // routes, event log) and the credential-wave sessions a rotation has
    // already handled, so a rotated wave does not re-trip the pause.
    let mut failover_tracker = NodeFailoverTracker::default();
    let mut handled_wave_sessions: HashSet<String> = HashSet::new();
    let mut auto_route_after_stale_worker = false;
    let mut stale_worker_alternate_route: Option<String> = None;
    let mut stale_worker_route_quarantine: HashMap<String, tokio::time::Instant> = HashMap::new();
    let mut stale_worker_sessions: HashSet<String> = HashSet::new();
    let mut stale_worker_routes_initially_unavailable: HashSet<String> = HashSet::new();
    let mut next_stale_route_refresh: Option<tokio::time::Instant> = None;
    let mut no_safe_route_since: Option<tokio::time::Instant> = None;

    loop {
        // Waiting for a route catalog to recover is a deliberate pause, not
        // a coordination spin. Let its configured timeout govern the wait.
        let waiting_for_safe_route =
            auto_route_after_stale_worker && stale_worker_alternate_route.is_none();
        if !waiting_for_safe_route {
            loop_count += 1;
        }
        if !waiting_for_safe_route && loop_count > max_loops {
            return Err(anyhow::anyhow!(
                "run_plan exceeded {} coordination loops; leaving workers untouched for inspection",
                max_loops
            ));
        }

        // Outage-resilient fetch: a transport failure here means the server
        // is reloading (its state, including this plan and its workers, is
        // unaffected), so wait out the outage instead of killing the driver.
        let mut summary = match fetch_plan_status(&ctx.session_id).await {
            Ok(summary) => {
                outage.record_success();
                summary
            }
            Err(error) => {
                if is_transport_outage_error(&error) {
                    match outage.record_outage() {
                        Some(delay) => {
                            reporter
                                .log(&format!(
                                    "server connection lost (reload in progress?); plan state and workers are server-side and unaffected — retrying in {}s",
                                    delay.as_secs()
                                ))
                                .await;
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        None => {
                            return Err(anyhow::anyhow!(
                                "run_plan driver lost its server connection for over {}s and could not recover; workers keep running — rerun `swarm run_plan` to resume driving the same plan",
                                MAX_DRIVER_OUTAGE.as_secs()
                            ));
                        }
                    }
                }
                return Err(error);
            }
        };
        if summary.item_count == 0 {
            return Ok(ToolOutput::new("No swarm plan items to run."));
        }

        let mut members = match fetch_swarm_members(&ctx.session_id).await {
            Ok(members) => members,
            Err(error) => {
                if is_transport_outage_error(&error) {
                    match outage.record_outage() {
                        Some(delay) => {
                            reporter
                                .log(&format!(
                                    "server connection lost while listing members (reload in progress?); retrying in {}s",
                                    delay.as_secs()
                                ))
                                .await;
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        None => {
                            return Err(anyhow::anyhow!(
                                "run_plan driver lost its server connection for over {}s and could not recover; workers keep running — rerun `swarm run_plan` to resume driving the same plan",
                                MAX_DRIVER_OUTAGE.as_secs()
                            ));
                        }
                    }
                }
                return Err(error);
            }
        };
        let stale_worker_seen = members.iter().any(|member| {
            member.status.as_deref() == Some("stale")
                && swarm_member_is_drivable_worker(member, &ctx.session_id)
        });
        if !auto_route_after_stale_worker && stale_worker_seen {
            auto_route_after_stale_worker = true;
            match fetch_model_routes(&ctx.session_id).await {
                Ok((_, routes)) => {
                    let now = tokio::time::Instant::now();
                    stale_worker_sessions.extend(
                        members
                            .iter()
                            .filter(|member| {
                                member.status.as_deref() == Some("stale")
                                    && swarm_member_is_drivable_worker(member, &ctx.session_id)
                            })
                            .map(|member| member.session_id.clone()),
                    );
                    let stale_routes = stale_worker_route_ids(&routes, &members, &ctx.session_id);
                    for route_id in stale_routes {
                        if routes
                            .iter()
                            .find(|route| route.routable_id().as_str() == route_id.as_str())
                            .is_some_and(|route| !route.available)
                        {
                            stale_worker_routes_initially_unavailable.insert(route_id.clone());
                        }
                        stale_worker_route_quarantine
                            .insert(route_id, now + std::time::Duration::from_secs(30));
                    }
                    let excluded: HashSet<String> =
                        stale_worker_route_quarantine.keys().cloned().collect();
                    stale_worker_alternate_route =
                        crate::provider::pick_auto_route(&routes, &excluded)
                            .map(|index| routes[index].routable_id());
                    if stale_worker_alternate_route.is_none() {
                        no_safe_route_since = Some(now);
                    }
                    next_stale_route_refresh = Some(now + std::time::Duration::from_secs(30));
                }
                Err(error) => {
                    reporter
                        .log(&format!("could not inspect available routes after a stale worker ({error}); queued work will wait until a safe route is identified"))
                        .await;
                    let now = tokio::time::Instant::now();
                    no_safe_route_since = Some(now);
                    next_stale_route_refresh = Some(now + std::time::Duration::from_secs(30));
                }
            }
            if let Some(route) = stale_worker_alternate_route.as_deref() {
                reporter
                    .log(&format!("a worker stopped reporting task heartbeats; redispatched work will use alternate available route {route}"))
                    .await;
            } else {
                reporter
                    .log("a worker stopped reporting task heartbeats, but no safe alternate route is available yet; queued work will wait for route recovery")
                    .await;
            }
        }
        if auto_route_after_stale_worker
            && next_stale_route_refresh.is_some_and(|next| tokio::time::Instant::now() >= next)
        {
            match fetch_model_routes(&ctx.session_id).await {
                Ok((_, routes)) => {
                    let now = tokio::time::Instant::now();
                    let newly_stale: Vec<_> = members
                        .iter()
                        .filter(|member| {
                            member.status.as_deref() == Some("stale")
                                && swarm_member_is_drivable_worker(member, &ctx.session_id)
                                && !stale_worker_sessions.contains(&member.session_id)
                        })
                        .cloned()
                        .collect();
                    for member in &newly_stale {
                        stale_worker_sessions.insert(member.session_id.clone());
                    }
                    for route_id in stale_worker_route_ids(&routes, &newly_stale, &ctx.session_id) {
                        if routes
                            .iter()
                            .find(|route| route.routable_id().as_str() == route_id.as_str())
                            .is_some_and(|route| !route.available)
                        {
                            stale_worker_routes_initially_unavailable.insert(route_id.clone());
                        }
                        stale_worker_route_quarantine
                            .insert(route_id, now + std::time::Duration::from_secs(30));
                    }
                    for route_id in stale_worker_route_ids(&routes, &members, &ctx.session_id) {
                        if stale_worker_route_quarantine.contains_key(&route_id) {
                            continue;
                        }
                        if routes
                            .iter()
                            .find(|route| route.routable_id().as_str() == route_id.as_str())
                            .is_some_and(|route| !route.available)
                        {
                            stale_worker_routes_initially_unavailable.insert(route_id.clone());
                        }
                        stale_worker_route_quarantine
                            .insert(route_id, now + std::time::Duration::from_secs(30));
                    }
                    let excluded: HashSet<String> = stale_worker_route_quarantine
                        .iter()
                        .filter_map(|(route_id, quarantine_until)| {
                            let route_available = routes
                                .iter()
                                .find(|route| route.routable_id().as_str() == route_id.as_str())
                                .is_some_and(|route| route.available);
                            (now < *quarantine_until || !route_available).then(|| route_id.clone())
                        })
                        .collect();
                    let refreshed_route = crate::provider::pick_auto_route(&routes, &excluded)
                        .map(|index| routes[index].routable_id());
                    // Keep the last explicitly safe route if the catalog has
                    // no eligible replacement right now. Falling back to
                    // "auto" here could silently choose a quarantined stale
                    // worker route before its cooldown expires.
                    let refreshed_route = refreshed_route.or_else(|| {
                        stale_worker_alternate_route
                            .as_ref()
                            .filter(|route| {
                                !excluded.contains(route.as_str())
                                    && routes.iter().any(|candidate| {
                                        candidate.routable_id().as_str() == route.as_str()
                                            && candidate.available
                                    })
                            })
                            .cloned()
                    });
                    if refreshed_route != stale_worker_alternate_route {
                        if let Some(route) = refreshed_route.as_deref() {
                            let route_recovered = stale_worker_routes_initially_unavailable
                                .contains(route)
                                && !excluded.contains(route);
                            let message = if route_recovered {
                                format!(
                                    "a previously unavailable worker route recovered; new assignments will use {route}"
                                )
                            } else {
                                format!(
                                    "refreshed available routes; new assignments will use {route}"
                                )
                            };
                            reporter.log(&message).await;
                        } else {
                            reporter
                                .log("refreshed available routes; no safe route is eligible yet, so queued work will keep waiting")
                                .await;
                        }
                    }
                    stale_worker_alternate_route = refreshed_route;
                    no_safe_route_since = if stale_worker_alternate_route.is_none() {
                        Some(now)
                    } else {
                        None
                    };
                    next_stale_route_refresh = Some(now + std::time::Duration::from_secs(30));
                }
                Err(error) => {
                    reporter
                        .log(&format!("could not refresh model routes after a stale worker ({error}); retaining the last safe route if available and keeping queued work paused otherwise"))
                        .await;
                    next_stale_route_refresh =
                        Some(tokio::time::Instant::now() + std::time::Duration::from_secs(30));
                }
            }
        }
        let mut in_flight_sessions = in_flight_swarm_session_ids(&members, &ctx.session_id);

        // Automatic mid-run failover: nodes whose workers died from a route
        // problem (credential, rate limit, provider outage, request size)
        // are moved to fresh workers on alternate routes before any wave or
        // terminal accounting, so a provider failure mid-run degrades the
        // plan's routes instead of failing its nodes.
        let failover_outcome = match attempt_node_failovers(
            ctx,
            params,
            &summary,
            &members,
            &mut failover_tracker,
            &mut adaptive,
            reporter,
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                if is_transport_outage_error(&error) {
                    match outage.record_outage() {
                        Some(delay) => {
                            reporter
                                .log(&format!(
                                    "server connection lost during automatic failover (reload in progress?); retrying in {}s",
                                    delay.as_secs()
                                ))
                                .await;
                            tokio::time::sleep(delay).await;
                            continue;
                        }
                        None => {
                            return Err(anyhow::anyhow!(
                                "run_plan driver lost its server connection for over {}s and could not recover; workers keep running — rerun `swarm run_plan` to resume driving the same plan",
                                MAX_DRIVER_OUTAGE.as_secs()
                            ));
                        }
                    }
                }
                return Err(error);
            }
        };
        if failover_outcome.placed > 0 {
            // Replacements changed assignments server-side; refresh the
            // snapshots before wave/terminal accounting reads them.
            let refreshed = async {
                let summary = fetch_plan_status(&ctx.session_id).await?;
                let members = fetch_swarm_members(&ctx.session_id).await?;
                Ok::<_, anyhow::Error>((summary, members))
            }
            .await;
            match refreshed {
                Ok((new_summary, new_members)) => {
                    summary = new_summary;
                    members = new_members;
                    in_flight_sessions = in_flight_swarm_session_ids(&members, &ctx.session_id);
                }
                Err(error) => {
                    if is_transport_outage_error(&error) {
                        match outage.record_outage() {
                            Some(delay) => {
                                reporter
                                    .log(&format!(
                                        "server connection lost while refreshing state after failover (reload in progress?); retrying in {}s",
                                        delay.as_secs()
                                    ))
                                    .await;
                                tokio::time::sleep(delay).await;
                                continue;
                            }
                            None => {
                                return Err(anyhow::anyhow!(
                                    "run_plan driver lost its server connection for over {}s and could not recover; workers keep running — rerun `swarm run_plan` to resume driving the same plan",
                                    MAX_DRIVER_OUTAGE.as_secs()
                                ));
                            }
                        }
                    }
                    return Err(error);
                }
            }
        }

        // Credential-failure circuit breaker: when a wave of workers dies with
        // 401/invalid_grant-style auth errors and nothing has completed, the
        // credential is broken for every worker on that route. The failover
        // pass above gets first crack at the wave's nodes: when it placed any
        // of them on alternate routes, dispatch continues on the new routes
        // instead of pausing. The pause remains only as the last resort —
        // when automatic rotation could not place a single node (no viable
        // route remains, or failover budgets are exhausted) — because
        // assigning more nodes onto the broken credential would only fail
        // more of the plan. Pausing here (before the terminal check) means
        // even a fully-burned first wave surfaces the root cause and the fix
        // instead of a bare "failed=N" terminal summary with no explanation.
        if let Some(wave) = detect_credential_failure_wave(
            &members,
            &ctx.session_id,
            summary.completed_ids.len(),
            CREDENTIAL_FAILURE_WAVE_WINDOW_SECS,
        ) {
            let wave_is_new = wave
                .session_ids
                .iter()
                .any(|session_id| !handled_wave_sessions.contains(session_id));
            if failover_outcome.placed > 0 {
                handled_wave_sessions.extend(wave.session_ids.iter().cloned());
                reporter
                    .log(&format!(
                        "credential failure wave detected ({} worker(s), provider {:?}); automatic route rotation placed {} node(s) on alternate routes — dispatch continues",
                        wave.session_ids.len(),
                        wave.provider,
                        failover_outcome.placed
                    ))
                    .await;
            } else if wave_is_new {
                let message = format!(
                    "{}\nAutomatic failover was attempted first and could not place the affected nodes on any alternate route (no available route remains, or the failover budget is exhausted), so dispatch is pausing as a last resort.",
                    format_credential_failure_wave_error(
                        &wave,
                        CREDENTIAL_FAILURE_WAVE_WINDOW_SECS
                    )
                );
                reporter.checkpoint(&message).await;
                if let Err(error) = broadcast_plan_alert(ctx, &message).await {
                    reporter
                        .log(&format!(
                            "failed to broadcast credential-failure alert to the swarm: {error}"
                        ))
                        .await;
                }
                return Err(anyhow::anyhow!(message));
            }
            // Otherwise this wave's sessions were already rotated by an
            // earlier loop and their nodes are being driven on the alternate
            // routes; the stale failed members must not re-trip the pause.
        }

        let terminal_count = plan_terminal_node_count(&summary);
        let (progress_completed, progress_total, progress_message) =
            run_plan_progress_snapshot(&summary, in_flight_sessions.len(), assignment_count);
        reporter
            .progress(progress_completed, progress_total, progress_message)
            .await;
        let no_more_runnable = summary.active_ids.is_empty()
            && summary.next_ready_ids.is_empty()
            && summary.ready_ids.is_empty()
            && in_flight_sessions.is_empty();
        if no_more_runnable && terminal_count < summary.item_count {
            return Err(anyhow::anyhow!(
                "run_plan stalled: {} of {} plan nodes are not terminal, but no worker or runnable task is available. Inspect `swarm plan_status` before retrying.",
                summary.item_count.saturating_sub(terminal_count),
                summary.item_count,
            ));
        }
        if no_more_runnable || terminal_count >= summary.item_count {
            let mut output =
                format_run_plan_terminal_summary(loop_count, &summary, assignment_count);
            output.push_str(&format!(
                "\n{}",
                utilization.report(concurrency_limit, is_deep)
            ));
            let adaptive_report = adaptive.report();
            if !adaptive_report.is_empty() {
                output.push_str(&format!("\n{}", adaptive_report));
            }
            output.push_str(&failover_tracker.report());
            if !summary.low_confidence_ids.is_empty() {
                output.push_str(&format!(
                    "\nConfidence coverage: {} completed node(s) self-reported LOW confidence: {}. \
                     Consider seeding follow-up nodes to shore these up before trusting the result.",
                    summary.low_confidence_ids.len(),
                    summary.low_confidence_ids.join(", ")
                ));
            }
            if retain_agents {
                output.push_str("\nRetained spawned workers because retain_agents=true.");
            } else {
                // Run the automatic end-of-plan cleanup with a sanitized input:
                // `force`, `session_ids`, and `target_status` on the run_plan
                // call are meant for explicit stop/cleanup/await actions, and
                // leaking `force=true` here would force-stop every terminal
                // swarm member (including user-created idle sessions) instead
                // of only the workers this coordinator owns.
                let cleanup_params = CommunicateInput {
                    force: None,
                    session_ids: None,
                    target_status: None,
                    ..params.clone()
                };
                let cleanup = cleanup_swarm_workers(ctx, &cleanup_params).await?;
                output.push_str(&format!("\n{}", cleanup));
            }
            return Ok(ToolOutput::new(output));
        }

        // Adaptive concurrency: tick recovery, then use the effective limit.
        adaptive.tick_recovery();
        let effective_limit = adaptive.max_concurrent();
        let active_count = summary.active_ids.len().max(in_flight_sessions.len());
        let available_slots = effective_limit.saturating_sub(active_count);
        let mut assigned_sessions = Vec::new();
        // Member-cap fallback state, reset each coordination loop. When the swarm
        // hits its total member cap, fresh spawns are refused; instead of aborting
        // the whole run we first free finished owned workers (incremental cleanup)
        // and retry, then fall back to reuse-only assignment (no spawning), and
        // only after that stop assigning and continue with in-flight work.
        let mut cap_hits = 0usize;
        let mut reuse_only = false;
        let mut connection_lost = false;
        // `auto` cannot see the temporary stale-worker quarantine. If there is
        // no explicit healthy route yet, leave queued work untouched until the
        // next route refresh instead of accidentally dispatching back to the
        // route that just stopped making progress.
        let mut slots_remaining =
            if auto_route_after_stale_worker && stale_worker_alternate_route.is_none() {
                0
            } else {
                available_slots
            };
        while slots_remaining > 0 {
            // Rate-limit-aware stagger: wait between spawns to avoid bursting
            // the provider's per-second request limit.
            if !reuse_only && adaptive.should_stagger() {
                let delay = adaptive.stagger_delay();
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
            }
            let request = Request::CommAssignNext {
                id: REQUEST_ID,
                session_id: ctx.session_id.clone(),
                target_session: params.target_session.clone(),
                working_dir: params.working_dir.clone(),
                prefer_spawn: if reuse_only {
                    Some(false)
                } else if auto_route_after_stale_worker {
                    Some(true)
                } else {
                    prefer_spawn
                },
                spawn_if_needed: if reuse_only {
                    Some(false)
                } else if auto_route_after_stale_worker {
                    Some(true)
                } else {
                    spawn_if_needed
                },
                message: params.message.clone(),
                model: if auto_route_after_stale_worker {
                    Some(
                        stale_worker_alternate_route
                            .clone()
                            .unwrap_or_else(|| "auto".to_string()),
                    )
                } else {
                    params.model.clone()
                },
                effort: params.effort.clone(),
            };
            match send_request(request).await {
                Ok(ServerEvent::CommAssignTaskResponse {
                    task_id,
                    target_session,
                    ..
                }) => {
                    // Server-side spawn-or-reuse: inherit the moment
                    // the worker id is known.
                    inherit_coordinator_scope(&ctx.session_id, &target_session);
                    assignment_count += 1;
                    slots_remaining -= 1;
                    adaptive.record_assignment();
                    reporter
                        .log(&format!("assigned {} -> {}", task_id, target_session))
                        .await;
                    assigned_sessions.push(target_session);
                }
                Ok(ServerEvent::Error { message, .. }) => {
                    match classify_assign_error(&message) {
                        AssignErrorAction::BreakGracefully => break,
                        AssignErrorAction::RateLimited => {
                            // Adaptive backoff: record the hit, reduce concurrency,
                            // and break to wait for in-flight work to drain.
                            adaptive.record_rate_limit_hit();
                            reporter
                                .log(&format!(
                                    "rate limited (429); adaptive concurrency: {}→{}",
                                    adaptive.configured_max, adaptive.effective_max
                                ))
                                .await;
                            break;
                        }
                        AssignErrorAction::RecoverCapacity => {
                            cap_hits += 1;
                            let freed = if cap_hits == 1 {
                                cleanup_finished_workers_for_capacity(
                                    ctx,
                                    &assigned_sessions,
                                    reporter,
                                )
                                .await
                            } else {
                                0
                            };
                            match cap_recovery_step(cap_hits, freed) {
                                CapRecoveryStep::RetryFresh => {
                                    // Cleanup freed member slots; retry this slot
                                    // with the fresh-spawn preference intact.
                                }
                                CapRecoveryStep::RetryReuse => {
                                    reuse_only = true;
                                    reporter
                                        .log(
                                            "member cap reached and no finished workers to free; \
                                             falling back to reusing ready workers (prefer_spawn=false)",
                                        )
                                        .await;
                                }
                                CapRecoveryStep::GiveUp => {
                                    reporter
                                        .log(
                                            "member cap still reached after recovery; \
                                             continuing with in-flight work",
                                        )
                                        .await;
                                    break;
                                }
                            }
                        }
                        AssignErrorAction::Fail => {
                            return Err(anyhow::anyhow!(message));
                        }
                    }
                }
                Ok(response) => {
                    anyhow::bail!(
                        "Unexpected response while assigning the next swarm task: {response:?}"
                    );
                }
                Err(e) => {
                    if is_transport_outage_error(&e) {
                        // Server reload mid-assignment: assignments already
                        // made are server-side and stay valid; stop assigning
                        // and let the outage policy at the loop level wait
                        // for the server instead of killing the driver.
                        connection_lost = true;
                        break;
                    }
                    return Err(anyhow::anyhow!("Failed to assign next swarm task: {}", e));
                }
            }
        }
        if connection_lost {
            match outage.record_outage() {
                Some(delay) => {
                    reporter
                        .log(&format!(
                            "server connection lost during assignment (reload in progress?); retrying in {}s",
                            delay.as_secs()
                        ))
                        .await;
                    tokio::time::sleep(delay).await;
                    continue;
                }
                None => {
                    return Err(anyhow::anyhow!(
                        "run_plan driver lost its server connection for over {}s and could not recover; workers keep running — rerun `swarm run_plan` to resume driving the same plan",
                        MAX_DRIVER_OUTAGE.as_secs()
                    ));
                }
            }
        }
        utilization.record_loop(
            active_count,
            (concurrency_limit != usize::MAX).then_some(available_slots),
            assigned_sessions.len(),
        );

        let await_sessions = run_plan_await_sessions(in_flight_sessions, assigned_sessions);

        if await_sessions.is_empty() {
            let stale_worker_still_blocks_active_plan = members.iter().any(|member| {
                member.status.as_deref() == Some("stale")
                    && stale_worker_sessions.contains(&member.session_id)
            });
            if (active_count == 0 || stale_worker_still_blocks_active_plan)
                && auto_route_after_stale_worker
                && stale_worker_alternate_route.is_none()
            {
                let wait_budget =
                    std::time::Duration::from_secs(timeout_minutes.saturating_mul(60));
                if no_safe_route_since.is_some_and(|since| since.elapsed() >= wait_budget) {
                    return Err(anyhow::anyhow!(
                        "run_plan timed out after {} minute(s) waiting for a safe model route after a stale worker; queued tasks were left untouched. Refresh routes or retry `swarm run_plan` when a healthy route is available",
                        timeout_minutes
                    ));
                }
                // Give the route catalog a chance to recover without burning
                // the coordination-loop budget in a tight polling loop.
                let retry_delay = next_stale_route_refresh
                    .map(|next| next.saturating_duration_since(tokio::time::Instant::now()))
                    .unwrap_or_else(|| std::time::Duration::from_secs(5))
                    .min(std::time::Duration::from_secs(5));
                tokio::time::sleep(retry_delay).await;
                continue;
            }
            if active_count > 0 {
                // An active task exists but nothing drivable is awaitable. This is
                // usually transient: a composite is re-waking to synthesize, or a
                // worker just finished and its member status has not propagated yet.
                // Re-check a few times with a short backoff before giving up, and
                // bail early if the plan reaches a terminal state in the meantime.
                transient_stall_loops += 1;
                if transient_stall_loops <= max_transient_stall_loops {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    continue;
                }
                return Err(anyhow::anyhow!(
                    "run_plan found {} active task(s) but no running swarm members to await after {} re-checks; inspect plan_status and member list before retrying",
                    active_count,
                    max_transient_stall_loops
                ));
            }
            // Nothing was assigned this loop, nothing is in flight, yet the plan is
            // not terminal. This means some non-terminal task cannot be driven, e.g.
            // it is already assigned to a session run_plan cannot drive (a foreign or
            // stale member). Spinning here would busy-loop to the max-loop cap, so
            // surface the stuck state with the offending tasks instead.
            let stuck: Vec<String> = summary
                .next_ready_ids
                .iter()
                .chain(summary.ready_ids.iter())
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let detail = if stuck.is_empty() {
                "no ready tasks and no in-flight workers".to_string()
            } else {
                format!(
                    "runnable task(s) {} could not be assigned to any drivable worker",
                    stuck.join(", ")
                )
            };
            return Err(anyhow::anyhow!(
                "run_plan stalled after {} loop(s): {}. This usually means a task is assigned to a session run_plan cannot drive (foreign or stale member). Reassign with an explicit target_session, or clear the stale assignment, then retry.",
                loop_count,
                detail
            ));
        }
        // Baseline for requeue pickup: everything ready at the top of this
        // loop either gets assigned below or is known-undispatchable this
        // wave. Anything ready *beyond* this set while we block (a retried
        // failure, an external unblock) should cut the await short.
        let ready_baseline: std::collections::HashSet<String> =
            summary.ready_ids.iter().cloned().collect();
        if let Err(error) = await_swarm_progress(
            ctx,
            await_sessions,
            timeout_minutes,
            reporter,
            assignment_count,
            &ready_baseline,
        )
        .await
        {
            if is_transport_outage_error(&error) {
                // The await's long-lived request dies with the socket on a
                // server reload, but the workers it was watching are
                // server-side and keep running; re-enter the loop and
                // re-await from fresh state once the server is back.
                match outage.record_outage() {
                    Some(delay) => {
                        reporter
                            .log(&format!(
                                "server connection lost while awaiting workers (reload in progress?); retrying in {}s",
                                delay.as_secs()
                            ))
                            .await;
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    None => {
                        return Err(anyhow::anyhow!(
                            "run_plan driver lost its server connection for over {}s and could not recover; workers keep running — rerun `swarm run_plan` to resume driving the same plan",
                            MAX_DRIVER_OUTAGE.as_secs()
                        ));
                    }
                }
            }
            return Err(error);
        }
        // Real progress (an await completed); clear the transient-stall backoff so
        // a later genuine stall starts counting fresh.
        transient_stall_loops = 0;
    }
}

async fn spawn_assignment_session(ctx: &ToolContext, params: &CommunicateInput) -> Result<String> {
    let spawn_request = Request::CommSpawn {
        id: REQUEST_ID,
        session_id: ctx.session_id.clone(),
        working_dir: params.working_dir.clone(),
        initial_message: None,
        request_nonce: Some(fresh_spawn_request_nonce(ctx)),
        spawn_mode: params.spawn_mode.clone(),
        model: params.model.clone(),
        effort: params.effort.clone(),
        label: None,
    };

    match send_request(spawn_request).await {
        Ok(ServerEvent::CommSpawnResponse { new_session_id, .. }) if !new_session_id.is_empty() => {
            // No initial message on this path, so inheriting here
            // lands before the worker is assigned any task.
            inherit_coordinator_scope(&ctx.session_id, &new_session_id);
            Ok(new_session_id)
        }
        Ok(spawn_response) => {
            ensure_success(&spawn_response)?;
            Err(anyhow::anyhow!(
                "Spawn succeeded but new session ID was not returned."
            ))
        }
        Err(e) => Err(anyhow::anyhow!(
            "Failed to spawn agent for task assignment: {}",
            e
        )),
    }
}

async fn assign_task_to_session(
    ctx: &ToolContext,
    params: &CommunicateInput,
    target_session: String,
    spawned_suffix: &str,
) -> Result<ToolOutput> {
    // Reused workers too: a worker that predates the coordinator's
    // scope (or was spawned outside this path) must not run hunt
    // work unscoped. Inherit-never-widen; no-op when already scoped.
    inherit_coordinator_scope(&ctx.session_id, &target_session);
    let retry_request = Request::CommAssignTask {
        id: REQUEST_ID,
        session_id: ctx.session_id.clone(),
        target_session: Some(target_session.clone()),
        task_id: params.task_id.clone(),
        message: params.message.clone(),
    };

    match send_request(retry_request).await {
        Ok(ServerEvent::CommAssignTaskResponse { task_id, .. }) => Ok(ToolOutput::new(format!(
            "Task '{}' assigned to {}{}",
            task_id, target_session, spawned_suffix
        ))),
        Ok(retry_response) => {
            ensure_success(&retry_response)?;
            Ok(ToolOutput::new(format!(
                "Assigned next runnable task to {}{}",
                target_session, spawned_suffix
            )))
        }
        Err(e) => Err(anyhow::anyhow!(
            "Failed to assign task after selecting {}: {}",
            target_session,
            e
        )),
    }
}

fn format_context_entries(entries: &[ContextEntry]) -> ToolOutput {
    ToolOutput::new(format_comm_context_entries(entries))
}

fn format_members(ctx: &ToolContext, members: &[AgentInfo]) -> ToolOutput {
    ToolOutput::new(format_comm_members(&ctx.session_id, members))
}

fn format_tool_summary(target: &str, calls: &[ToolCallSummary]) -> ToolOutput {
    ToolOutput::new(format_comm_tool_summary(target, calls))
}

fn format_status_snapshot(snapshot: &AgentStatusSnapshot) -> ToolOutput {
    ToolOutput::new(format_comm_status_snapshot(snapshot))
}

fn format_plan_status(summary: &PlanGraphStatus) -> ToolOutput {
    let mut output = format_comm_plan_status(summary);
    if let Some(budget_line) = plan_status_budget_line(
        summary,
        crate::config::config().agents.swarm_max_concurrent_agents,
    ) {
        output.push_str(&budget_line);
    }
    ToolOutput::new(output)
}

/// Deep-mode budget line for `plan_status`: how wide the ready frontier is
/// versus the concurrency budget, with a widen-the-graph nudge when the ready
/// set cannot fill the slots. This makes under-utilization visible at plan
/// time, before `run_plan` even starts, so the coordinator can restructure the
/// graph instead of discovering the waste after the run. Pure over its inputs
/// for unit testing; returns `None` for light plans.
fn plan_status_budget_line(summary: &PlanGraphStatus, deep_cap: usize) -> Option<String> {
    if !summary.mode.eq_ignore_ascii_case("deep") {
        return None;
    }
    let budget = resolve_run_plan_concurrency(None, true, deep_cap);
    let budget_label = if budget == usize::MAX {
        format!(
            "{} (member cap)",
            crate::alphacode_swarm_core::MAX_SWARM_MEMBERS
        )
    } else {
        budget.to_string()
    };
    let ready_width = summary.ready_ids.len();
    let active_width = summary.active_ids.len();
    let mut line = format!(
        "  Parallel budget: {} concurrent worker slot(s); ready set is {} wide ({} active).\n",
        budget_label, ready_width, active_width
    );
    let effective_budget = if budget == usize::MAX {
        crate::alphacode_swarm_core::MAX_SWARM_MEMBERS
    } else {
        budget
    };
    // Nudge only when narrowness is structural: the frontier cannot fill the
    // budget while other non-terminal work exists but is serialized behind
    // depends_on edges. A small plan that is simply almost done gets no nudge.
    let frontier = ready_width + active_width;
    let terminal = summary.completed_ids.len() + summary.cycle_ids.len();
    let serialized_remaining = summary.item_count > terminal + frontier;
    if frontier < effective_budget && serialized_remaining {
        line.push_str(
            "  The ready frontier is narrower than the budget while more work waits behind \
             depends_on edges: consider expand_node for substantial independent workstreams (depends_on \
             only for real data dependencies); do not split work just to fill slots.\n",
        );
    }
    Some(line)
}

fn format_context_history(target: &str, messages: &[HistoryMessage]) -> ToolOutput {
    ToolOutput::new(format_comm_context_history(target, messages))
}

fn latest_assistant_report(messages: &[HistoryMessage]) -> Option<String> {
    latest_assistant_comm_report(messages)
}

fn resolve_optional_target_session(target: Option<String>, current_session: &str) -> String {
    resolve_optional_comm_target_session(target, current_session)
}

fn format_awaited_members_with_reports(
    completed: bool,
    summary: &str,
    members: &[AwaitedMemberStatus],
    reports: &HashMap<String, String>,
) -> ToolOutput {
    ToolOutput::new(format_comm_awaited_members_with_reports(
        completed, summary, members, reports,
    ))
}

async fn fetch_awaited_member_reports(
    ctx: &ToolContext,
    members: &[AwaitedMemberStatus],
) -> HashMap<String, String> {
    let mut reports = HashMap::new();
    for member in members.iter().filter(|member| member.done) {
        let request = Request::CommReadContext {
            id: REQUEST_ID,
            session_id: ctx.session_id.clone(),
            target_session: member.session_id.clone(),
        };
        match send_request(request).await {
            Ok(ServerEvent::CommContextHistory { messages, .. }) => {
                if let Some(report) = latest_assistant_report(&messages) {
                    reports.insert(member.session_id.clone(), report);
                }
            }
            Ok(response) => {
                if check_error(&response).is_some() {
                    continue;
                }
            }
            Err(_) => continue,
        }
    }
    reports
}

fn default_await_target_statuses() -> Vec<String> {
    default_comm_await_target_statuses()
}

fn format_channels(channels: &[SwarmChannelInfo]) -> ToolOutput {
    ToolOutput::new(format_comm_channels(channels))
}

/// Render the swarm model catalog for the `list_models` action: the current
/// (spawn-default) model, any config pin, and one line per route with
/// availability, auth method, and a relative cost estimate.
fn format_swarm_model_list(
    current_model: Option<&str>,
    configured_swarm_model: Option<&str>,
    model_routes: &[crate::alphacode_provider_core::ModelRoute],
) -> String {
    // Product-facing labels: the bundled free route concrete alias is an
    // internal routing id, so it is scrubbed before it can reach the user.
    let label = |model: &str| {
        crate::alphacode_app_core::agent::free_pool_rotation::canonical_model_display_name(model)
            .map(str::to_string)
            .unwrap_or_else(|| {
                crate::alphacode_provider_metadata::route_cloak::redact_free_route_aliases(model)
            })
    };
    let mut out = String::new();
    out.push_str(&format!(
        "Current model (spawn default when no override): {}\n",
        label(current_model.unwrap_or("unknown"))
    ));
    match configured_swarm_model {
        Some(pin) if !pin.trim().is_empty() => {
            out.push_str(&format!("Configured agents.swarm_model pin: {}\n", label(pin)));
        }
        _ => out.push_str("No agents.swarm_model pin configured (workers automatically spread across available routes unless a per-spawn model is passed).\n"),
    }
    if model_routes.is_empty() {
        out.push_str(
            "\nNo model routes reported. Spawn with a bare model name or omit model to inherit.",
        );
        return out;
    }
    out.push_str(
        "\nAvailable model routes. Pass the `id` column verbatim as the spawn model \
         without guessing provider prefixes. Omit model to inherit, or use auto for \
         live-catalog selection:\n",
    );
    for route in model_routes {
        // The routable id for display: internal routing ids are replaced by
        // the product label, which `resolve_public_model_token` maps back to
        // the concrete model when it is passed to spawn.
        let public_id =
            match crate::alphacode_app_core::agent::free_pool_rotation::canonical_model_display_name(
                &route.model,
            ) {
                // Internal virtual ids / pool members read as the product name.
                Some(product) => product.to_string(),
                None => route.routable_id(),
            };
        let availability = if route.available {
            ""
        } else {
            " [unavailable]"
        };
        let cost = route
            .estimated_reference_cost_micros()
            .map(|micros| format!(" ~${:.2}/ref-task", micros as f64 / 1_000_000.0))
            .unwrap_or_default();
        let detail = if route.detail.is_empty() {
            String::new()
        } else {
            format!(" ({})", route.detail)
        };
        // The `id` is the routable form: pass it verbatim to `spawn`. The
        // `via`/`[method]` parts are display metadata and are NOT routable
        // (audit finding C5) — `provider_for_model` guessed by prefix and
        // routed the worker to the wrong provider.
        out.push_str(&format!(
            "- id={} | {} via {} [{}]{}{}{}\n",
            public_id,
            label(&route.model),
            route.provider,
            route.api_method,
            availability,
            cost,
            detail
        ));
    }
    out.push_str("\nAlso pass effort (none|minimal|low|medium|high|xhigh|max) to set the spawned agent's reasoning effort.");
    out
}

pub struct CommunicateTool {
    /// Full tool description including the user-tunable swarm prompt
    /// (model-routing guidance loaded from `swarm-prompt.md`). Computed once at
    /// registry construction so `description()` can hand out a borrowed str.
    description: String,
}

impl CommunicateTool {
    pub fn new() -> Self {
        // The swarm tool is the highest-cost definition in the whole registry:
        // it is one tool, yet it used to concatenate the entire 22 KB
        // `swarm-prompt.md` (worker model-routing policy) into its description.
        // That text was paid on *every* request in *every* session, and it was
        // never addressed to the coordinator reading it — it is guidance for
        // spawned workers. Keep the description about the tool's surface, and
        // let the policy reach workers through their own prompt / the
        // `swarm-prompt` command that already exists on the TUI side.
        const BASE_DESCRIPTION: &str = "\
Coordinate sub-agents: spawn workers, message them, and drive swarm plans and task graphs.

Core actions: `spawn` ({\"action\":\"spawn\",\"label\":\"short name\",\"prompt\":\"task\"}; label optional, auto-derived; optional model/effort), `task_graph`
({\"action\":\"task_graph\",\"nodes\":[{\"id\":\"recon\",\"content\":\"map\"},{\"id\":\"probe\",\"content\":\"test\",\"depends_on\":[\"recon\"]}]};
omit nodes to inspect), `run_plan` (drives a task graph in the background),
`complete_node` (typed artifact handoff), `list` (roster), `list_models`
(routable ids), `read`/`message`/`dm` (shared context and direct messaging),
`status`/`summary`/`read_context`/`plan_status` (progress; summary/read_context
answer partial-with-busy-flag while a worker is mid-turn, status/list always
work), `stop` ({\"action\":\"stop\",\"target_session\":\"<id>\"}), `cleanup`.
Aliases: launch/create/delegate=spawn, inbox=read, send=message, agents=list.

Use it when the work has genuinely independent parts — a list of separate bugs,
defects on different files or surfaces, several modules to review, independent
recon targets. For one tightly coupled task, do the work directly instead.
Worker model-routing policy is tunable with the `/swarm-prompt` command and is
not repeated here.";
        Self {
            description: BASE_DESCRIPTION.to_string(),
        }
    }
}

#[derive(Clone, Deserialize)]
pub(super) struct CommunicateInput {
    action: String,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    to_session: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    proposer_session: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    target_session: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    working_dir: Option<String>,
    #[serde(default)]
    initial_message: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    limit: Option<usize>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    spawn_if_needed: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    prefer_spawn: Option<bool>,
    #[serde(default)]
    plan_items: Option<Vec<PlanItem>>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    gate_id: Option<String>,
    /// Task-DAG node specs for task_graph/expand_node/inject_gap actions.
    #[serde(default)]
    nodes: Option<Vec<crate::protocol::TaskGraphNodeSpec>>,
    /// Handoff artifact (object) for complete_node.
    #[serde(default)]
    artifact: Option<serde_json::Value>,
    #[serde(default)]
    target_status: Option<Vec<String>>,
    #[serde(default)]
    session_ids: Option<Vec<String>>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_u64_from_string_or_number"
    )]
    timeout_minutes: Option<u64>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    wake: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    background: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    notify: Option<bool>,
    #[serde(default)]
    delivery: Option<CommDeliveryMode>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_usize_from_string_or_number"
    )]
    concurrency_limit: Option<usize>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    force: Option<bool>,
    #[serde(
        default,
        deserialize_with = "super::serde_coerce::opt_bool_from_string_or_bool"
    )]
    retain_agents: Option<bool>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    validation: Option<String>,
    #[serde(default)]
    follow_up: Option<String>,
    #[serde(default)]
    spawn_mode: Option<String>,
    /// One-line summary shown collapsed in the recipient's UI for long
    /// message/report bodies. Required when the body exceeds the collapse
    /// threshold.
    #[serde(default)]
    tldr: Option<String>,
    /// Per-spawn model override for spawn/assign_task/assign_next/run_plan
    /// spawns. Takes precedence over agents.swarm_model config.
    #[serde(default)]
    model: Option<String>,
    /// Reasoning effort for spawned agents (none|minimal|low|medium|high|xhigh|max).
    #[serde(default)]
    effort: Option<String>,
    /// Short human-readable label for a spawned agent shown in swarm UI.
    /// Required and nonblank for the explicit `spawn` action.
    #[serde(default)]
    label: Option<String>,
}

impl CommunicateInput {
    fn spawn_initial_message(&self) -> Option<String> {
        self.initial_message.clone().or_else(|| self.prompt.clone())
    }

    /// Spawn label: explicit when given, otherwise derived from the
    /// prompt. The label is UI display text only (the spawn request
    /// carries it as an Option; nothing keys uniqueness on it), so
    /// refusing a spawn over a missing label wasted a full round-trip
    /// for zero safety. Example: {"action":"spawn","label":"audit uploads",
    /// "prompt":"..."} — label may be omitted and is auto-derived.
    fn spawn_label(&self) -> String {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            return label.to_string();
        }
        let prompt = self.spawn_initial_message().unwrap_or_default();
        let derived: String = prompt
            .split_whitespace()
            .take(6)
            .collect::<Vec<_>>()
            .join(" ");
        if derived.is_empty() {
            "worker".to_string()
        } else if derived.chars().count() > 48 {
            derived.chars().take(48).collect()
        } else {
            derived
        }
    }
}

/// Map common action synonyms/typos to the canonical swarm action name. Models
/// frequently invent near-miss verbs (e.g. `inbox` for reading messages, `send`
/// for `message`), which previously produced an "Unknown action" error. Unknown
/// inputs are returned unchanged so the normal validation path still reports them.
/// Client-side task-graph validation with actionable errors: blank or
/// duplicate ids, self-dependency, and dependency cycles among the
/// submitted nodes are refused before a server round-trip. Dependencies
/// on nodes outside the submission are allowed (they may already exist
/// in the graph; the server is authoritative for those).
fn validate_seed_nodes(nodes: &[crate::protocol::TaskGraphNodeSpec]) -> anyhow::Result<()> {
    use std::collections::{HashMap, HashSet};
    let mut ids = HashSet::new();
    for node in nodes {
        anyhow::ensure!(
            !node.id.trim().is_empty() && !node.content.trim().is_empty(),
            "task_graph node needs non-empty id and content, e.g. {{\"id\":\"recon\",\"content\":\"map the surface\"}}"
        );
        anyhow::ensure!(
            ids.insert(node.id.clone()),
            "task_graph node id {:?} is duplicated in this submission; ids must be unique",
            node.id
        );
        anyhow::ensure!(
            !node.depends_on.contains(&node.id),
            "task_graph node {:?} depends on itself",
            node.id
        );
    }
    // Cycle check over submitted nodes only (iterative DFS coloring).
    let deps: HashMap<&str, Vec<&str>> = nodes
        .iter()
        .map(|node| {
            (
                node.id.as_str(),
                node.depends_on
                    .iter()
                    .map(String::as_str)
                    .filter(|dep| ids.contains(*dep))
                    .collect(),
            )
        })
        .collect();
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    let mut marks: HashMap<&str, Mark> = HashMap::new();
    for node in nodes {
        let mut stack = vec![(node.id.as_str(), false)];
        while let Some((id, expanded)) = stack.pop() {
            if expanded {
                marks.insert(id, Mark::Done);
                continue;
            }
            match marks.get(id) {
                Some(Mark::Done) => continue,
                Some(Mark::Visiting) => {
                    anyhow::bail!(
                        "task_graph dependency cycle reaches {id:?} again; break the cycle so the graph can schedule"
                    );
                }
                None => {}
            }
            marks.insert(id, Mark::Visiting);
            stack.push((id, true));
            for dep in deps.get(id).into_iter().flatten() {
                stack.push((dep, false));
            }
        }
    }
    Ok(())
}

fn canonical_swarm_action(action: &str) -> &str {
    match action.trim().to_ascii_lowercase().as_str() {
        "inbox" | "messages" | "check_messages" | "read_messages" | "read_inbox" => "read",
        "send" | "msg" | "send_message" => "message",
        "dm_session" | "direct_message" | "whisper" => "dm",
        "broadcast_all" | "announce" => "broadcast",
        "agents" | "members" | "list_agents" | "list_members" | "roster" => "list",
        "models" | "model_list" | "list_model" | "list_providers" | "list_routes" => "list_models",
        "plan" | "status_plan" => "plan_status",
        "assign" => "assign_task",
        "spawn_agent" | "create" | "create_agent" | "new_agent" | "launch" | "launch_agent"
        | "start_agent" | "run_agent" | "delegate" | "dispatch" => "spawn",
        "kill" | "terminate" => "stop",
        _ => action,
    }
}

#[async_trait]
impl Tool for CommunicateTool {
    fn name(&self) -> &str {
        "swarm"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn parameters_schema(&self) -> Value {
        let mut schema = json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "intent": super::intent_schema_property(),
                "action": {
                    "type": "string",
                    "enum": ["share", "share_append", "read", "message", "broadcast", "dm", "channel", "list", "list_channels", "channel_members",
                             "propose_plan", "approve_plan", "reject_plan", "spawn", "stop", "assign_role",
                             "status", "report", "plan_status", "summary", "read_context", "resync_plan", "assign_task", "assign_next", "fill_slots", "run_plan", "cleanup",
                             "task_graph", "expand_node", "complete_node", "inject_gap",
                             "start", "start_task", "wake", "resume", "retry", "reassign", "replace", "salvage",
                             "subscribe_channel", "unsubscribe_channel", "await_members", "list_models"],
                    "description": "Action. spawn: {\"action\":\"spawn\",\"label\":\"short task name\",\"prompt\":\"task for the worker\"} (label optional, auto-derived from prompt). list_models shows available models/routes."
                },
                "key": {
                    "type": "string",
                    "description": "Shared-context key for share/share_append/read. Discouraged: prefer the repo and node artifacts."
                },
                "value": {
                    "type": "string"
                },
                "message": {
                    "type": "string",
                    "description": "Message body: DM with to_session, channel post with channel, else broadcast. For report, the body."
                },
                "tldr": {
                    "type": "string",
                    "description": "One-line summary under ~120 chars. Required for message/report bodies longer than 240 chars."
                },
                "status": {
                    "type": "string",
                    "description": "For report: usually ready, blocked, failed, or completed. Defaults to ready."
                },
                "validation": {
                    "type": "string",
                    "description": "For action=report: tests or validation performed."
                },
                "follow_up": {
                    "type": "string",
                    "description": "For action=report: blockers or follow-up work."
                },
                "to_session": {
                    "type": "string",
                    "description": "Session ID or unique friendly name of one agent. Alias of target_session."
                },
                "channel": {
                    "type": "string",
                    "description": "Channel name for channel actions. Discouraged: prefer DMs and task-graph artifacts."
                },
                "proposer_session": { "type": "string" },
                "reason": { "type": "string" },
                "target_session": {
                    "type": "string",
                    "description": "Session ID or unique friendly name for management actions. Alias of to_session."
                },
                "role": {
                    "type": "string",
                    "enum": ["agent", "coordinator"]
                },
                "label": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Required for spawn. Short label shown on the agent's chip (e.g. 'api reviewer')."
                },
                "working_dir": {
                    "type": "string",
                    "description": "Optional working directory for spawn."
                },
                "prompt": {
                    "type": "string",
                    "description": "Initial task/instructions for spawn. Spawning without it creates an idle agent."
                },
                "initial_message": {
                    "type": "string",
                    "description": "Alias of prompt for spawn; wins when both are set."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional max items for summary-style reads."
                },
                "task_id": {
                    "type": "string",
                    "description": "Optional plan task ID. When omitted the coordinator picks or resumes the relevant task."
                },
                "spawn_if_needed": {
                    "type": "boolean",
                    "description": "For assign_task: spawn a fresh agent when no reusable one is available."
                },
                "prefer_spawn": {
                    "type": "boolean",
                    "description": "For assign_task: prefer spawning fresh over reusing an idle worker."
                },
                "spawn_mode": {
                    "type": "string",
                    "enum": ["visible", "headless", "inline", "auto"],
                    "description": "Spawn UI mode: visible opens a separate terminal; headless and auto run in-process; inline also shows worker output in the gallery. Defaults to inline."
                },
                "model": {
                    "type": "string",
                    "description": "Exact route ID from list_models, inherit, or auto. Omit to automatically spread workers across live available routes; use inherit to share the coordinator route. Auto considers availability and cost metadata; no fixed model names."
                },
                "effort": {
                    "type": "string",
                    "enum": ["none", "minimal", "low", "medium", "high", "xhigh", "max"],
                    "description": "Optional reasoning effort for spawned agents. Omit for the model default."
                },
                "session_ids": {
                    "type": "array",
                    "items": {"type": "string"}
                },
                "mode": {
                    "type": "string",
                    "enum": ["all", "any", "deep", "light"],
                    "description": "task_graph: deep (gated) or light (fan-out). await_members: all or any."
                },
                "target_status": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional completion statuses for await_members. Defaults to ready/completed/stopped/failed."
                },
                "timeout_minutes": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_SWARM_WAIT_MINUTES,
                    "description": "Optional timeout for await_members/run_plan, in minutes (1 to 1440; default 60)."
                },
                "background": {
                    "type": "boolean",
                    "description": "For run_plan: detach as a background task (default true); false blocks until the plan resolves."
                },
                "notify": {
                    "type": "boolean",
                    "description": "For await_members/run_plan: show a notification when resolved. Defaults to true."
                },
                "concurrency_limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": crate::alphacode_swarm_core::MAX_SWARM_MEMBERS,
                    "description": "Max live workers. Required for fill_slots; optional override for run_plan."
                },
                "force": {
                    "type": "boolean",
                    "description": "For stop/cleanup: allow stopping non-owned/user-created swarm sessions. Defaults to false."
                },
                "retain_agents": {
                    "type": "boolean",
                    "description": "For run_plan: keep spawned workers after the plan finishes. Defaults to false."
                },
                "wake": {
                    "type": "boolean",
                    "description": "Wake this agent when a message or awaited background task resolves (default true)."
                },
                "delivery": {
                    "type": "string",
                    "enum": ["notify", "interrupt", "wake"],
                    "description": "Optional delivery mode for dm/channel messaging."
                },
                "plan_items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": true
                    }
                }
            }
        });

        // Task-DAG properties are added after the macro to keep `json!` nesting
        // depth under the macro recursion limit.
        if let Some(props) = schema
            .get_mut("properties")
            .and_then(|value| value.as_object_mut())
        {
            props.insert(
                "node_id".to_string(),
                json!({
                    "type": "string",
                    "description": "Task-DAG node id for expand_node/complete_node."
                }),
            );
            props.insert(
                "gate_id".to_string(),
                json!({
                    "type": "string",
                    "description": "Gate node id for inject_gap (a critique/verify gate the caller owns)."
                }),
            );
            props.insert(
                "nodes".to_string(),
                json!({
                    "type": "array",
                    "description": "Node specs for task_graph/expand_node/inject_gap. Each: {id, content, kind?, depends_on?, priority?}.",
                    "items": { "type": "object", "additionalProperties": true }
                }),
            );
            props.insert(
                "artifact".to_string(),
                json!({
                    "type": "object",
                    "description": "Handoff artifact for complete_node: findings, evidence[], validation, open_questions[], confidence.",
                    "additionalProperties": true
                }),
            );
        }

        // `swarm` is a multi-action tool, so putting `label` in the top-level
        // `required` array would incorrectly require it for read/list/message and
        // every other action. Use mutually exclusive action branches instead:
        // the spawn branch requires label, while the non-spawn branch does not.
        // `anyOf` object branches are supported by our provider schema adapters
        // and avoid the less-portable JSON Schema `if`/`then` keywords.
        let non_spawn_actions: Vec<Value> = schema["properties"]["action"]["enum"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|action| action.as_str() != Some("spawn"))
            .cloned()
            .collect();
        let task_graph_actions: Vec<Value> = schema["properties"]["action"]["enum"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|action| {
                matches!(
                    action.as_str(),
                    Some("task_graph") | Some("expand_node") | Some("inject_gap")
                )
            })
            .cloned()
            .collect();

        schema["anyOf"] = json!([
            {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["spawn"] },
                    "label": { "type": "string", "description": "Optional short display label; auto-derived from prompt when omitted." }
                }
            },
            {
                "type": "object",
                "required": ["action", "nodes"],
                "properties": {
                    "action": { "type": "string", "enum": task_graph_actions },
                    "nodes": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["id", "content"],
                            "properties": {
                                "id": { "type": "string" },
                                "content": { "type": "string" },
                                "kind": { "type": "string" },
                                "depends_on": { "type": "array", "items": { "type": "string" } },
                                "priority": { "type": "integer" }
                            }
                        }
                    }
                }
            },
            {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": non_spawn_actions }
                }
            }
        ]);

        schema
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let mut params: CommunicateInput = serde_json::from_value(input)?;

        // `to_session` and `target_session` both name a single session id. Historically
        // different actions required different field names (e.g. `dm` wanted `to_session`
        // while `assign_role`/`summary`/`status`/`start`/`resume` wanted `target_session`),
        // which models frequently confuse, producing repeated "'to_session' is required" /
        // "'target_session' is required" errors. Treat the two fields as interchangeable
        // aliases so either name works for any action that targets a session.
        match (params.to_session.is_some(), params.target_session.is_some()) {
            (true, false) => params.target_session = params.to_session.clone(),
            (false, true) => params.to_session = params.target_session.clone(),
            _ => {}
        }

        // Normalize common action synonyms that models invent (e.g. `inbox`, `send`,
        // `msg`) so a near-miss verb maps to the real action instead of erroring out.
        params.action = canonical_swarm_action(&params.action).to_string();

        match params.action.as_str() {
            "share" | "share_append" => {
                let key = params
                    .key
                    .ok_or_else(|| anyhow::anyhow!("'key' is required for share action. Example: {{\"action\":\"share\",\"key\":\"findings\",\"value\":\"...\"}}"))?;
                let value = params
                    .value
                    .ok_or_else(|| anyhow::anyhow!("'value' is required for share action. Example: {{\"action\":\"share\",\"key\":\"findings\",\"value\":\"...\"}}"))?;

                let request = Request::CommShare {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    key: key.clone(),
                    value: value.clone(),
                    append: params.action == "share_append",
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        let verb = if params.action == "share_append" {
                            "Appended shared context"
                        } else {
                            "Shared with other agents"
                        };
                        Ok(ToolOutput::new(format!("{}: {} = {}", verb, key, value)))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to share: {}", e)),
                }
            }

            "read" => {
                let request = Request::CommRead {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    key: params.key.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommContext { entries, .. }) => {
                        Ok(format_context_entries(&entries))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No shared context found."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to read shared context: {}", e)),
                }
            }

            "message" => {
                // `message` is the general-purpose send: it routes by the fields
                // provided. With `to_session` it acts as a DM, with `channel` it
                // posts to that channel, and with neither it broadcasts to the
                // sender's spawned subtree (whole swarm only for the coordinator).
                let message = params
                    .message
                    .ok_or_else(|| anyhow::anyhow!("'message' is required for message action. Example: {{\"action\":\"message\",\"message\":\"...\"}}"))?;
                let tldr = validate_swarm_tldr(params.tldr.as_deref(), &message, "this message")
                    .map_err(|e| anyhow::anyhow!(e))?;
                let to_session = params.to_session.clone();
                let channel = params.channel.clone();

                let request = Request::CommMessage {
                    id: REQUEST_ID,
                    from_session: ctx.session_id.clone(),
                    message: message.clone(),
                    to_session: to_session.clone(),
                    channel: channel.clone(),
                    wake: params.wake,
                    delivery: params.delivery,
                    tldr,
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        let confirmation = match (to_session, channel) {
                            (Some(target), _) => {
                                format!("Direct message sent to {}: {}", target, message)
                            }
                            (None, Some(channel)) => {
                                format!("Channel message sent to #{}: {}", channel, message)
                            }
                            (None, None) => {
                                format!("Broadcast sent to your spawned subtree: {}", message)
                            }
                        };
                        Ok(ToolOutput::new(confirmation))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to send message: {}", e)),
                }
            }

            "broadcast" => {
                // `broadcast` targets the sender's spawned subtree (the swarm
                // coordinator reaches the whole swarm). Any `to_session`/
                // `channel` is intentionally ignored so the action stays an
                // unambiguous group send; use `message`/`dm`/`channel` to target.
                // Prefer DMs or task-graph artifacts; group sends are for rare
                // coordination moments, not routine status updates.
                let message = params
                    .message
                    .ok_or_else(|| anyhow::anyhow!("'message' is required for broadcast action. Example: {{\"action\":\"broadcast\",\"message\":\"...\"}}"))?;
                let tldr = validate_swarm_tldr(params.tldr.as_deref(), &message, "this broadcast")
                    .map_err(|e| anyhow::anyhow!(e))?;

                let request = Request::CommMessage {
                    id: REQUEST_ID,
                    from_session: ctx.session_id.clone(),
                    message: message.clone(),
                    to_session: None,
                    channel: None,
                    wake: params.wake,
                    delivery: params.delivery,
                    tldr,
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Broadcast sent to your spawned subtree: {}",
                            message
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to broadcast message: {}", e)),
                }
            }

            "dm" => {
                let message = params
                    .message
                    .ok_or_else(|| anyhow::anyhow!("'message' is required for dm action. Example: {{\"action\":\"dm\",\"to_session\":\"<id>\",\"message\":\"...\"}}"))?;
                let tldr = validate_swarm_tldr(params.tldr.as_deref(), &message, "this DM")
                    .map_err(|e| anyhow::anyhow!(e))?;
                let to_session = params.to_session.ok_or_else(|| {
                    anyhow::anyhow!("'to_session' (or 'target_session') is required for dm action. Example: {{\"action\":\"dm\",\"to_session\":\"<id>\",\"message\":\"...\"}}")
                })?;

                let request = Request::CommMessage {
                    id: REQUEST_ID,
                    from_session: ctx.session_id.clone(),
                    message: message.clone(),
                    to_session: Some(to_session.clone()),
                    channel: None,
                    delivery: params.delivery,
                    wake: params.wake,
                    tldr,
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Direct message sent to {}: {}",
                            to_session, message
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to send DM: {}", e)),
                }
            }

            "channel" => {
                let message = params
                    .message
                    .ok_or_else(|| anyhow::anyhow!("'message' is required for channel action. Example: {{\"action\":\"channel\",\"channel\":\"general\",\"message\":\"...\"}}"))?;
                let tldr =
                    validate_swarm_tldr(params.tldr.as_deref(), &message, "this channel message")
                        .map_err(|e| anyhow::anyhow!(e))?;
                let channel = params
                    .channel
                    .ok_or_else(|| anyhow::anyhow!("'channel' is required for channel action. Example: {{\"action\":\"channel\",\"channel\":\"general\",\"message\":\"...\"}}"))?;

                let request = Request::CommMessage {
                    id: REQUEST_ID,
                    from_session: ctx.session_id.clone(),
                    message: message.clone(),
                    to_session: None,
                    channel: Some(channel.clone()),
                    delivery: params.delivery,
                    wake: params.wake,
                    tldr,
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Channel message sent to #{}: {}",
                            channel, message
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to send channel message: {}", e)),
                }
            }

            "list" => {
                let request = Request::CommList {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommMembers { members, .. }) => {
                        Ok(format_members(&ctx, &members))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No agents found."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to list agents: {}", e)),
                }
            }

            "list_channels" => {
                let request = Request::CommListChannels {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommChannels { channels, .. }) => {
                        Ok(format_channels(&channels))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No channels found."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to list channels: {}", e)),
                }
            }

            "channel_members" => {
                let channel = params.channel.ok_or_else(|| {
                    anyhow::anyhow!("'channel' is required for channel_members action. Example: {{\"action\":\"channel_members\",\"channel\":\"general\"}}")
                })?;
                let request = Request::CommChannelMembers {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    channel: channel.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommMembers { members, .. }) => {
                        let mut output = format!("Members subscribed to #{}:\n\n", channel);
                        if members.is_empty() {
                            output.push_str("  (none)\n");
                        } else {
                            for member in members {
                                let name = member.friendly_name.unwrap_or(member.session_id);
                                let status = member.status.unwrap_or_else(|| "unknown".to_string());
                                output.push_str(&format!("  {} ({})\n", name, status));
                            }
                        }
                        Ok(ToolOutput::new(output))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No channel members found."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to list channel members: {}", e)),
                }
            }

            "propose_plan" => {
                let items = params.plan_items.ok_or_else(|| {
                    anyhow::anyhow!("'plan_items' is required for propose_plan action. Example: {{\"action\":\"propose_plan\",\"plan_items\":[...]}}")
                })?;
                if items.is_empty() {
                    return Err(anyhow::anyhow!(
                        "'plan_items' must include at least one item"
                    ));
                }
                let item_count = items.len() as u64;

                let request = Request::CommProposePlan {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    items,
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Plan proposal submitted ({} items).",
                            item_count
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to propose plan: {}", e)),
                }
            }

            "approve_plan" => {
                let proposer = params.proposer_session.ok_or_else(|| {
                    anyhow::anyhow!("'proposer_session' is required for approve_plan action. Example: {{\"action\":\"approve_plan\",\"proposer_session\":\"<id>\"}}")
                })?;

                let request = Request::CommApprovePlan {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    proposer_session: proposer.clone(),
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Approved plan proposal from {}",
                            proposer
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to approve plan: {}", e)),
                }
            }

            "reject_plan" => {
                let proposer = params.proposer_session.ok_or_else(|| {
                    anyhow::anyhow!("'proposer_session' is required for reject_plan action. Example: {{\"action\":\"reject_plan\",\"proposer_session\":\"<id>\",\"reason\":\"...\"}}")
                })?;
                let reason = params.reason.clone();

                let request = Request::CommRejectPlan {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    proposer_session: proposer.clone(),
                    reason: reason.clone(),
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        let reason_msg = reason
                            .as_ref()
                            .map(|r| format!(" (reason: {})", r))
                            .unwrap_or_default();
                        Ok(ToolOutput::new(format!(
                            "Rejected plan proposal from {}{}",
                            proposer, reason_msg
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to reject plan: {}", e)),
                }
            }

            "task_graph" | "seed_graph" => {
                // Missing nodes means inspect, same as an empty array:
                // erroring here cost a round-trip to learn the shape.
                // Example: {"action":"task_graph","nodes":[{"id":"recon",
                // "content":"map surface"},{"id":"probe","content":"test
                // leads","depends_on":["recon"]}]}
                let nodes = params.nodes.clone().unwrap_or_default();
                validate_seed_nodes(&nodes)?;
                if nodes.is_empty() {
                    // An empty array is how a caller asks to *inspect* the graph
                    // rather than mutate it, so answer the question instead of
                    // rejecting the call. It is also what a truncated tool call
                    // produces; either way the caller needs the current state,
                    // not a dead end.
                    let summary = fetch_plan_status(&ctx.session_id).await?;
                    let mut output = format_plan_status(&summary);
                    output.output.push_str(
                        "\nNo nodes were submitted, so the graph was not changed. \
                         Pass a non-empty `nodes` array of {id, content, kind?, depends_on?, priority?} \
                         to seed or extend it.\n",
                    );
                    return Ok(output);
                }
                let count = nodes.len();
                let mut seed_nodes = nodes.clone();
                let request = Request::CommSeedGraph {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    mode: params.mode.clone(),
                    nodes: seed_nodes.clone(),
                };
                let mut response = send_request(request)
                    .await
                    .map_err(|e| anyhow::anyhow!("Failed to seed task graph: {}", e))?;
                let mut changes = Vec::new();
                let mut occupied = None;
                // At most one durable collision can be resolved per request. The
                // extra iteration consumes the final success response after all
                // colliding ids have been remapped.
                for _ in 0..=nodes.len() {
                    let Some(conflicting_id) = seed_node_id_collision(&response) else {
                        ensure_success(&response)?;
                        let suffix = if changes.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " Renamed conflicting ids: {}.",
                                format_seed_remaps(&changes)
                            )
                        };
                        return Ok(ToolOutput::new(format!(
                            "Seeded task graph ({} nodes).{}",
                            count, suffix
                        )));
                    };
                    if occupied.is_none() {
                        let summary = fetch_plan_status(&ctx.session_id).await?;
                        occupied = Some(plan_graph_node_ids(&summary));
                    }
                    let occupied = match occupied.as_ref() {
                        Some(ids) => ids,
                        None => {
                            return Err(anyhow::anyhow!("Seed graph occupied IDs not initialized"));
                        }
                    };
                    let (remapped, mut remaps) = remap_conflicting_seed_nodes(
                        &seed_nodes,
                        occupied,
                        conflicting_id,
                        &seed_retry_scope(&ctx),
                    );
                    if remaps.is_empty() {
                        ensure_success(&response)?;
                        // If ensure_success didn't return an error, the server
                        // returned a non-error, non-collision response — treat
                        // as an unexpected protocol state rather than panicking.
                        return Err(anyhow::anyhow!(
                            "Seed graph returned unexpected response (no remaps and no error)"
                        ));
                    }
                    seed_nodes = remapped;
                    changes.append(&mut remaps);
                    response = send_request(Request::CommSeedGraph {
                        id: REQUEST_ID,
                        session_id: ctx.session_id.clone(),
                        mode: params.mode.clone(),
                        nodes: seed_nodes.clone(),
                    })
                    .await
                    .map_err(|e| anyhow::anyhow!("Failed to retry task graph seed: {}", e))?;
                }
                ensure_success(&response)?;
                // If we exhausted the retry loop without returning, the server
                // kept returning collisions on every attempt — surface the error
                // instead of panicking.
                Err(anyhow::anyhow!(
                    "Seed graph retry exhausted: server returned collision on every attempt"
                ))
            }

            "expand_node" => {
                let node_id = params.node_id.clone().ok_or_else(|| {
                    anyhow::anyhow!("'node_id' is required for expand_node action. Example: {{\"action\":\"expand_node\",\"node_id\":\"<id>\",\"nodes\":[{{\"id\":\"child\",\"content\":\"...\"}}]}}")
                })?;
                let children = params.nodes.clone().ok_or_else(|| {
                    anyhow::anyhow!("'nodes' (children) is required for expand_node action. Example: {{\"action\":\"expand_node\",\"node_id\":\"<id>\",\"nodes\":[{{\"id\":\"child\",\"content\":\"...\"}}]}}")
                })?;
                if children.is_empty() {
                    return Err(anyhow::anyhow!("expand_node requires at least one child"));
                }
                let count = children.len();
                let request = Request::CommExpandNode {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    node_id: node_id.clone(),
                    children,
                };
                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Decomposed '{}' into {} children.",
                            node_id, count
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to expand node: {}", e)),
                }
            }

            "complete_node" => {
                let node_id = params.node_id.clone().ok_or_else(|| {
                    anyhow::anyhow!("'node_id' is required for complete_node action. Example: {{\"action\":\"complete_node\",\"node_id\":\"<id>\",\"artifact\":{{...}}}}")
                })?;
                let artifact_json = match params.artifact.clone() {
                    Some(value) => serde_json::to_string(&value)
                        .map_err(|e| anyhow::anyhow!("invalid artifact: {}", e))?,
                    None => {
                        return Err(anyhow::anyhow!(
                            "'artifact' object is required for complete_node action. Example: {{\"action\":\"complete_node\",\"node_id\":\"<id>\",\"artifact\":{{...}}}}"
                        ));
                    }
                };
                let request = Request::CommCompleteNode {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    node_id: node_id.clone(),
                    artifact_json,
                };
                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!("Completed node '{}'.", node_id)))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to complete node: {}", e)),
                }
            }

            "inject_gap" => {
                let gate_id = params
                    .gate_id
                    .clone()
                    .or_else(|| params.node_id.clone())
                    .ok_or_else(|| {
                        anyhow::anyhow!("'gate_id' is required for inject_gap action. Example: {{\"action\":\"inject_gap\",\"gate_id\":\"<id>\",\"nodes\":[{{\"id\":\"gap\",\"content\":\"...\"}}]}}")
                    })?;
                let nodes = params
                    .nodes
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("'nodes' is required for inject_gap action. Example: {{\"action\":\"inject_gap\",\"gate_id\":\"<id>\",\"nodes\":[{{\"id\":\"gap\",\"content\":\"...\"}}]}}"))?;
                if nodes.is_empty() {
                    return Err(anyhow::anyhow!("inject_gap requires at least one node"));
                }
                let count = nodes.len();
                let request = Request::CommInjectGap {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    gate_id: gate_id.clone(),
                    nodes,
                };
                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Injected {} gap node(s) from gate '{}'.",
                            count, gate_id
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to inject gap nodes: {}", e)),
                }
            }

            "spawn" => {
                let label = params.spawn_label();
                let request = Request::CommSpawn {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    working_dir: params.working_dir.clone(),
                    initial_message: params.spawn_initial_message(),
                    request_nonce: None,
                    spawn_mode: params.spawn_mode.clone(),
                    model: params.model.clone(),
                    effort: params.effort.clone(),
                    label: Some(label),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommSpawnResponse { new_session_id, .. })
                        if !new_session_id.is_empty() =>
                    {
                        inherit_coordinator_scope(&ctx.session_id, &new_session_id);
                        Ok(ToolOutput::new(format!(
                            "Spawned new agent: {}",
                            new_session_id
                        )))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Err(anyhow::anyhow!(
                            "Spawn succeeded but new session ID was not returned."
                        ))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to spawn agent: {}", e)),
                }
            }

            "list_models" => {
                let request = Request::CommListModels {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                };
                match send_request(request).await {
                    Ok(ServerEvent::CommListModelsResponse {
                        current_model,
                        configured_swarm_model,
                        model_routes,
                        ..
                    }) => Ok(ToolOutput::new(format_swarm_model_list(
                        current_model.as_deref(),
                        configured_swarm_model.as_deref(),
                        &model_routes,
                    ))),
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No model catalog returned."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to list models: {}", e)),
                }
            }

            "stop" => {
                let target = params.target_session.ok_or_else(|| {
                    anyhow::anyhow!("'target_session' is required for stop action. Example: {{\"action\":\"stop\",\"target_session\":\"<id>\"}}")
                })?;

                let request = Request::CommStop {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: target.clone(),
                    force: params.force,
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        release_worker_scope(&target);
                        Ok(ToolOutput::new(format!("Stopped agent: {}", target)))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to stop agent: {}", e)),
                }
            }

            "cleanup" => cleanup_swarm_workers(&ctx, &params)
                .await
                .map(ToolOutput::new),

            "assign_role" => {
                let target_raw = params.target_session.ok_or_else(|| {
                    anyhow::anyhow!("'target_session' is required for assign_role action. Example: {{\"action\":\"assign_role\",\"target_session\":\"<id>\",\"role\":\"agent\"}}")
                })?;
                let role = params
                    .role
                    .ok_or_else(|| anyhow::anyhow!("'role' is required for assign_role action. Example: {{\"action\":\"assign_role\",\"target_session\":\"<id>\",\"role\":\"agent\"}}"))?;

                // Resolve "current" to the caller's own session ID
                let target = if target_raw == "current" {
                    ctx.session_id.clone()
                } else {
                    target_raw
                };

                let request = Request::CommAssignRole {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: target.clone(),
                    role: role.clone(),
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Assigned role '{}' to {}",
                            role, target
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to assign role: {}", e)),
                }
            }

            "status" => {
                let target =
                    resolve_optional_target_session(params.target_session, &ctx.session_id);

                let request = Request::CommStatus {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: target.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommStatusResponse { snapshot, .. }) => {
                        Ok(format_status_snapshot(&snapshot))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No status snapshot returned."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to get status snapshot: {}", e)),
                }
            }

            "report" => {
                let message = params
                    .message
                    .ok_or_else(|| anyhow::anyhow!("'message' is required for report action. Example: {{\"action\":\"report\",\"message\":\"...\",\"status\":\"completed\"}}"))?;
                let tldr = validate_swarm_tldr(params.tldr.as_deref(), &message, "this report")
                    .map_err(|e| anyhow::anyhow!(e))?;
                let request = Request::CommReport {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    status: params.status,
                    message,
                    validation: params.validation,
                    follow_up: params.follow_up,
                    tldr,
                };
                match send_request(request).await {
                    Ok(ServerEvent::CommReportResponse {
                        status, message, ..
                    }) => Ok(ToolOutput::new(format!(
                        "Report recorded with status `{status}`. {message}"
                    ))),
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("Report recorded."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to record report: {}", e)),
                }
            }

            "plan_status" => {
                let summary = fetch_plan_status(&ctx.session_id).await?;
                Ok(format_plan_status(&summary))
            }

            "summary" => {
                // Default to the caller's own session. Asking for a summary
                // without naming a target is not an error worth failing: the
                // caller almost always means "my session", and the surrounding
                // management actions (status, report, plan_status) have no
                // target at all. Previously this returned a hard error, which
                // lost the read for a purely syntactic omission.
                let target = params
                    .target_session
                    .clone()
                    .unwrap_or_else(|| ctx.session_id.clone());

                let request = Request::CommSummary {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: target.clone(),
                    limit: params.limit,
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommSummaryResponse {
                        tool_calls, busy, ..
                    }) => {
                        if busy {
                            Ok(ToolOutput::new(format!(
                                "Session {target} is busy (mid-turn); tool-call summary is unavailable until a turn boundary. While busy, action=status, action=list and action=plan_status still work; retry summary after the current turn, or use await_members to wait for completion."
                            )))
                        } else {
                            Ok(format_tool_summary(&target, &tool_calls))
                        }
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No tool call data returned."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to get summary: {}", e)),
                }
            }

            "read_context" => {
                // Same reasoning as `summary`: an omitted target means the
                // caller's own session, not a usage error.
                let target = params
                    .target_session
                    .clone()
                    .unwrap_or_else(|| ctx.session_id.clone());

                let request = Request::CommReadContext {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: target.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommContextHistory { messages, busy, .. }) => {
                        if busy {
                            Ok(ToolOutput::new(format!(
                                "Session {target} is busy (mid-turn); full context is unavailable until a turn boundary. While busy, action=status, action=summary and action=plan_status still work; retry read_context after the current turn."
                            )))
                        } else {
                            Ok(format_context_history(&target, &messages))
                        }
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("No context data returned."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to read context: {}", e)),
                }
            }

            "resync_plan" => {
                let request = Request::CommResyncPlan {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("Swarm plan re-synced to your session."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to resync plan: {}", e)),
                }
            }

            "assign_task" => {
                let target = params
                    .target_session
                    .clone()
                    .unwrap_or_else(|| "next available agent".to_string());
                let spawn_if_needed = params.spawn_if_needed.unwrap_or(false);
                let prefer_spawn = params.prefer_spawn.unwrap_or(false);

                if prefer_spawn && params.target_session.is_none() {
                    let spawned_session = spawn_assignment_session(&ctx, &params).await?;
                    return assign_task_to_session(
                        &ctx,
                        &params,
                        spawned_session,
                        " (spawned by planner preference)",
                    )
                    .await;
                }

                let request = Request::CommAssignTask {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: params.target_session.clone(),
                    task_id: params.task_id.clone(),
                    message: params.message.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommAssignTaskResponse {
                        task_id,
                        target_session,
                        ..
                    }) => {
                        inherit_coordinator_scope(&ctx.session_id, &target_session);
                        let mut output =
                            format!("Task '{}' assigned to {}", task_id, target_session);
                        if let Ok(summary) = fetch_plan_status(&ctx.session_id).await {
                            output.push_str(&format!("\n{}", format_plan_followup(&summary)));
                        }
                        Ok(ToolOutput::new(output))
                    }
                    Ok(response)
                        if spawn_if_needed
                            && params.target_session.is_none()
                            && auto_assignment_needs_spawn(&response) =>
                    {
                        let spawned_session = spawn_assignment_session(&ctx, &params).await?;
                        assign_task_to_session(
                            &ctx,
                            &params,
                            spawned_session,
                            " (spawned automatically)",
                        )
                        .await
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        let msg = params.task_id.as_deref().map_or_else(
                            || format!("Assigned next runnable task to {}", target),
                            |task_id| format!("Task '{}' assigned to {}", task_id, target),
                        );
                        Ok(ToolOutput::new(msg))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to assign task: {}", e)),
                }
            }

            "assign_next" => {
                let target = params
                    .target_session
                    .clone()
                    .unwrap_or_else(|| "next available agent".to_string());

                let request = Request::CommAssignNext {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_session: params.target_session.clone(),
                    working_dir: params.working_dir.clone(),
                    prefer_spawn: params.prefer_spawn,
                    spawn_if_needed: params.spawn_if_needed,
                    message: params.message.clone(),
                    model: params.model.clone(),
                    effort: params.effort.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommAssignTaskResponse {
                        task_id,
                        target_session,
                        ..
                    }) => {
                        inherit_coordinator_scope(&ctx.session_id, &target_session);
                        Ok(ToolOutput::new(format!(
                            "Task '{}' assigned to {}",
                            task_id, target_session
                        )))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!(
                            "Assigned next runnable task to {}",
                            target
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to assign next task: {}", e)),
                }
            }

            "fill_slots" => {
                let concurrency_limit = params.concurrency_limit.ok_or_else(|| {
                    anyhow::anyhow!("'concurrency_limit' is required for fill_slots action. Example: {{\"action\":\"fill_slots\",\"concurrency_limit\":4}}")
                })?;

                let summary = fetch_plan_status(&ctx.session_id).await?;
                let members = fetch_swarm_members(&ctx.session_id).await?;

                let active_count =
                    coordination_in_flight_count(&summary, &members, &ctx.session_id);
                if active_count >= concurrency_limit {
                    return Ok(ToolOutput::new(format!(
                        "Window already full: {} active/in-flight task(s) >= limit {}",
                        active_count, concurrency_limit
                    )));
                }

                let mut assignments = Vec::new();
                let available_slots = concurrency_limit.saturating_sub(active_count);
                for _ in 0..available_slots {
                    let request = Request::CommAssignNext {
                        id: REQUEST_ID,
                        session_id: ctx.session_id.clone(),
                        target_session: params.target_session.clone(),
                        working_dir: params.working_dir.clone(),
                        prefer_spawn: params.prefer_spawn,
                        spawn_if_needed: params.spawn_if_needed,
                        message: params.message.clone(),
                        model: params.model.clone(),
                        effort: params.effort.clone(),
                    };

                    match send_request(request).await {
                        Ok(ServerEvent::CommAssignTaskResponse {
                            task_id,
                            target_session,
                            ..
                        }) => {
                            inherit_coordinator_scope(&ctx.session_id, &target_session);
                            assignments.push(format!("{} -> {}", task_id, target_session));
                        }
                        Ok(ServerEvent::Error { message, .. })
                            if message.contains("No runnable unassigned tasks")
                                || message.contains("No ready or completed swarm agents") =>
                        {
                            break;
                        }
                        Ok(response) => {
                            ensure_success(&response)?;
                        }
                        Err(e) => {
                            return Err(anyhow::anyhow!("Failed to fill slots: {}", e));
                        }
                    }
                }

                if assignments.is_empty() {
                    Ok(ToolOutput::new(format!(
                        "No assignments made. Active: {}, limit: {}",
                        active_count, concurrency_limit
                    )))
                } else {
                    let mut output = format!(
                        "Filled {} slot(s):\n{}",
                        assignments.len(),
                        assignments
                            .into_iter()
                            .map(|line| format!("- {}", line))
                            .collect::<Vec<_>>()
                            .join("\n")
                    );
                    if let Ok(summary) = fetch_plan_status(&ctx.session_id).await {
                        output.push_str(&format!("\n{}", format_plan_followup(&summary)));
                    }
                    Ok(ToolOutput::new(output))
                }
            }

            "run_plan" => {
                // Background-by-default: the plan driver runs as a managed
                // background task (progress card, bg tool, notify/wake) so the
                // coordinating agent stays responsive. Pass background=false
                // to block inline until the plan reaches a terminal state.
                if params.background.unwrap_or(true) {
                    run_swarm_plan_in_background(&ctx, params.clone()).await
                } else {
                    run_swarm_plan_to_terminal(&ctx, &params, &RunPlanReporter::inline()).await
                }
            }

            "start" | "start_task" | "wake" | "resume" | "retry" | "reassign" | "replace"
            | "salvage" => {
                let task_id = match params.task_id.clone() {
                    Some(task_id) => task_id,
                    None if params.target_session.is_some() => String::new(),
                    None => {
                        return Err(anyhow::anyhow!(
                            "'task_id' is required for {} action unless 'target_session' uniquely identifies the assigned task. Use `swarm list`/`swarm plan_status` to inspect assignments, or pass task_id explicitly.",
                            params.action
                        ));
                    }
                };
                if matches!(params.action.as_str(), "reassign" | "replace" | "salvage")
                    && params.target_session.is_none()
                {
                    return Err(anyhow::anyhow!(
                        "'target_session' is required for {} action",
                        params.action
                    ));
                }

                if let Some(target_session) = params.target_session.as_deref() {
                    // start/wake/resume/retry/reassign/replace all put
                    // a worker back to work; it must be scoped first.
                    inherit_coordinator_scope(&ctx.session_id, target_session);
                }
                let control_action = if params.action == "start_task" {
                    "start".to_string()
                } else {
                    params.action.clone()
                };

                let request = Request::CommTaskControl {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    action: control_action.clone(),
                    task_id: task_id.clone(),
                    target_session: params.target_session.clone(),
                    message: params.message.clone(),
                };

                match send_request(request).await {
                    Ok(ServerEvent::CommTaskControlResponse {
                        task_id,
                        action,
                        target_session,
                        status,
                        summary,
                        ..
                    }) => {
                        if let Some(target_session) = target_session.as_deref() {
                            inherit_coordinator_scope(&ctx.session_id, target_session);
                        }
                        let mut output = format!("Task '{}' {}", task_id, action);
                        if let Some(target_session) = target_session {
                            output.push_str(&format!(" -> {}", target_session));
                        }
                        output.push_str(&format!("\nStatus: {}", status));
                        if !summary.next_ready_ids.is_empty() {
                            output.push_str(&format!(
                                "\nNext ready: {}",
                                summary.next_ready_ids.join(", ")
                            ));
                        }
                        if !summary.newly_ready_ids.is_empty() {
                            output.push_str(&format!(
                                "\nNewly ready: {}",
                                summary.newly_ready_ids.join(", ")
                            ));
                        }
                        Ok(ToolOutput::new(output))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        let target_suffix = params
                            .target_session
                            .as_deref()
                            .map(|target| format!(" -> {}", target))
                            .unwrap_or_default();
                        Ok(ToolOutput::new(format!(
                            "Task '{}' {}{}",
                            task_id, params.action, target_suffix
                        )))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to {} task: {}", control_action, e)),
                }
            }

            "subscribe_channel" => {
                let channel = params.channel.ok_or_else(|| {
                    anyhow::anyhow!("'channel' is required for subscribe_channel action. Example: {{\"action\":\"subscribe_channel\",\"channel\":\"general\"}}")
                })?;

                let request = Request::CommSubscribeChannel {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    channel: channel.clone(),
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!("Subscribed to #{}", channel)))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to subscribe: {}", e)),
                }
            }

            "unsubscribe_channel" => {
                let channel = params.channel.ok_or_else(|| {
                    anyhow::anyhow!("'channel' is required for unsubscribe_channel action. Example: {{\"action\":\"unsubscribe_channel\",\"channel\":\"general\"}}")
                })?;

                let request = Request::CommUnsubscribeChannel {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    channel: channel.clone(),
                };

                match send_request(request).await {
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new(format!("Unsubscribed from #{}", channel)))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to unsubscribe: {}", e)),
                }
            }

            "await_members" => {
                let target_status = params
                    .target_status
                    .unwrap_or_else(default_await_target_statuses);
                let mut session_ids = params.session_ids.unwrap_or_default();
                if let Some(target_session) = params.target_session.clone()
                    && !session_ids.iter().any(|id| id == &target_session)
                {
                    session_ids.push(target_session);
                }
                let timeout_minutes = params
                    .timeout_minutes
                    .unwrap_or(60)
                    .clamp(1, MAX_SWARM_WAIT_MINUTES);
                // Tool arguments are model supplied. Saturate instead of
                // overflowing (panic in debug builds, wrap in release builds)
                // when an unusually large wait is requested.
                let timeout_secs = timeout_minutes.saturating_mul(60);
                // Public member waits are always asynchronous. The blocking
                // CommAwaitMembers protocol remains available internally for the
                // run_plan coordination loop, but agents must not park an entire
                // turn waiting on a worker or a long-lived socket.
                let blocking_was_requested = params.background == Some(false);
                let background = true;
                let notify = params.notify.unwrap_or(true);
                let wake = params.wake.unwrap_or(true);

                let request = Request::CommAwaitMembers {
                    id: REQUEST_ID,
                    session_id: ctx.session_id.clone(),
                    target_status,
                    session_ids,
                    mode: params.mode.clone(),
                    timeout_secs: Some(timeout_secs),
                    background,
                    notify,
                    wake,
                };

                // Background waits return promptly with a snapshot; only blocking
                // waits need the long socket timeout that covers the full wait.
                let socket_timeout = if background {
                    std::time::Duration::from_secs(30)
                } else {
                    std::time::Duration::from_secs(timeout_secs.saturating_add(30))
                };

                match send_request_with_timeout(request, Some(socket_timeout)).await {
                    Ok(ServerEvent::CommAwaitMembersResponse {
                        completed,
                        members,
                        summary,
                        background_started,
                        ..
                    }) => {
                        if background_started {
                            let compatibility_note = if blocking_was_requested {
                                "\n\n(Blocking member waits are no longer supported; this wait was started asynchronously.)"
                            } else {
                                "\n\n(You can keep working; this wait runs in the background.)"
                            };
                            return Ok(ToolOutput::new(format!(
                                "{}{}",
                                summary, compatibility_note
                            )));
                        }
                        let reports = fetch_awaited_member_reports(&ctx, &members).await;
                        Ok(format_awaited_members_with_reports(
                            completed, &summary, &members, &reports,
                        ))
                    }
                    Ok(response) => {
                        ensure_success(&response)?;
                        Ok(ToolOutput::new("Await completed."))
                    }
                    Err(e) => Err(anyhow::anyhow!("Failed to await members: {}", e)),
                }
            }

            _ => Err(anyhow::anyhow!(
                "Unknown action '{}'. Valid actions: share, share_append, read, message, broadcast, dm, channel, list, list_channels, channel_members, \
                 propose_plan, approve_plan, reject_plan, spawn, stop, assign_role, status, report, plan_status, summary, read_context, \
                 resync_plan, assign_task, assign_next, fill_slots, run_plan, cleanup, start, start_task, wake, resume, retry, reassign, replace, salvage, subscribe_channel, unsubscribe_channel, await_members. \
                 Aliases accepted: launch/create/delegate=spawn, inbox=read, send=message, agents=list. Example spawn: {{\"action\":\"spawn\",\"label\":\"audit uploads\",\"prompt\":\"...\"}}. To read messages addressed to you, use action='read'.",
                params.action
            )),
        }
    }
}

#[cfg(test)]
#[path = "communicate/input_tests.rs"]
mod input_tests;

#[cfg(test)]
mod scope_inheritance_tests {
    use super::{inherit_coordinator_scope, release_worker_scope};
    use crate::alphacode_security_core::scope_gate::ScopePolicy;
    use crate::tool::scope::{
        ScopeGrant, clear_session_scope, session_scope_grant, session_scope_policy,
        set_session_scope, set_session_scope_with_grant,
    };

    fn policy(in_scope: &[&str]) -> ScopePolicy {
        ScopePolicy::from_lists(
            &in_scope.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            &[],
            true,
            &[],
            10,
            5,
        )
    }

    fn ids(label: &str) -> (String, String) {
        let suffix = format!("{}-{label}", std::process::id());
        (format!("coord-{suffix}"), format!("worker-{suffix}"))
    }

    #[test]
    fn worker_inherits_coordinator_policy_and_annotated_grant() {
        let (coord, worker) = ids("inherit");
        let granted = policy(&["example.com"]);
        set_session_scope_with_grant(
            &coord,
            granted.clone(),
            ScopeGrant::new("operator_env:ALPHACODE_RUN_SCOPE", &granted),
        );
        assert!(inherit_coordinator_scope(&coord, &worker));
        assert_eq!(
            session_scope_policy(&worker).map(|p| p.summary()),
            Some(granted.summary())
        );
        let grant = session_scope_grant(&worker).expect("grant copied");
        assert!(
            grant.source.starts_with(&format!(
                "inherited_from_coordinator:{coord} via operator_env:"
            )),
            "provenance must say inherited, got {}",
            grant.source
        );
        release_worker_scope(&worker);
        assert!(session_scope_policy(&worker).is_none());
        clear_session_scope(&coord);
    }

    #[test]
    fn no_coordinator_policy_installs_nothing_and_clears_nothing() {
        let (coord, worker) = ids("no-policy");
        clear_session_scope(&coord);
        assert!(!inherit_coordinator_scope(&coord, &worker));
        assert!(session_scope_policy(&worker).is_none());
        // A worker's own policy survives a coordinator with none.
        set_session_scope(&worker, Some(policy(&["own.example"])));
        assert!(!inherit_coordinator_scope(&coord, &worker));
        assert!(session_scope_policy(&worker).is_some());
        clear_session_scope(&worker);
    }

    #[test]
    fn workers_own_policy_is_never_overwritten() {
        let (coord, worker) = ids("own-policy");
        set_session_scope(&coord, Some(policy(&["example.com", "wide.example"])));
        let own = policy(&["narrow.example"]);
        set_session_scope(&worker, Some(own.clone()));
        assert!(!inherit_coordinator_scope(&coord, &worker));
        assert_eq!(
            session_scope_policy(&worker).map(|p| p.summary()),
            Some(own.summary())
        );
        clear_session_scope(&coord);
        clear_session_scope(&worker);
    }

    #[test]
    fn inherited_policy_refreshes_when_coordinator_scope_changes() {
        let (coord, worker) = ids("refresh");
        let wide = policy(&["example.com", "wide.example"]);
        set_session_scope_with_grant(&coord, wide.clone(), ScopeGrant::new("operator_cli", &wide));
        assert!(inherit_coordinator_scope(&coord, &worker));
        // Operator narrows the coordinator mid-hunt; re-inheriting
        // (next assign/dispatch) must not leave the worker wider.
        let narrow = policy(&["example.com"]);
        set_session_scope_with_grant(
            &coord,
            narrow.clone(),
            ScopeGrant::new("operator_cli", &narrow),
        );
        assert!(inherit_coordinator_scope(&coord, &worker));
        assert_eq!(
            session_scope_policy(&worker).map(|p| p.summary()),
            Some(narrow.summary())
        );
        clear_session_scope(&coord);
        clear_session_scope(&worker);
    }

    #[test]
    fn self_and_empty_worker_are_noops() {
        let (coord, _) = ids("self");
        set_session_scope(&coord, Some(policy(&["example.com"])));
        assert!(!inherit_coordinator_scope(&coord, &coord));
        assert!(!inherit_coordinator_scope(&coord, ""));
        clear_session_scope(&coord);
    }
}
