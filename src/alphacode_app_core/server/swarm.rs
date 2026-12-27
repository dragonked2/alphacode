//! Swarm membership, plan broadcast, salvage, and worker-run lifecycle.
//!
//! # Global swarm lock order
//!
//! Every path that must hold more than one swarm lock at once acquires them
//! in this order, and never the reverse:
//!
//! `members` -> `plans` -> `coordinators` -> `swarms_by_id`
//!
//! Snapshot-and-drop (clone the needed fields, release, then take the next
//! lock) is preferred over nesting at all; nesting is only for sections that
//! need a consistent cross-map view (e.g. plan broadcast routing). No swarm
//! lock may be held across `persist_swarm_state_for`, a broadcast helper, or
//! any other call that re-acquires swarm locks. The fair `RwLock`s make an
//! inversion a permanent stall once writers queue on both sides, so new code
//! must follow the order above even for read/read pairs.

use super::state::{MAX_EVENT_HISTORY, fanout_session_event};
use super::{SwarmEvent, SwarmEventType, SwarmMember, SwarmState, VersionedPlan};
use super::{persist_swarm_state_for, remove_persisted_swarm_state_for};
use crate::alphacode_app_core::agent::Agent;
use crate::alphacode_app_core::plan::{PlanItem, newly_ready_item_ids};
use crate::alphacode_app_core::protocol::{NotificationType, ServerEvent};
use crate::alphacode_app_core::session::Session;
use crate::alphacode_swarm_core::{
    completion_notification_message, normalize_completion_report, truncate_detail,
};
use anyhow::Result;
use futures::future::join_all;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, Notify, RwLock, broadcast, watch};

/// Cancellation token for one server-driven worker run.
///
/// Fired by `stop`/salvage before any assignment is requeued. The worker
/// checks it before dispatching its turn and again at turn end (a cancelled
/// turn must not auto-complete/fail its node or flip member status — the
/// stop/salvage path owns that state). During the turn itself, cancellation
/// rides the turn-cancel registry signal (checked by the agent loop/tool
/// dispatch) for a grace window, after which the run task is aborted.
#[derive(Clone)]
pub(super) struct WorkerRunToken {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl WorkerRunToken {
    fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(Notify::new()),
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

struct WorkerRunEntry {
    session_id: String,
    swarm_id: Option<String>,
    task_id: Option<String>,
    token: WorkerRunToken,
    abort: Option<tokio::task::AbortHandle>,
    done_rx: watch::Receiver<bool>,
    /// A stop/salvage has claimed teardown-after-exit for this run, so a
    /// second stop does not spawn a duplicate watcher or requeue early.
    teardown_claimed: bool,
}

fn worker_runs() -> &'static StdMutex<HashMap<u64, WorkerRunEntry>> {
    static RUNS: OnceLock<StdMutex<HashMap<u64, WorkerRunEntry>>> = OnceLock::new();
    RUNS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn lock_worker_runs() -> std::sync::MutexGuard<'static, HashMap<u64, WorkerRunEntry>> {
    worker_runs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// RAII registration for one spawned worker run. Moved into the run future;
/// dropping it (normal exit, abort, or panic) marks the run done and removes
/// the registry entry, which is what stop/salvage wait on before requeueing.
pub(super) struct WorkerRunGuard {
    id: u64,
    done_tx: watch::Sender<bool>,
}

impl WorkerRunGuard {
    pub(super) fn id(&self) -> u64 {
        self.id
    }
}

/// Attach a spawned run task's abort handle by registry id (the guard itself
/// moves into the future). Returns true when a stop already cancelled this
/// run before the handle landed, in which case the caller must abort
/// immediately (the token check inside the future is the backstop).
pub(super) fn attach_worker_run_abort(id: u64, abort: tokio::task::AbortHandle) -> bool {
    let mut runs = lock_worker_runs();
    match runs.get_mut(&id) {
        Some(entry) => {
            let cancelled = entry.token.is_cancelled();
            entry.abort = Some(abort);
            cancelled
        }
        // Entry already gone (run finished before attach): nothing to do.
        None => false,
    }
}

impl Drop for WorkerRunGuard {
    fn drop(&mut self) {
        let _ = self.done_tx.send(true);
        lock_worker_runs().remove(&self.id);
    }
}

fn begin_worker_run_inner(
    session_id: &str,
    swarm_id: Option<&str>,
    task_id: Option<&str>,
    claim_task: bool,
) -> Option<(WorkerRunGuard, WorkerRunToken)> {
    static NEXT_RUN_ID: AtomicU64 = AtomicU64::new(1);
    let mut runs = lock_worker_runs();
    // Idempotent dispatch claim: at most one live server run per plan node.
    // A second dispatch (duplicate assign/resume/retry racing the first)
    // loses here instead of executing the node twice.
    if claim_task
        && let (Some(swarm_id), Some(task_id)) = (swarm_id, task_id)
        && runs.values().any(|entry| {
            entry.swarm_id.as_deref() == Some(swarm_id)
                && entry.task_id.as_deref() == Some(task_id)
                && !*entry.done_rx.borrow()
        })
    {
        return None;
    }
    let id = NEXT_RUN_ID.fetch_add(1, Ordering::SeqCst);
    let token = WorkerRunToken::new();
    let (done_tx, done_rx) = watch::channel(false);
    runs.insert(
        id,
        WorkerRunEntry {
            session_id: session_id.to_string(),
            swarm_id: swarm_id.map(str::to_string),
            task_id: task_id.map(str::to_string),
            token: token.clone(),
            abort: None,
            done_rx,
            teardown_claimed: false,
        },
    );
    Some((WorkerRunGuard { id, done_tx }, token))
}

/// Register a worker run that is not tied to a plan node (spawn initial turn).
pub(super) fn begin_worker_run(session_id: &str) -> (WorkerRunGuard, WorkerRunToken) {
    // Unclaimed registration cannot conflict (claim_task=false never
    // returns None); loop instead of expect to stay panic-free.
    loop {
        if let Some(run) = begin_worker_run_inner(session_id, None, None, false) {
            return run;
        }
    }
}

/// Claim the single live dispatch slot for a plan node. `None` means another
/// run already owns the node; the caller must not dispatch again.
pub(super) fn try_begin_task_run(
    session_id: &str,
    swarm_id: &str,
    task_id: &str,
) -> Option<(WorkerRunGuard, WorkerRunToken)> {
    begin_worker_run_inner(session_id, Some(swarm_id), Some(task_id), true)
}

/// Whether any server-driven run for `session_id` is still live.
pub(super) fn worker_run_active(session_id: &str) -> bool {
    lock_worker_runs()
        .values()
        .any(|entry| entry.session_id == session_id && !*entry.done_rx.borrow())
}

/// Outcome of cancelling a session's worker runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkerCancelOutcome {
    /// No live run, or every run confirmed exit. Safe to requeue/teardown.
    Confirmed,
    /// A run is still executing after grace + abort. The caller must fence
    /// requeue/teardown until exit; `first_claim` is true for exactly one
    /// caller, which owns spawning the exit watcher.
    StillRunning { first_claim: bool },
}

/// Cancel every live worker run for `session_id` and wait for exit.
///
/// Order matters: fire the run token and the turn-cancel signals first
/// (graceful: the agent loop/tool dispatch observes them), wait `grace`,
/// then abort the run tasks and wait `grace` again. Only `Confirmed` means
/// the worker can no longer produce side effects, so only then may its
/// assignments be requeued — requeueing earlier is how a "stopped" worker
/// and its replacement end up editing the same files.
pub(super) async fn cancel_worker_runs(session_id: &str, grace: Duration) -> WorkerCancelOutcome {
    let (mut done_rxs, abort_handles, first_claim, self_running) = {
        let mut runs = lock_worker_runs();
        let current_task = tokio::task::try_id();
        let mut done_rxs = Vec::new();
        let mut abort_handles = Vec::new();
        let mut first_claim = false;
        let mut self_running = false;
        for entry in runs.values_mut() {
            if entry.session_id != session_id || *entry.done_rx.borrow() {
                continue;
            }
            entry.token.cancel();
            if !entry.teardown_claimed {
                entry.teardown_claimed = true;
                first_claim = true;
            }
            // Never wait on / abort ourselves: a worker stopping itself (or
            // salvaging its own assignment) cannot confirm its own exit.
            let is_self = entry
                .abort
                .as_ref()
                .is_some_and(|abort| Some(abort.id()) == current_task);
            if is_self {
                self_running = true;
            } else {
                done_rxs.push(entry.done_rx.clone());
                if let Some(abort) = &entry.abort {
                    abort_handles.push(abort.clone());
                }
            }
        }
        (done_rxs, abort_handles, first_claim, self_running)
    };
    for signal in crate::alphacode_app_core::turn_cancel_registry::active_turn_signals(session_id) {
        signal.fire();
    }
    if done_rxs.is_empty() {
        // Only our own run is live: it cannot confirm its own exit, so the
        // caller must fence teardown behind the exit watcher.
        return if self_running {
            WorkerCancelOutcome::StillRunning { first_claim }
        } else {
            WorkerCancelOutcome::Confirmed
        };
    }
    if wait_worker_runs_done(&mut done_rxs, grace).await {
        return WorkerCancelOutcome::Confirmed;
    }
    for abort in &abort_handles {
        abort.abort();
    }
    if wait_worker_runs_done(&mut done_rxs, grace).await {
        return WorkerCancelOutcome::Confirmed;
    }
    WorkerCancelOutcome::StillRunning { first_claim }
}

async fn wait_worker_runs_done(done_rxs: &mut [watch::Receiver<bool>], grace: Duration) -> bool {
    let wait_all = async {
        for done_rx in done_rxs.iter_mut() {
            if done_rx.wait_for(|done| *done).await.is_err() {
                // Sender dropped without sending: the guard is gone, which
                // only happens on run exit.
                continue;
            }
        }
    };
    tokio::time::timeout(grace, wait_all).await.is_ok()
}

/// Wait until `session_id` has no live worker run (exit-watcher fence).
/// Polls the registry because runs registered after the wait starts (there
/// should be none once stopping, but a racing dispatch must not slip past
/// the fence) also have to drain.
pub(super) async fn wait_worker_runs_exited(session_id: &str) {
    loop {
        let mut done_rxs: Vec<watch::Receiver<bool>> = {
            let runs = lock_worker_runs();
            runs.values()
                .filter(|entry| entry.session_id == session_id && !*entry.done_rx.borrow())
                .map(|entry| entry.done_rx.clone())
                .collect()
        };
        if done_rxs.is_empty() {
            return;
        }
        // Re-fire cancellation so a run registered after the original stop
        // also winds down instead of blocking teardown forever.
        let _ = cancel_worker_runs(session_id, Duration::from_secs(2)).await;
        wait_worker_runs_done(&mut done_rxs, Duration::from_secs(5)).await;
    }
}

/// Compare-and-swap the coordinator slot: install `new_coordinator` only if
/// the slot still holds exactly `expected` (the value the caller
/// liveness-checked). Returns the displaced coordinator on success. This is
/// the seeder's election model; without it two concurrent elections both
/// pass their stale checks and the loser silently displaces the winner.
pub(super) fn cas_coordinator(
    coordinators: &mut HashMap<String, String>,
    swarm_id: &str,
    expected: Option<&str>,
    new_coordinator: Option<&str>,
) -> Option<Option<String>> {
    if coordinators.get(swarm_id).map(String::as_str) != expected {
        return None;
    }
    match new_coordinator {
        Some(new_id) => Some(coordinators.insert(swarm_id.to_string(), new_id.to_string())),
        None => Some(coordinators.remove(swarm_id)),
    }
}

fn status_age_secs(last_status_change: Instant) -> u64 {
    last_status_change.elapsed().as_secs()
}

/// Maximum number of live members (agents) in a single swarm. Re-exported from
/// `alphacode_swarm_core` so the server, tools, and prompts all agree on the one
/// runaway-prevention cap for the task-graph model. Normal and light swarms are
/// root-only, one-level fan-out. Deep-swarm roots may create recursive trees with
/// no depth limit, but both the configurable live-worker budget and this absolute
/// cap still apply.
pub(super) use crate::alphacode_swarm_core::MAX_SWARM_MEMBERS;

/// Walk the `report_back_to_session_id` chain upward from `session_id`,
/// returning the list of ancestor session ids (parent first, root last).
///
/// The spawner/parent edge is encoded by `report_back_to_session_id`: a child
/// spawned by `P` reports back to `P`. Walking that chain reconstructs the spawn
/// tree without persisting a separate parent field. Cycles (which should never
/// happen) are guarded against with a visited set.
pub(super) fn swarm_ancestors(
    members: &HashMap<String, SwarmMember>,
    session_id: &str,
) -> Vec<String> {
    let mut ancestors = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(session_id.to_string());
    let mut current = session_id.to_string();
    while let Some(parent) = members
        .get(&current)
        .and_then(|member| member.report_back_to_session_id.clone())
    {
        if parent == current || !visited.insert(parent.clone()) {
            break;
        }
        ancestors.push(parent.clone());
        current = parent;
    }
    ancestors
}

/// Depth of `session_id` in the spawn tree: number of ancestors reachable via
/// the report-back chain. Root coordinators (no report-back owner) are depth 0.
///
/// Test-only: the spawn tree no longer enforces a depth cap, so production code
/// does not consult depth. Kept (behind `cfg(test)`) because the spawn-tree tests
/// assert ancestor-chain depth directly.
#[cfg(test)]
pub(super) fn swarm_spawn_depth(members: &HashMap<String, SwarmMember>, session_id: &str) -> u32 {
    swarm_ancestors(members, session_id).len() as u32
}

/// True when `ancestor` is `session_id` itself or any transitive spawner of it.
/// Used to decide whether a requester may manage (stop/control) a target: an
/// agent owns its entire spawned subtree.
pub(super) fn swarm_is_self_or_ancestor(
    members: &HashMap<String, SwarmMember>,
    ancestor: &str,
    session_id: &str,
) -> bool {
    let mut current = session_id;
    // A valid parent chain visits at most members.len() edges. The bound also
    // terminates corrupt cycles without allocating a visited set or cloning ids.
    for _ in 0..=members.len() {
        if current == ancestor {
            return true;
        }
        let Some(parent) = members
            .get(current)
            .and_then(|member| member.report_back_to_session_id.as_deref())
        else {
            return false;
        };
        current = parent;
    }
    false
}

const DEFAULT_SWARM_STATUS_DEBOUNCE_MEMBER_THRESHOLD: usize = 2;
const DEFAULT_SWARM_STATUS_DEBOUNCE_MS: u64 = 75;
const DEFAULT_SWARM_TASK_HEARTBEAT_SECS: u64 = 10;
const DEFAULT_SWARM_TASK_STALE_AFTER_SECS: u64 = 45;
const DEFAULT_SWARM_TASK_SWEEP_INTERVAL_SECS: u64 = 5;
const DEFAULT_SWARM_TERMINAL_MEMBER_RETENTION_SECS: u64 = 24 * 60 * 60;
const DEFAULT_SWARM_TERMINAL_MEMBER_GC_INTERVAL_SECS: u64 = 60;
/// How long terminal members stay in live SwarmStatus broadcasts. Terminal
/// members remain queryable for the full retention window above, but
/// re-sending hundreds of long-finished members to every attached client on
/// every status change dominates broadcast payloads (measured ~240 KB of
/// member JSON resident per client with ~700 mostly-stopped members). Keep
/// them in broadcasts briefly so done/failed transition notices still fire,
/// then drop them from the live fan-out.
const DEFAULT_SWARM_STATUS_BROADCAST_TERMINAL_SECS: u64 = 15 * 60;
/// Bound how much each worker can add to the coordinator's integration prompt.
const MAX_SWARM_TASK_RESULT_CHARS: usize = 10_000;
/// Bound planner-generated and fallback prompts sent to individual workers.
const MAX_SWARM_TASK_PROMPT_CHARS: usize = 12_000;
/// Bound the original request repeated in planner and integration prompts.
const MAX_SWARM_REQUEST_CHARS: usize = 20_000;
/// Keep failed-worker diagnostics from rivaling successful worker reports.
const MAX_SWARM_TASK_ERROR_CHARS: usize = 1_000;
const SWARM_TRUNCATION_MARKER: &str = "\n[… truncated …]";

/// Truncate task content without rewriting whitespace that may be meaningful
/// in source code, commands, or structured output.
fn truncate_swarm_content(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut output: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let marker_len = SWARM_TRUNCATION_MARKER.chars().count();
        if max_chars <= marker_len {
            return output;
        }
        let keep = max_chars.saturating_sub(marker_len);
        output = text.chars().take(keep).collect();
        output.push_str(SWARM_TRUNCATION_MARKER);
    }
    output
}
#[derive(Default, Clone, Copy)]
struct PendingSwarmStatusBroadcast {
    scheduled: bool,
    dirty: bool,
}

fn pending_swarm_status_broadcasts()
-> &'static StdMutex<HashMap<String, PendingSwarmStatusBroadcast>> {
    static PENDING: OnceLock<StdMutex<HashMap<String, PendingSwarmStatusBroadcast>>> =
        OnceLock::new();
    PENDING.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn swarm_status_debounce_member_threshold() -> usize {
    static CACHED: OnceLock<AtomicUsize> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let configured = std::env::var("ALPHACODE_SWARM_STATUS_DEBOUNCE_MEMBER_THRESHOLD")
                .ok()
                .and_then(|value| value.trim().parse::<usize>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(DEFAULT_SWARM_STATUS_DEBOUNCE_MEMBER_THRESHOLD);
            AtomicUsize::new(configured)
        })
        .load(Ordering::Relaxed)
}

fn swarm_status_debounce_ms() -> u64 {
    static CACHED: OnceLock<AtomicU64> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let configured = std::env::var("ALPHACODE_SWARM_STATUS_DEBOUNCE_MS")
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(DEFAULT_SWARM_STATUS_DEBOUNCE_MS);
            AtomicU64::new(configured)
        })
        .load(Ordering::Relaxed)
}

fn configured_positive_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

fn log_swarm_lifecycle(phase: &str, fields: Vec<(&str, String)>) {
    crate::logging::event_info(
        "SWARM_LIFECYCLE",
        Vec::from([("phase", phase.to_string())])
            .into_iter()
            .chain(fields)
            .collect::<Vec<_>>(),
    );
}

pub(super) fn swarm_task_heartbeat_interval() -> Duration {
    Duration::from_secs(configured_positive_u64(
        "ALPHACODE_SWARM_TASK_HEARTBEAT_SECS",
        DEFAULT_SWARM_TASK_HEARTBEAT_SECS,
    ))
}

pub(super) fn swarm_task_stale_after() -> Duration {
    Duration::from_secs(configured_positive_u64(
        "ALPHACODE_SWARM_TASK_STALE_AFTER_SECS",
        DEFAULT_SWARM_TASK_STALE_AFTER_SECS,
    ))
}

pub(super) fn swarm_task_sweep_interval() -> Duration {
    Duration::from_secs(configured_positive_u64(
        "ALPHACODE_SWARM_TASK_SWEEP_INTERVAL_SECS",
        DEFAULT_SWARM_TASK_SWEEP_INTERVAL_SECS,
    ))
}

/// How long terminal members remain visible in the active swarm listing. This
/// keeps completion reports available for inspection without allowing durable
/// history to grow forever.
pub(super) fn swarm_terminal_member_retention() -> Duration {
    Duration::from_secs(configured_positive_u64(
        "ALPHACODE_SWARM_TERMINAL_MEMBER_RETENTION_SECS",
        DEFAULT_SWARM_TERMINAL_MEMBER_RETENTION_SECS,
    ))
}

/// How often the live server removes terminal members whose retention window
/// has elapsed. Startup loading performs the same pruning synchronously.
pub(super) fn swarm_terminal_member_gc_interval() -> Duration {
    Duration::from_secs(configured_positive_u64(
        "ALPHACODE_SWARM_TERMINAL_MEMBER_GC_INTERVAL_SECS",
        DEFAULT_SWARM_TERMINAL_MEMBER_GC_INTERVAL_SECS,
    ))
}

/// How long terminal members remain included in live SwarmStatus broadcasts.
/// See [`DEFAULT_SWARM_STATUS_BROADCAST_TERMINAL_SECS`].
pub(super) fn swarm_status_broadcast_terminal_retention() -> Duration {
    Duration::from_secs(configured_positive_u64(
        "ALPHACODE_SWARM_STATUS_BROADCAST_TERMINAL_SECS",
        DEFAULT_SWARM_STATUS_BROADCAST_TERMINAL_SECS,
    ))
}

/// Whether a member belongs in live SwarmStatus broadcasts: every live member,
/// plus terminal members whose status changed recently enough that clients may
/// still want to announce or display the transition.
pub(super) fn member_in_status_broadcast(member: &SwarmMember, retention: Duration) -> bool {
    !member_status_is_terminal(&member.status) || member.last_status_change.elapsed() < retention
}

/// Terminal members are historical records, not live agents. They remain
/// visible temporarily for reports and diagnostics but must not consume the
/// runaway-prevention spawn budget.
pub(super) fn member_status_is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed"
            | "done"
            | "failed"
            | "stopped"
            | "crashed"
            | "stale"
            | "closed"
            | "disconnected"
    )
}

pub(super) fn member_consumes_swarm_capacity(member: &SwarmMember) -> bool {
    !member_status_is_terminal(&member.status)
}

pub(super) fn expired_terminal_member_ids(
    members: &HashMap<String, SwarmMember>,
    retention: Duration,
) -> Vec<String> {
    members
        .values()
        .filter(|member| member_status_is_terminal(&member.status))
        .filter(|member| member.last_status_change.elapsed() >= retention)
        .map(|member| member.session_id.clone())
        .collect()
}

/// Lifecycle statuses that mean a member can no longer be relied on to drive
/// an assignment: its loop exited, or its task heartbeat exceeded recovery grace.
pub(super) fn member_status_is_dead(status: &str) -> bool {
    matches!(status, "failed" | "stopped" | "crashed" | "stale")
}

fn should_notify_member_outcome(
    previous: &str,
    status: &str,
    status_changed: bool,
    report_changed: bool,
    has_owner: bool,
) -> bool {
    let completed = matches!(status, "completed" | "done");
    let owned_outcome = has_owner && matches!(status, "ready" | "failed" | "crashed" | "stopped");
    if report_changed && (completed || owned_outcome) {
        // A status event can arrive before the final report. Publish the new
        // payload even if the member is already ready/terminal.
        return true;
    }
    status_changed
        && (completed
            || (matches!(
                previous,
                "running" | "running_stale" | "streaming" | "thinking" | "queued"
            ) && (owned_outcome || status == "crashed")))
}

/// How long a finished spawned worker may sit idle before the server reaps it
/// (closes its client and removes the member). `0` disables reaping.
///
/// Spawned workers (visible windows and headless sessions) rely on their
/// coordinator calling `cleanup`, but ad hoc spawns and interrupted plans
/// leave them behind, where each idle client holds ~80-150 MB indefinitely.
/// The reaper is the backstop that keeps them from stacking up.
const DEFAULT_SWARM_IDLE_WORKER_REAP_SECS: u64 = 30 * 60;

pub(super) fn swarm_idle_worker_reap_after() -> Option<Duration> {
    let secs = std::env::var("ALPHACODE_SWARM_IDLE_WORKER_REAP_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_SWARM_IDLE_WORKER_REAP_SECS);
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// Spawned workers whose work is finished (`ready` report-back or a terminal
/// status) and whose status has not changed for at least `idle_after`.
/// Only sessions spawned by another agent (`report_back_to_session_id` set)
/// and not holding the coordinator role are eligible; user-created sessions
/// are never reaped.
pub(super) fn idle_spawned_worker_reap_candidates(
    members: &HashMap<String, SwarmMember>,
    idle_after: Duration,
) -> Vec<String> {
    members
        .values()
        .filter(|member| member.report_back_to_session_id.is_some())
        .filter(|member| member.role != "coordinator")
        .filter(|member| member.status == "ready" || member_status_is_terminal(&member.status))
        .filter(|member| member.last_status_change.elapsed() >= idle_after)
        .map(|member| member.session_id.clone())
        .collect()
}

/// Outcome of salvaging one dead member's plan assignments.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct DeadMemberSalvage {
    /// Tasks released back to `queued` for automatic re-dispatch.
    pub requeued_task_ids: Vec<String>,
    /// Tasks marked `failed` because the automatic reclaim cap was reached.
    pub failed_task_ids: Vec<String>,
}

impl DeadMemberSalvage {
    pub(super) fn is_empty(&self) -> bool {
        self.requeued_task_ids.is_empty() && self.failed_task_ids.is_empty()
    }

    /// Human-readable notification body for the coordinator/owner.
    fn describe(&self, worker_label: &str) -> String {
        let mut parts = vec![format!(
            "⚠ Worker {} stopped reporting progress or exited while holding swarm task assignment(s).",
            worker_label
        )];
        if !self.requeued_task_ids.is_empty() {
            parts.push(format!(
                "Requeued for automatic re-dispatch: {}.",
                self.requeued_task_ids.join(", ")
            ));
        }
        if !self.failed_task_ids.is_empty() {
            parts.push(format!(
                "Marked failed (automatic reclaim cap reached): {}. Use retry or assign_task to redispatch explicitly.",
                self.failed_task_ids.join(", ")
            ));
        }
        parts.push(
            "Queued tasks will be picked up by assign_next/run_plan; check plan_status for details."
                .to_string(),
        );
        parts.join(" ")
    }
}

/// Requeue (or, past [`crate::plan::MAX_DEAD_ASSIGNEE_RECLAIMS`], fail) every
/// non-terminal plan item assigned to `session_id`.
///
/// This is the eager counterpart to the assign-time stranded-task reclaim: a
/// worker that crashes, stops, or leaves the swarm mid-task leaves its items
/// `running`/`queued` and assigned to a corpse, where the scheduler cannot see
/// them and a driving `run_plan` stalls into its transient-stall error.
/// Salvaging at the moment the member dies converts that silent strand into
/// normal queued work. Uses the same per-node reclaim counter and cap as the
/// assign-time path so repeatedly lethal nodes fail loudly instead of cycling
/// workers forever.
fn salvage_plan_assignments_of(
    plan: &mut VersionedPlan,
    session_id: &str,
    stale_guard: Option<(&str, u64, u64)>,
) -> DeadMemberSalvage {
    let now_ms = now_unix_ms();
    let mut outcome = DeadMemberSalvage::default();
    if let Some((guarded_task, expected_stale_since, stale_after_ms)) = stale_guard {
        let still_stale = plan
            .items
            .iter()
            .find(|item| item.id == guarded_task)
            .is_some_and(|item| {
                item.assigned_to.as_deref().or_else(|| {
                    plan.task_progress
                        .get(guarded_task)
                        .and_then(|progress| progress.assigned_session_id.as_deref())
                }) == Some(session_id)
                    && item.status == "running_stale"
                    && plan
                        .task_progress
                        .get(guarded_task)
                        .and_then(|progress| progress.stale_since_unix_ms)
                        == Some(expected_stale_since)
                    // Heartbeat itself must still be stale at reclaim
                    // time, not just the stale marker: a revived worker
                    // that heartbeated after the sweep snapshot keeps
                    // its task.
                    && plan
                        .task_progress
                        .get(guarded_task)
                        .and_then(|progress| {
                            progress
                                .last_heartbeat_unix_ms
                                .or(progress.started_at_unix_ms)
                                .or(progress.assigned_at_unix_ms)
                        })
                        .is_none_or(|last_activity| {
                            now_ms.saturating_sub(last_activity) >= stale_after_ms
                        })
            })
            && now_ms.saturating_sub(expected_stale_since) >= stale_after_ms;
        if !still_stale {
            return outcome;
        }
        // The assignment is about to be reclaimed, so stop any provider turn
        // still running for that worker before another agent can receive the
        // same node. The active-turn registry reaches server-initiated and
        // reattached turns that a cached session control handle can miss.
        for signal in
            crate::alphacode_app_core::turn_cancel_registry::active_turn_signals(session_id)
        {
            signal.fire();
        }
    }
    // A stale-heartbeat salvage is scoped to the one guarded task whose
    // staleness was verified: the same worker may hold other tasks with
    // fresh heartbeats, and reclaiming those would double-assign live
    // work. Dead-member/removal salvage covers every assignment.
    let assigned_ids: Vec<String> = plan
        .items
        .iter()
        .filter(|item| {
            stale_guard.is_none_or(|(guarded_task, _, _)| item.id == guarded_task)
                && item.assigned_to.as_deref().or_else(|| {
                    plan.task_progress
                        .get(&item.id)
                        .and_then(|progress| progress.assigned_session_id.as_deref())
                }) == Some(session_id)
                && !crate::plan::is_terminal_status(&item.status)
        })
        .map(|item| item.id.clone())
        .collect();
    if stale_guard.is_none() && !assigned_ids.is_empty() {
        for signal in
            crate::alphacode_app_core::turn_cancel_registry::active_turn_signals(session_id)
        {
            signal.fire();
        }
    }
    for task_id in assigned_ids {
        let reclaims = plan
            .task_progress
            .get(&task_id)
            .and_then(|progress| progress.dead_assignee_reclaims)
            .unwrap_or(0);
        if reclaims >= crate::plan::MAX_DEAD_ASSIGNEE_RECLAIMS {
            if let Some(item) = plan.items.iter_mut().find(|item| item.id == task_id) {
                item.status = "failed".to_string();
                item.assigned_to = None;
            }
            let progress = plan.task_progress.entry(task_id.clone()).or_default();
            progress.assigned_session_id = None;
            progress.completed_at_unix_ms = Some(now_ms);
            progress.stale_since_unix_ms = None;
            progress.checkpoint_summary = Some(truncate_detail(
                &format!(
                    "failed: assigned worker {} stopped reporting progress or exited and the automatic reclaim cap was reached",
                    session_id
                ),
                120,
            ));
            plan.version += 1;
            outcome.failed_task_ids.push(task_id);
        } else if crate::plan::reclaim_stranded_assignment(plan, &task_id) {
            if let Some(item) = plan.items.iter_mut().find(|item| item.id == task_id) {
                item.status = "queued".to_string();
            }
            let progress = plan.task_progress.entry(task_id.clone()).or_default();
            progress.stale_since_unix_ms = None;
            outcome.requeued_task_ids.push(task_id);
        }
    }
    outcome
}

/// Salvage `session_id`'s plan assignments in `swarm_id`, then persist,
/// broadcast the plan change, and notify the swarm coordinator so the death is
/// visible instead of silent. No-ops (and skips all I/O) when the member held
/// no non-terminal assignments.
pub(super) async fn salvage_assignments_of_dead_member(
    session_id: &str,
    swarm_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
) -> DeadMemberSalvage {
    salvage_assignments_of_dead_member_guarded(
        session_id,
        swarm_id,
        swarm_members,
        swarms_by_id,
        swarm_plans,
        swarm_coordinators,
        SalvageGuard::Removal,
    )
    .await
}

/// Why a salvage is running, and what must still hold at reclaim time.
///
/// The staleness sweep snapshots candidates, then salvages them one by
/// one; between snapshot and reclaim a member can revive (heartbeat,
/// reload recovery, reattach). Sweep-driven salvage therefore rechecks
/// its premise immediately before reclaiming, while removal-driven
/// salvage (the member is leaving now, whatever its status) does not.
enum SalvageGuard {
    /// Member is being removed from the swarm: salvage unconditionally.
    Removal,
    /// Sweep judged the member dead past the grace window: recheck it
    /// is still dead (or gone) before reclaiming.
    DeadMember,
    /// Sweep judged one task's heartbeat stale: recheck that task
    /// (in `salvage_plan_assignments_of`) and scope reclaim to it.
    StaleTask(String, u64),
}

async fn salvage_assignments_of_dead_member_guarded(
    session_id: &str,
    swarm_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    guard: SalvageGuard,
) -> DeadMemberSalvage {
    if matches!(guard, SalvageGuard::DeadMember) {
        // Recheck before reclaim: the candidate snapshot may predate a
        // revival. A missing member counts as dead (it cannot drive
        // the assignment); a present one must still be in a dead
        // status past the same grace the sweep applied.
        let still_dead = {
            let members = swarm_members.read().await;
            match members.get(session_id) {
                None => true,
                Some(member) => {
                    member_status_is_dead(&member.status)
                        && member.last_status_change.elapsed() >= swarm_task_stale_after()
                }
            }
        };
        if !still_dead {
            return DeadMemberSalvage::default();
        }
    }
    let stale_guard = match &guard {
        SalvageGuard::StaleTask(task_id, since) => Some((
            task_id.as_str(),
            *since,
            swarm_task_stale_after().as_millis() as u64,
        )),
        SalvageGuard::Removal | SalvageGuard::DeadMember => None,
    };
    // Fence requeue behind worker exit: salvage used to requeue while the
    // "dead" worker's run task kept executing tools, so the replacement and
    // the original could both work the node. Cancel and confirm exit first;
    // if the run still has not exited, leave assignments untouched — the
    // staleness sweep retries salvage until the run is gone.
    if worker_run_active(session_id)
        && cancel_worker_runs(session_id, Duration::from_millis(750)).await
            != WorkerCancelOutcome::Confirmed
    {
        return DeadMemberSalvage::default();
    }
    let outcome = {
        let mut plans = swarm_plans.write().await;
        match plans.get_mut(swarm_id) {
            Some(plan) => salvage_plan_assignments_of(plan, session_id, stale_guard),
            None => DeadMemberSalvage::default(),
        }
    };
    if outcome.is_empty() {
        return outcome;
    }

    log_swarm_lifecycle(
        "dead_member_tasks_salvaged",
        vec![
            ("session_id", session_id.to_string()),
            ("swarm_id", swarm_id.to_string()),
            ("requeued_task_ids", outcome.requeued_task_ids.join(",")),
            ("failed_task_ids", outcome.failed_task_ids.join(",")),
        ],
    );

    let swarm_state = SwarmState {
        members: Arc::clone(swarm_members),
        swarms_by_id: Arc::clone(swarms_by_id),
        plans: Arc::clone(swarm_plans),
        coordinators: Arc::clone(swarm_coordinators),
    };
    persist_swarm_state_for(swarm_id, &swarm_state).await;
    broadcast_swarm_plan(
        swarm_id,
        Some("task_salvaged_dead_worker".to_string()),
        swarm_plans,
        swarm_members,
        swarms_by_id,
    )
    .await;
    notify_coordinator_of_salvage(
        session_id,
        swarm_id,
        &outcome,
        swarm_members,
        swarm_coordinators,
    )
    .await;
    outcome
}

/// Deliver a salvage notification to the swarm's current coordinator (when it
/// is not the dead session itself).
async fn notify_coordinator_of_salvage(
    session_id: &str,
    swarm_id: &str,
    outcome: &DeadMemberSalvage,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
) {
    let coordinator_id = {
        let coordinators = swarm_coordinators.read().await;
        coordinators.get(swarm_id).cloned()
    };
    let Some(coordinator_id) = coordinator_id.filter(|id| id != session_id) else {
        return;
    };
    let label = {
        let members = swarm_members.read().await;
        members
            .get(session_id)
            .and_then(|member| member.friendly_name.clone())
    }
    .unwrap_or_else(|| crate::alphacode_swarm_core::short_session_id(session_id).to_string());
    let _ = fanout_session_event(
        swarm_members,
        &coordinator_id,
        ServerEvent::Notification {
            from_session: session_id.to_string(),
            from_name: Some(label.clone()),
            notification_type: NotificationType::Message {
                scope: Some("swarm".to_string()),
                channel: None,
                tldr: None,
            },
            message: outcome.describe(&label),
        },
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "task progress touch updates durable progress plus swarm persistence and coordinator-facing state in one helper"
)]
pub(super) async fn touch_swarm_task_progress(
    swarm_id: &str,
    task_id: &str,
    assigned_session_id: Option<&str>,
    detail: Option<String>,
    checkpoint_summary: Option<String>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
) -> Option<bool> {
    let now_ms = now_unix_ms();
    let revived = {
        let mut plans = swarm_plans.write().await;
        let plan = plans.get_mut(swarm_id)?;
        let item_index = plan.items.iter().position(|item| item.id == task_id)?;
        if let Some(session_id) = assigned_session_id {
            let current_assignee = plan.items[item_index].assigned_to.as_deref().or_else(|| {
                plan.task_progress
                    .get(task_id)
                    .and_then(|progress| progress.assigned_session_id.as_deref())
            });
            if current_assignee != Some(session_id) {
                return None;
            }
        }
        let item = &mut plan.items[item_index];
        let progress = plan.task_progress.entry(task_id.to_string()).or_default();
        if let Some(session_id) = assigned_session_id {
            progress.assigned_session_id = Some(session_id.to_string());
        }
        // Heartbeats/checkpoints are proof of life for the assigned session:
        // fold them into the member activity clock so swarm status reflects
        // busy workers whose lifecycle status has not changed in a while.
        if let Some(session_id) = progress.assigned_session_id.as_deref() {
            crate::session_metrics::record_activity(session_id);
        }
        progress.last_heartbeat_unix_ms = Some(now_ms);
        progress.heartbeat_count = Some(progress.heartbeat_count.unwrap_or(0) + 1);
        if let Some(detail) = detail {
            progress.last_detail = Some(truncate_detail(&detail, 120));
        }
        if let Some(summary) = checkpoint_summary {
            progress.last_checkpoint_unix_ms = Some(now_ms);
            progress.checkpoint_summary = Some(truncate_detail(&summary, 120));
            progress.checkpoint_count = Some(progress.checkpoint_count.unwrap_or(0) + 1);
        }
        if item.status == "running_stale" {
            item.status = "running".to_string();
            progress.stale_since_unix_ms = None;
            plan.version += 1;
            true
        } else {
            false
        }
    };
    let swarm_state = SwarmState {
        members: Arc::clone(swarm_members),
        swarms_by_id: Arc::clone(swarms_by_id),
        plans: Arc::clone(swarm_plans),
        coordinators: Arc::clone(swarm_coordinators),
    };
    persist_swarm_state_for(swarm_id, &swarm_state).await;
    Some(revived)
}

pub(super) async fn refresh_swarm_task_staleness(
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
) {
    let now_ms = now_unix_ms();
    let stale_after_ms = swarm_task_stale_after().as_millis() as u64;
    let changed_swarm_ids = {
        let mut plans = swarm_plans.write().await;
        let mut changed = Vec::new();
        for (swarm_id, plan) in plans.iter_mut() {
            let mut swarm_changed = false;
            for item in &mut plan.items {
                if !matches!(item.status.as_str(), "running" | "running_stale") {
                    continue;
                }
                let progress = plan.task_progress.entry(item.id.clone()).or_default();
                let last_heartbeat = progress
                    .last_heartbeat_unix_ms
                    .or(progress.started_at_unix_ms)
                    .or(progress.assigned_at_unix_ms);
                let is_stale = last_heartbeat
                    .map(|ts| now_ms.saturating_sub(ts) >= stale_after_ms)
                    .unwrap_or(true);
                match (item.status.as_str(), is_stale) {
                    ("running", true) => {
                        item.status = "running_stale".to_string();
                        progress.stale_since_unix_ms.get_or_insert(now_ms);
                        plan.version += 1;
                        swarm_changed = true;
                    }
                    ("running_stale", false) => {
                        item.status = "running".to_string();
                        progress.stale_since_unix_ms = None;
                        plan.version += 1;
                        swarm_changed = true;
                    }
                    _ => {}
                }
            }
            if swarm_changed {
                changed.push(swarm_id.clone());
            }
        }
        changed
    };

    for swarm_id in changed_swarm_ids {
        let swarm_state = SwarmState {
            members: Arc::clone(swarm_members),
            swarms_by_id: Arc::clone(swarms_by_id),
            plans: Arc::clone(swarm_plans),
            coordinators: Arc::clone(swarm_coordinators),
        };
        persist_swarm_state_for(&swarm_id, &swarm_state).await;
        broadcast_swarm_plan(
            &swarm_id,
            Some("task_staleness_changed".to_string()),
            swarm_plans,
            swarm_members,
            swarms_by_id,
        )
        .await;
    }

    // Second phase: salvage in-flight items whose assignee is dead or whose
    // task heartbeat has remained stale through an additional recovery grace.
    // The heartbeat task runs independently of model thinking, so a prolonged
    // miss means this worker can no longer be relied on to finish the task.
    // A terminal-status member gets a grace period before salvage: reload
    // recovery briefly marks resumable members `crashed` before restoring
    // them, and salvaging inside that window would double-assign their work.
    let salvage_grace = swarm_task_stale_after();
    let member_statuses: HashMap<String, (String, Instant)> = {
        let members = swarm_members.read().await;
        members
            .iter()
            .map(|(id, member)| {
                (
                    id.clone(),
                    (member.status.clone(), member.last_status_change),
                )
            })
            .collect()
    };
    // Snapshot members before plans to preserve the lock order used by
    // assignment and membership paths (members -> plans).
    type SalvageCandidate = (String, String, Option<(String, u64)>);
    let salvage_candidates: Vec<SalvageCandidate> = {
        let plans = swarm_plans.read().await;
        let mut pairs = std::collections::BTreeSet::new();
        for (swarm_id, plan) in plans.iter() {
            for item in &plan.items {
                if !matches!(item.status.as_str(), "running" | "running_stale" | "queued") {
                    continue;
                }
                let assignee = item.assigned_to.as_deref().or_else(|| {
                    plan.task_progress
                        .get(&item.id)
                        .and_then(|progress| progress.assigned_session_id.as_deref())
                });
                let Some(assignee) = assignee else {
                    continue;
                };
                let member_is_dead = match member_statuses.get(assignee) {
                    None => true,
                    Some((status, changed_at)) => {
                        member_status_is_dead(status) && changed_at.elapsed() >= salvage_grace
                    }
                };
                let stale_since = (item.status == "running_stale")
                    .then(|| {
                        plan.task_progress
                            .get(&item.id)
                            .and_then(|progress| progress.stale_since_unix_ms)
                    })
                    .flatten()
                    .filter(|since| now_ms.saturating_sub(*since) >= stale_after_ms);
                if member_is_dead {
                    pairs.insert((swarm_id.clone(), assignee.to_string(), None));
                } else if let Some(stale_since) = stale_since {
                    pairs.insert((
                        swarm_id.clone(),
                        assignee.to_string(),
                        Some((item.id.clone(), stale_since)),
                    ));
                }
            }
        }
        pairs.into_iter().collect()
    };
    for (swarm_id, session_id, stale_guard) in salvage_candidates {
        let outcome = salvage_assignments_of_dead_member_guarded(
            &session_id,
            &swarm_id,
            swarm_members,
            swarms_by_id,
            swarm_plans,
            swarm_coordinators,
            match &stale_guard {
                Some((task_id, since)) => SalvageGuard::StaleTask(task_id.clone(), *since),
                None => SalvageGuard::DeadMember,
            },
        )
        .await;
        if stale_guard.is_some() && !outcome.is_empty() {
            {
                let mut members = swarm_members.write().await;
                if let Some(member) = members.get_mut(&session_id) {
                    member.status = "stale".to_string();
                    member.detail = Some(
                        "Worker stopped sending task heartbeats; work was released for automatic recovery."
                            .to_string(),
                    );
                    member.last_status_change = Instant::now();
                }
            }
            broadcast_swarm_status(&swarm_id, swarm_members, swarms_by_id).await;
        }
    }
}

fn swarm_broadcast_key(
    swarm_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
) -> String {
    format!(
        "{:p}:{:p}:{swarm_id}",
        Arc::as_ptr(swarm_members),
        Arc::as_ptr(swarms_by_id)
    )
}

// Snapshot fanout is synchronous under the snapshot guard. Prefer all live
// attachments; restored closed attachments must not suppress the primary sender.
fn send_swarm_snapshot(member: &SwarmMember, event: &ServerEvent) -> usize {
    let mut delivered = 0;
    let mut has_live_attachment = false;
    for tx in member.event_txs.values().filter(|tx| !tx.is_closed()) {
        has_live_attachment = true;
        delivered += usize::from(tx.send(event.clone()).is_ok());
    }
    if !has_live_attachment {
        delivered += usize::from(member.event_tx.send(event.clone()).is_ok());
    }
    delivered
}

async fn broadcast_swarm_status_now(
    session_ids: Vec<String>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) {
    if session_ids.is_empty() {
        return;
    }

    let members_guard = swarm_members.read().await;
    let broadcast_terminal_retention = swarm_status_broadcast_terminal_retention();
    let members_list: Vec<crate::protocol::SwarmMemberStatus> = session_ids
        .iter()
        .filter_map(|sid| {
            members_guard
                .get(sid)
                .filter(|m| member_in_status_broadcast(m, broadcast_terminal_retention))
                .map(|m| crate::protocol::SwarmMemberStatus {
                    session_id: m.session_id.clone(),
                    friendly_name: m.friendly_name.clone(),
                    status: m.status.clone(),
                    detail: m.detail.clone(),
                    task_label: m.task_label.clone(),
                    role: Some(m.role.clone()),
                    is_headless: Some(m.is_headless),
                    live_attachments: Some(
                        m.event_txs.values().filter(|tx| !tx.is_closed()).count(),
                    ),
                    status_age_secs: Some(status_age_secs(m.last_status_change)),
                    output_tail: m.output_tail.clone(),
                    report_back_to_session_id: m.report_back_to_session_id.clone(),
                    todo_progress: m.todo_progress,
                    todo_items: m.todo_items.clone(),
                    runtime: crate::protocol::SwarmMemberRuntime {
                        model: m.runtime.model.clone(),
                        provider: m.runtime.provider.clone(),
                        auth_method: m.runtime.auth_method.clone(),
                        effort: m.runtime.effort.clone(),
                        elapsed_secs: if matches!(
                            m.status.as_str(),
                            "running" | "streaming" | "thinking"
                        ) {
                            Some(m.joined_at.elapsed().as_secs())
                        } else {
                            Some(m.runtime.elapsed_secs.unwrap_or(0))
                        },
                    },
                })
        })
        .collect();

    let event = ServerEvent::SwarmStatus {
        members: members_list,
    };
    for sid in session_ids {
        if let Some(member) = members_guard.get(&sid) {
            send_swarm_snapshot(member, &event);
        }
    }
}

pub(super) async fn broadcast_swarm_status(
    swarm_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
) {
    let session_ids: Vec<String> = {
        let swarms = swarms_by_id.read().await;
        swarms
            .get(swarm_id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    };
    if session_ids.is_empty() {
        return;
    }

    if session_ids.len() < swarm_status_debounce_member_threshold() {
        broadcast_swarm_status_now(session_ids, swarm_members).await;
        return;
    }

    let key = swarm_broadcast_key(swarm_id, swarm_members, swarms_by_id);
    let should_spawn = {
        let mut pending = pending_swarm_status_broadcasts()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = pending.entry(key.clone()).or_default();
        if entry.scheduled {
            entry.dirty = true;
            false
        } else {
            entry.scheduled = true;
            entry.dirty = false;
            true
        }
    };

    if !should_spawn {
        return;
    }

    let swarm_id = swarm_id.to_string();
    let swarm_members = Arc::clone(swarm_members);
    let swarms_by_id = Arc::clone(swarms_by_id);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(swarm_status_debounce_ms())).await;
            let session_ids: Vec<String> = {
                let swarms = swarms_by_id.read().await;
                swarms
                    .get(&swarm_id)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default()
            };
            broadcast_swarm_status_now(session_ids, &swarm_members).await;

            let mut pending = pending_swarm_status_broadcasts()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(entry) = pending.get_mut(&key) else {
                break;
            };
            if entry.dirty {
                entry.dirty = false;
                continue;
            }
            pending.remove(&key);
            break;
        }
    });
}

/// Broadcast the authoritative swarm plan snapshot.
///
/// Plan snapshots are delivered to the plan's explicit participants only. The
/// swarm is keyed by the workspace (git common dir), so a plan outlives the
/// session that created it; widening delivery to every current member (the old
/// fallback when participants were absent or dead) leaked a dead session's plan
/// into unrelated later sessions opened in the same repository.
pub(super) async fn broadcast_swarm_plan(
    swarm_id: &str,
    reason: Option<String>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
) {
    broadcast_swarm_plan_with_previous(
        swarm_id,
        reason,
        None,
        swarm_plans,
        swarm_members,
        swarms_by_id,
    )
    .await;
}

pub(super) async fn broadcast_swarm_plan_with_previous(
    swarm_id: &str,
    reason: Option<String>,
    previous_items: Option<&[PlanItem]>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    _swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
) {
    // Resolve routing before taking the plan snapshot. Keep the plan read
    // guard through synchronous sends so an older snapshot cannot overtake
    // a newer version while waiting for a routing lock.
    // Global lock order: members -> plans (see module docs).
    let members = swarm_members.read().await;
    let plans = swarm_plans.read().await;
    let Some(plan) = plans.get(swarm_id) else {
        return;
    };
    let mut participants: Vec<String> = plan.participants.iter().cloned().collect();
    participants.sort();
    participants.dedup();
    if participants.is_empty() {
        return;
    }
    let version = plan.version;
    let item_count = plan.items.len();
    let newly_ready_ids = previous_items
        .map(|before| newly_ready_item_ids(before, &plan.items))
        .unwrap_or_default();
    let reason_label = reason.clone().unwrap_or_else(|| "unspecified".to_string());
    let event = ServerEvent::SwarmPlan {
        swarm_id: swarm_id.to_string(),
        version,
        items: plan.items.clone(),
        participants: participants.clone(),
        reason,
        summary: Some(crate::protocol::PlanGraphStatus::from_versioned_plan(
            swarm_id,
            plan,
            Some(3),
            newly_ready_ids,
        )),
    };
    let participant_count = participants.len();
    let mut delivered_count = 0usize;
    for sid in participants {
        if let Some(member) = members.get(&sid) {
            delivered_count += send_swarm_snapshot(member, &event);
        }
    }
    drop(plans);
    drop(members);
    log_swarm_lifecycle(
        "plan_broadcast",
        vec![
            ("swarm_id", swarm_id.to_string()),
            ("version", version.to_string()),
            ("item_count", item_count.to_string()),
            ("participant_count", participant_count.to_string()),
            ("delivered_count", delivered_count.to_string()),
            ("reason", reason_label),
        ],
    );
}

/// Send the current swarm plan snapshot to ONE session (subscribe/resume
/// refresh). This is how a reconnecting client renders the plan graph
/// immediately instead of waiting for the next plan mutation to broadcast.
///
/// The plan is scoped to its explicit participants. Because the swarm is keyed
/// by the workspace, a plan routinely outlives the session that created it, so
/// without this check a brand-new session opened in the same repository would
/// be handed a dead session's plan on subscribe (the stale plan/task widget).
pub(super) async fn send_swarm_plan_to_session(
    session_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
) {
    // Global lock order: members -> plans (see module docs). The members
    // guard is held through the send below so routing cannot change between
    // the plan snapshot and delivery.
    let members = swarm_members.read().await;
    let Some(swarm_id) = members
        .get(session_id)
        .and_then(|member| member.swarm_id.clone())
    else {
        return;
    };

    let plans = swarm_plans.read().await;
    let event = {
        let Some(vp) = plans.get(&swarm_id) else {
            return;
        };
        if vp.items.is_empty() {
            return;
        }
        // Only re-send to sessions that actually participate in this plan.
        // Mirrors `broadcast_swarm_plan`: a session that never took part in the
        // plan must not inherit it just because it shares the workspace.
        if !vp.participants.contains(session_id) {
            return;
        }
        // Don't send stale plans from a previous session. A plan whose items
        // are all completed, failed, or only "running_stale" (a crash-recovery
        // marker) has no real work left. Sending it on reconnect would flash a
        // misleading "Swarm plan synced" notice for work that is already done.
        let has_live_work = vp.items.iter().any(|item| {
            matches!(
                item.status.as_str(),
                "running" | "queued" | "ready" | "pending" | "todo" | "growing"
            )
        });
        if !has_live_work {
            return;
        }
        let mut participants: Vec<String> = vp.participants.iter().cloned().collect();
        participants.sort();
        ServerEvent::SwarmPlan {
            swarm_id: swarm_id.clone(),
            version: vp.version,
            items: vp.items.clone(),
            participants,
            reason: Some("reconnect".to_string()),
            summary: Some(crate::protocol::PlanGraphStatus::from_versioned_plan(
                &swarm_id,
                vp,
                Some(3),
                Vec::new(),
            )),
        }
    };

    if let Some(member) = members.get(session_id) {
        send_swarm_snapshot(member, &event);
    }
}

pub(super) async fn rename_plan_participant(
    swarm_id: &str,
    old_session_id: &str,
    new_session_id: &str,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
) {
    let mut plans = swarm_plans.write().await;
    if let Some(vp) = plans.get_mut(swarm_id) {
        vp.rename_session(old_session_id, new_session_id);
    }
}

pub(super) async fn remove_plan_participant(
    swarm_id: &str,
    session_id: &str,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
) {
    let mut plans = swarm_plans.write().await;
    if let Some(vp) = plans.get_mut(swarm_id) {
        vp.participants.remove(session_id);
    }
}

pub(super) async fn remove_session_from_swarm(
    session_id: &str,
    swarm_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
) {
    let started = Instant::now();
    log_swarm_lifecycle(
        "member_remove_start",
        vec![
            ("session_id", session_id.to_string()),
            ("swarm_id", swarm_id.to_string()),
        ],
    );
    // Capture the departing member's own spawner before any teardown. Some
    // callers remove the member from the map before calling us, so this is
    // best-effort: when unavailable the orphan-reparenting below falls back to
    // the swarm coordinator.
    let departing_parent: Option<String> = {
        let members = swarm_members.read().await;
        members
            .get(session_id)
            .and_then(|member| member.report_back_to_session_id.clone())
    };
    // A leaving member can no longer drive its plan assignments (crash, stop,
    // disconnect, feature-off all funnel through here). Salvage before any
    // membership state is torn down so the coordinator notification can still
    // resolve names and fan out.
    salvage_assignments_of_dead_member(
        session_id,
        swarm_id,
        swarm_members,
        swarms_by_id,
        swarm_plans,
        swarm_coordinators,
    )
    .await;
    // Keep the session in its plan's participants. Swarm membership and plan
    // participation are different scopes: this session may reconnect (reload,
    // crash recovery, resume) and must get its plan graph back via
    // `send_swarm_plan_to_session`. Dropping participation here silently
    // prevented that. Participation scopes plan DELIVERY only, so retaining a
    // dead id is harmless: delivery still resolves live members by id.

    {
        let mut swarms = swarms_by_id.write().await;
        if let Some(swarm) = swarms.get_mut(swarm_id) {
            swarm.remove(session_id);
            if swarm.is_empty() {
                swarms.remove(swarm_id);
            }
        }
    }

    let was_coordinator = {
        let coordinators = swarm_coordinators.read().await;
        coordinators
            .get(swarm_id)
            .map(|id| id == session_id)
            .unwrap_or(false)
    };

    let mut elected_coordinator = None;
    if was_coordinator {
        // Global lock order: members -> swarms_by_id (see module docs).
        let candidate = {
            let members = swarm_members.read().await;
            let swarms = swarms_by_id.read().await;
            swarms.get(swarm_id).and_then(|swarm| {
                swarm
                    .iter()
                    .filter_map(|id| {
                        members
                            .get(id)
                            .filter(|member| !member.is_headless && id.as_str() != session_id)
                            .map(|_| id.clone())
                    })
                    .min()
            })
        };

        // CAS election (seeder model): only replace the slot if it still
        // names the departing session. If a concurrent election/self-promote
        // already installed someone else, that winner stands — the old code
        // unconditionally removed+inserted and silently displaced it.
        let new_coordinator = {
            let mut coordinators = swarm_coordinators.write().await;
            cas_coordinator(
                &mut coordinators,
                swarm_id,
                Some(session_id),
                candidate.as_deref(),
            )
            .map(|_| candidate)
            .unwrap_or(None)
        };

        if let Some(new_id) = new_coordinator {
            elected_coordinator = Some(new_id.clone());
            {
                let mut members = swarm_members.write().await;
                if let Some(member) = members.get_mut(&new_id) {
                    member.role = "coordinator".to_string();
                }
            }
            {
                let mut plans = swarm_plans.write().await;
                if let Some(vp) = plans.get_mut(swarm_id) {
                    vp.participants.insert(new_id.clone());
                }
            }
            let members = swarm_members.read().await;
            if let Some(member) = members.get(&new_id) {
                let _ = member.event_tx.send(ServerEvent::Notification {
                    from_session: new_id.clone(),
                    from_name: member.friendly_name.clone(),
                    notification_type: NotificationType::Message {
                        scope: Some("swarm".to_string()),
                        channel: None,
                        tldr: None,
                    },
                    message: "You are now the coordinator for this swarm.".to_string(),
                });
            }
        }
    }

    {
        let mut members = swarm_members.write().await;
        if let Some(member) = members.get_mut(session_id) {
            member.role = "agent".to_string();
        }
    }

    // Reparent the departing member's direct children so the spawn tree never
    // holds dangling report-back edges. Orphaned subtrees would otherwise
    // silently change ownership semantics: stop permissions, subtree broadcast
    // scope, and completion report-back all walk this chain. Children are
    // attached to their grandparent when it is still a live member of this
    // swarm, otherwise to the current coordinator, otherwise they become
    // roots (report_back_to_session_id = None).
    let fallback_parent: Option<String> = {
        let grandparent_is_live = if let Some(ref parent) = departing_parent {
            parent != session_id && {
                let members = swarm_members.read().await;
                members
                    .get(parent)
                    .is_some_and(|member| member.swarm_id.as_deref() == Some(swarm_id))
            }
        } else {
            false
        };
        if grandparent_is_live {
            departing_parent.clone()
        } else {
            let coordinators = swarm_coordinators.read().await;
            coordinators
                .get(swarm_id)
                .filter(|coordinator| coordinator.as_str() != session_id)
                .cloned()
        }
    };
    let mut reparented: Vec<String> = Vec::new();
    {
        let mut members = swarm_members.write().await;
        for member in members.values_mut() {
            if member.swarm_id.as_deref() == Some(swarm_id)
                && member.report_back_to_session_id.as_deref() == Some(session_id)
            {
                member.report_back_to_session_id = fallback_parent
                    .clone()
                    .filter(|parent| parent != &member.session_id);
                reparented.push(member.session_id.clone());
            }
        }
    }
    if !reparented.is_empty() {
        log_swarm_lifecycle(
            "member_remove_reparent",
            vec![
                ("session_id", session_id.to_string()),
                ("swarm_id", swarm_id.to_string()),
                (
                    "new_parent",
                    fallback_parent
                        .clone()
                        .unwrap_or_else(|| "none (promoted to root)".to_string()),
                ),
                ("reparented_children", reparented.join(",")),
            ],
        );
    }

    if swarm_plans.read().await.contains_key(swarm_id) {
        let swarm_state = SwarmState {
            members: Arc::clone(swarm_members),
            swarms_by_id: Arc::clone(swarms_by_id),
            plans: Arc::clone(swarm_plans),
            coordinators: Arc::clone(swarm_coordinators),
        };
        persist_swarm_state_for(swarm_id, &swarm_state).await;
    } else {
        let swarm_state = SwarmState {
            members: Arc::clone(swarm_members),
            swarms_by_id: Arc::clone(swarms_by_id),
            plans: Arc::clone(swarm_plans),
            coordinators: Arc::clone(swarm_coordinators),
        };
        remove_persisted_swarm_state_for(swarm_id, &swarm_state).await;
    }

    let remaining_member_count = swarms_by_id
        .read()
        .await
        .get(swarm_id)
        .map(|members| members.len())
        .unwrap_or_default();
    log_swarm_lifecycle(
        "member_remove_done",
        vec![
            ("session_id", session_id.to_string()),
            ("swarm_id", swarm_id.to_string()),
            ("was_coordinator", was_coordinator.to_string()),
            (
                "new_coordinator_session_id",
                elected_coordinator.unwrap_or_else(|| "none".to_string()),
            ),
            ("remaining_member_count", remaining_member_count.to_string()),
            ("elapsed_ms", started.elapsed().as_millis().to_string()),
        ],
    );
    broadcast_swarm_status(swarm_id, swarm_members, swarms_by_id).await;
}

/// Set a member's stable task label, derived from its spawn prompt or task
/// assignment. Unlike `detail` (transient status text), the label survives
/// status churn so UIs can always answer "what was this agent for?". A later
/// assignment overwrites the label: the member is now doing that task.
pub(super) async fn set_member_task_label(
    session_id: &str,
    task_text: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) {
    let Some(label) = crate::alphacode_swarm_core::derive_swarm_task_label(task_text) else {
        return;
    };
    let mut members = swarm_members.write().await;
    if let Some(member) = members.get_mut(session_id) {
        member.task_label = Some(label);
    }
}

pub(super) async fn record_swarm_event(
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
    session_id: String,
    session_name: Option<String>,
    swarm_id: Option<String>,
    event: SwarmEventType,
) {
    let swarm_event = SwarmEvent {
        id: event_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        session_id,
        session_name,
        swarm_id,
        event,
        timestamp: Instant::now(),
        absolute_time: std::time::SystemTime::now(),
    };
    let _ = swarm_event_tx.send(swarm_event.clone());
    let mut history = event_history.write().await;
    history.push_back(swarm_event);
    if history.len() > MAX_EVENT_HISTORY {
        history.pop_front();
    }
}

pub(super) async fn record_swarm_event_for_session(
    session_id: &str,
    event: SwarmEventType,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
) {
    let (session_name, swarm_id) = {
        let members = swarm_members.read().await;
        if let Some(member) = members.get(session_id) {
            (member.friendly_name.clone(), member.swarm_id.clone())
        } else {
            (None, None)
        }
    };
    record_swarm_event(
        event_history,
        event_counter,
        swarm_event_tx,
        session_id.to_string(),
        session_name,
        swarm_id,
        event,
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "member status updates need swarm membership, broadcast state, and optional event history sinks"
)]
pub(super) async fn update_member_status(
    session_id: &str,
    status: &str,
    detail: Option<String>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: Option<&Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>>,
    event_counter: Option<&Arc<std::sync::atomic::AtomicU64>>,
    swarm_event_tx: Option<&broadcast::Sender<SwarmEvent>>,
) {
    update_member_status_with_report(
        session_id,
        status,
        detail,
        None,
        swarm_members,
        swarms_by_id,
        event_history,
        event_counter,
        swarm_event_tx,
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "member status updates need swarm membership, broadcast state, optional report text, and event history sinks"
)]
pub(super) async fn update_member_status_with_report(
    session_id: &str,
    status: &str,
    detail: Option<String>,
    completion_report: Option<String>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: Option<&Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>>,
    event_counter: Option<&Arc<std::sync::atomic::AtomicU64>>,
    swarm_event_tx: Option<&broadcast::Sender<SwarmEvent>>,
) {
    update_member_status_with_report_tldr(
        session_id,
        status,
        detail,
        completion_report,
        None,
        swarm_members,
        swarms_by_id,
        event_history,
        event_counter,
        swarm_event_tx,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "member status updates need swarm membership, broadcast state, optional report text, and event history sinks"
)]
pub(super) async fn update_member_status_with_report_tldr(
    session_id: &str,
    status: &str,
    detail: Option<String>,
    completion_report: Option<String>,
    report_tldr: Option<String>,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: Option<&Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>>,
    event_counter: Option<&Arc<std::sync::atomic::AtomicU64>>,
    swarm_event_tx: Option<&broadcast::Sender<SwarmEvent>>,
) {
    let completion_report = normalize_completion_report(completion_report);
    let detail_present = detail.is_some();
    let (
        swarm_id,
        agent_name,
        member_changed,
        status_changed,
        report_changed,
        old_status,
        _is_headless,
        report_back_to_session_id,
    ) = {
        let mut members = swarm_members.write().await;
        if let Some(member) = members.get_mut(session_id) {
            let previous_status = member.status.clone();
            let status_changed = member.status != status;
            let detail_changed = member.detail != detail;
            let report_changed =
                completion_report.is_some() && member.latest_completion_report != completion_report;
            let member_changed = status_changed || detail_changed || report_changed;
            if status_changed {
                member.last_status_change = Instant::now();
                if matches!(status, "running" | "streaming" | "thinking") {
                    member.runtime.elapsed_secs = None;
                } else if matches!(
                    previous_status.as_str(),
                    "running" | "streaming" | "thinking"
                ) {
                    member.runtime.elapsed_secs = Some(member.joined_at.elapsed().as_secs());
                }
            }
            let name = member.friendly_name.clone();
            let is_headless = member.is_headless;
            let report_back_to_session_id = member.report_back_to_session_id.clone();
            member.status = status.to_string();
            member.detail = detail;
            // Clear any live output tail when the worker reaches a terminal or
            // idle state so the inline gallery viewport doesn't keep showing
            // stale in-progress text after the turn finishes.
            if matches!(
                status,
                "ready" | "completed" | "done" | "failed" | "crashed" | "stopped"
            ) {
                member.output_tail = None;
            }
            if completion_report.is_some() {
                member.latest_completion_report = completion_report.clone();
            }
            (
                member.swarm_id.clone(),
                name,
                member_changed,
                status_changed,
                report_changed,
                previous_status,
                is_headless,
                report_back_to_session_id,
            )
        } else {
            (None, None, false, false, false, String::new(), false, None)
        }
    };
    if let Some(ref id) = swarm_id {
        if !member_changed {
            return;
        }

        log_swarm_lifecycle(
            "member_status_updated",
            vec![
                ("session_id", session_id.to_string()),
                ("swarm_id", id.clone()),
                ("old_status", old_status.clone()),
                ("new_status", status.to_string()),
                ("status_changed", status_changed.to_string()),
                ("detail_present", detail_present.to_string()),
                (
                    "completion_report_present",
                    completion_report.is_some().to_string(),
                ),
                (
                    "report_back_to_session_id",
                    report_back_to_session_id
                        .clone()
                        .unwrap_or_else(|| "none".to_string()),
                ),
            ],
        );

        if status_changed
            && let (Some(history), Some(counter), Some(tx)) =
                (event_history, event_counter, swarm_event_tx)
        {
            record_swarm_event(
                history,
                counter,
                tx,
                session_id.to_string(),
                agent_name.clone(),
                Some(id.clone()),
                SwarmEventType::StatusChange {
                    old_status: old_status.clone(),
                    new_status: status.to_string(),
                },
            )
            .await;
        }

        broadcast_swarm_status(id, swarm_members, swarms_by_id).await;

        let should_notify_coordinator = should_notify_member_outcome(
            &old_status,
            status,
            status_changed,
            report_changed,
            report_back_to_session_id.is_some(),
        );
        if should_notify_coordinator {
            let fallback_coordinator_id =
                if report_back_to_session_id.as_deref() == Some(session_id) {
                    None
                } else {
                    let members = swarm_members.read().await;
                    members
                        .values()
                        .find(|m| {
                            m.swarm_id.as_deref() == Some(id)
                                && m.role == "coordinator"
                                && m.session_id != session_id
                        })
                        .map(|m| m.session_id.clone())
                };
            let recipient_session_id = report_back_to_session_id
                .clone()
                .filter(|owner_id| owner_id != session_id)
                .or(fallback_coordinator_id);
            if let Some(recipient_session_id) = recipient_session_id {
                let name = agent_name
                    .as_deref()
                    .unwrap_or(crate::alphacode_swarm_core::short_session_id(session_id));
                let msg =
                    completion_notification_message(name, status, completion_report.as_deref());
                let _ = fanout_session_event(
                    swarm_members,
                    &recipient_session_id,
                    ServerEvent::Notification {
                        from_session: session_id.to_string(),
                        from_name: agent_name.clone(),
                        notification_type: NotificationType::Message {
                            scope: Some("swarm".to_string()),
                            channel: None,
                            tldr: report_tldr.clone(),
                        },
                        message: msg,
                    },
                )
                .await;
            }
        }
    }
}

pub(super) async fn run_swarm_task(
    agent: Arc<Mutex<Agent>>,
    description: &str,
    subagent_type: &str,
    prompt: &str,
    requested_model: Option<&str>,
) -> Result<String> {
    let started = Instant::now();
    let (
        provider,
        registry,
        session_id,
        working_dir,
        coordinator_model,
        provider_key,
        route,
        session_subagent_model,
    ) = {
        let agent = agent.lock().await;
        (
            agent.provider_fork(),
            agent.registry(),
            agent.session_id().to_string(),
            agent.working_dir().map(PathBuf::from),
            agent.provider_model(),
            agent.session_provider_key(),
            agent.session_route_api_method(),
            agent.subagent_model(),
        )
    };
    // Model precedence at subagent spawn: explicit request > session
    // subagent-model pin > `[models]` preference for this agent type,
    // then the swarm role > coordinator inheritance. Previously the
    // requested/session models were accepted and silently ignored.
    let spawn_model = requested_model
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .or(session_subagent_model)
        .or_else(|| {
            let catalog = crate::alphacode_platform::cached_catalog();
            let prefs = crate::alphacode_platform::model_prefs();
            crate::alphacode_platform::agent_models::preferred_named_model(
                &catalog,
                &prefs,
                subagent_type,
                None,
            )
            .or_else(|| {
                crate::alphacode_platform::agent_models::preferred_model(
                    &catalog,
                    &prefs,
                    crate::alphacode_platform::agent_models::AgentRole::SwarmWorker,
                    None,
                )
            })
            .map(|resolved| resolved.route_key)
        });
    let parent_session_id = session_id.clone();
    let mut session = Session::create(
        Some(session_id),
        Some(format!("{} (@{} swarm)", description, subagent_type)),
    );
    let child_session_id = session.id.clone();
    session.model = Some(coordinator_model.clone());
    // Inherit the coordinator's exact auth identity so the forked worker keeps
    // the same provider/auth route (OAuth vs API, openai-compatible profile)
    // instead of silently falling back to the config default on persistence.
    session.provider_key = provider_key;
    session.route_api_method = route;
    if let Some(dir) = working_dir {
        session.working_dir = Some(dir.display().to_string());
    }
    session.save()?;

    log_swarm_lifecycle(
        "task_start",
        vec![
            ("parent_session_id", parent_session_id.clone()),
            ("child_session_id", child_session_id.clone()),
            ("subagent_type", subagent_type.to_string()),
            ("description_chars", description.chars().count().to_string()),
            ("prompt_chars", prompt.chars().count().to_string()),
        ],
    );

    let mut allowed: HashSet<String> = registry.tool_names().await.into_iter().collect();
    for blocked in ["subagent", "task", "todo", "todowrite", "todoread"] {
        allowed.remove(blocked);
    }
    crate::config::config()
        .tools
        .apply_to_allowed_set(&mut allowed);

    let mut worker = Agent::new_with_session(provider, registry, session, Some(allowed));
    if let Some(model) = spawn_model.as_deref()
        && model != coordinator_model
    {
        // A failed switch is surfaced, not silently run on the
        // coordinator model the caller asked to avoid.
        worker.set_model(model).map_err(|error| {
            anyhow::anyhow!("subagent model switch to `{model}` failed: {error}")
        })?;
    }
    match worker.run_once_capture(prompt).await {
        Ok(output) => {
            log_swarm_lifecycle(
                "task_done",
                vec![
                    ("parent_session_id", parent_session_id),
                    ("child_session_id", child_session_id),
                    ("subagent_type", subagent_type.to_string()),
                    ("output_chars", output.chars().count().to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            Ok(truncate_swarm_content(&output, MAX_SWARM_TASK_RESULT_CHARS))
        }
        Err(error) => {
            crate::logging::event_warn(
                "SWARM_LIFECYCLE",
                vec![
                    ("phase", "task_error".to_string()),
                    ("parent_session_id", parent_session_id),
                    ("child_session_id", child_session_id),
                    ("subagent_type", subagent_type.to_string()),
                    ("error", error.to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            Err(error)
        }
    }
}

pub(super) async fn run_swarm_message(agent: Arc<Mutex<Agent>>, message: &str) -> Result<String> {
    let started = Instant::now();
    log_swarm_lifecycle(
        "message_start",
        vec![("message_chars", message.chars().count().to_string())],
    );
    let working_dir = {
        let agent = agent.lock().await;
        agent.working_dir().map(|dir| dir.to_string())
    };
    let bounded_message = truncate_swarm_content(message, MAX_SWARM_REQUEST_CHARS);
    let working_dir_hint = working_dir
        .as_deref()
        .map(|dir| format!("Working directory: {}\n", dir))
        .unwrap_or_default();

    let planner_prompt = format!(
        "{working_dir_hint}You are a task planner. Break the request into 2-4 subtasks. \
Return ONLY a JSON array of objects with keys: description, prompt, subagent_type. \
No extra text.\n\nRequest:\n{bounded_message}"
    );

    let plan_text = {
        let mut agent = agent.lock().await;
        agent.run_once_capture(&planner_prompt).await?
    };

    let mut tasks = parse_swarm_tasks(&plan_text);
    if tasks.is_empty() {
        tasks.push(SwarmTaskSpec {
            description: "Main task".to_string(),
            prompt: bounded_message.clone(),
            subagent_type: Some("general".to_string()),
        });
    }
    log_swarm_lifecycle(
        "message_plan_done",
        vec![
            ("task_count", tasks.len().to_string()),
            ("plan_chars", plan_text.chars().count().to_string()),
        ],
    );

    let task_futures = tasks.iter().map(|task| {
        let agent = agent.clone();
        let working_dir_hint = working_dir_hint.clone();
        let description = task.description.clone();
        let prompt = format!("{working_dir_hint}{}", task.prompt);
        let subagent_type = task
            .subagent_type
            .clone()
            .unwrap_or_else(|| "general".to_string());
        async move {
            let output = run_swarm_task(agent, &description, &subagent_type, &prompt, None)
                .await
                .map_err(|error| (description.clone(), error))?;
            Ok::<(String, String), (String, anyhow::Error)>((description, output))
        }
    });
    let task_results = join_all(task_futures).await;
    let mut task_outputs = Vec::with_capacity(task_results.len());
    let mut task_failures = Vec::new();
    for result in task_results {
        match result {
            Ok(output) => task_outputs.push(output),
            Err((description, error)) => task_failures.push((
                description,
                truncate_detail(&error.to_string(), MAX_SWARM_TASK_ERROR_CHARS),
            )),
        }
    }

    let mut integration_prompt = String::new();
    integration_prompt.push_str(
        "You are the coordinator. Complete the original request using the subagent outputs below. ",
    );
    integration_prompt.push_str(
        "Follow all constraints in the original request, including any instruction not to run checks, tests, or builds. Do not override those constraints.\n\n",
    );
    integration_prompt.push_str("Original request:\n");
    integration_prompt.push_str(&bounded_message);
    integration_prompt.push_str("\n\nSubagent outputs:\n");
    for (desc, output) in &task_outputs {
        integration_prompt.push_str(&format!("\n--- {} ---\n{}\n", desc, output));
    }
    if !task_failures.is_empty() {
        integration_prompt.push_str("\nSubtasks that failed:\n");
        for (description, failure) in &task_failures {
            integration_prompt.push_str(&format!("\n- {description}: {failure}\n"));
        }
        integration_prompt.push_str(
            "Treat these as incomplete work. Continue with the original request using the available outputs, and report any unresolved parts accurately.\n",
        );
    }
    integration_prompt.push_str("\nNow complete the task.\n");

    let final_output = {
        let mut agent = agent.lock().await;
        agent.run_once_capture(&integration_prompt).await?
    };

    log_swarm_lifecycle(
        "message_done",
        vec![
            ("task_count", tasks.len().to_string()),
            ("task_succeeded", task_outputs.len().to_string()),
            ("task_failures", task_failures.len().to_string()),
            ("output_chars", final_output.chars().count().to_string()),
            ("elapsed_ms", started.elapsed().as_millis().to_string()),
        ],
    );

    Ok(final_output)
}

#[derive(Debug, Deserialize)]
struct SwarmTaskSpec {
    description: String,
    prompt: String,
    #[serde(default)]
    subagent_type: Option<String>,
}

fn parse_swarm_tasks(text: &str) -> Vec<SwarmTaskSpec> {
    const MAX_PLAN_CHARS: usize = 32_000;
    const MAX_TASKS: usize = 4;
    const MAX_DESCRIPTION_CHARS: usize = 500;

    let text: String = text.chars().take(MAX_PLAN_CHARS).collect();
    let parsed = match serde_json::from_str::<Vec<SwarmTaskSpec>>(&text) {
        Ok(tasks) => Some(tasks),
        Err(_) => match (text.find('['), text.rfind(']')) {
            (Some(start), Some(end)) if start < end => {
                serde_json::from_str::<Vec<SwarmTaskSpec>>(&text[start..=end]).ok()
            }
            _ => None,
        },
    };

    parsed
        .unwrap_or_default()
        .into_iter()
        .filter_map(|mut task| {
            task.description = task
                .description
                .trim()
                .chars()
                .take(MAX_DESCRIPTION_CHARS)
                .collect();
            let prompt_is_empty = task.prompt.trim().is_empty();
            task.prompt = truncate_swarm_content(&task.prompt, MAX_SWARM_TASK_PROMPT_CHARS);
            if task.description.is_empty() || prompt_is_empty {
                return None;
            }
            task.subagent_type = task
                .subagent_type
                .map(|value| value.trim().chars().take(80).collect())
                .filter(|value: &String| !value.is_empty());
            Some(task)
        })
        .take(MAX_TASKS)
        .collect()
}

#[cfg(test)]
#[path = "swarm/tests.rs"]
mod tests;
