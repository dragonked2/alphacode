use super::{
    WorkerCancelOutcome, attach_worker_run_abort, broadcast_swarm_plan,
    broadcast_swarm_plan_with_previous, broadcast_swarm_status, cancel_worker_runs,
    cas_coordinator, member_in_status_broadcast, member_status_is_dead, now_unix_ms,
    parse_swarm_tasks, refresh_swarm_task_staleness, remove_session_from_swarm,
    salvage_assignments_of_dead_member, send_swarm_plan_to_session, swarm_ancestors,
    swarm_is_self_or_ancestor, swarm_spawn_depth, touch_swarm_task_progress, try_begin_task_run,
    update_member_status, update_member_status_with_report, wait_worker_runs_exited,
    worker_run_active,
};
use crate::alphacode_app_core::plan::PlanItem;
use crate::alphacode_app_core::protocol::{NotificationType, ServerEvent};
use crate::alphacode_app_core::server::{SwarmMember, VersionedPlan};
use crate::alphacode_swarm_core::{
    append_swarm_completion_report_instructions, summarize_plan_items, truncate_detail,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, mpsc};

fn plan_item(id: &str, content: &str) -> PlanItem {
    PlanItem {
        content: content.to_string(),
        status: "pending".to_string(),
        priority: "medium".to_string(),
        id: id.to_string(),
        subsystem: None,
        file_scope: Vec::new(),
        blocked_by: Vec::new(),
        assigned_to: None,
    }
}

fn swarm_member(
    session_id: &str,
    role: &str,
    is_headless: bool,
) -> (SwarmMember, mpsc::UnboundedReceiver<ServerEvent>) {
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    (
        SwarmMember {
            session_id: session_id.to_string(),
            event_tx,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: Some("swarm-1".to_string()),
            swarm_enabled: true,
            status: "ready".to_string(),
            detail: None,
            task_label: None,
            friendly_name: Some(session_id.to_string()),
            report_back_to_session_id: None,
            latest_completion_report: None,
            role: role.to_string(),
            joined_at: Instant::now(),
            last_status_change: Instant::now(),
            is_headless,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
        },
        event_rx,
    )
}

fn member_with_parent(session_id: &str, parent: Option<&str>) -> SwarmMember {
    let (mut member, _rx) = swarm_member(session_id, "agent", false);
    member.report_back_to_session_id = parent.map(str::to_string);
    member
}

fn running_plan_assigned_to(
    assignee: &str,
    reclaims: Option<u32>,
) -> Arc<RwLock<HashMap<String, VersionedPlan>>> {
    Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![PlanItem {
                content: "task".to_string(),
                status: "running".to_string(),
                priority: "medium".to_string(),
                id: "task-1".to_string(),
                subsystem: None,
                file_scope: Vec::new(),
                blocked_by: Vec::new(),
                assigned_to: Some(assignee.to_string()),
            }],
            version: 1,
            participants: HashSet::from([assignee.to_string()]),
            task_progress: HashMap::from([(
                "task-1".to_string(),
                crate::alphacode_app_core::server::SwarmTaskProgress {
                    assigned_session_id: Some(assignee.to_string()),
                    dead_assignee_reclaims: reclaims,
                    ..Default::default()
                },
            )]),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])))
}

#[path = "tests/persistence.rs"]
mod persistence;

#[path = "tests/membership.rs"]
mod membership;

#[test]
fn cas_coordinator_only_installs_over_expected_slot() {
    let mut coordinators = HashMap::from([("swarm-1".to_string(), "stale".to_string())]);
    // Slot changed since the liveness check: the concurrent winner stands.
    assert_eq!(
        cas_coordinator(&mut coordinators, "swarm-1", Some("older"), Some("loser")),
        None
    );
    assert_eq!(coordinators["swarm-1"], "stale");
    // Expected slot: install succeeds and reports the displaced coordinator.
    assert_eq!(
        cas_coordinator(&mut coordinators, "swarm-1", Some("stale"), Some("winner")),
        Some(Some("stale".to_string()))
    );
    assert_eq!(coordinators["swarm-1"], "winner");
    // Empty-slot claim and CAS removal.
    assert_eq!(
        cas_coordinator(&mut coordinators, "swarm-2", None, Some("first")),
        Some(None)
    );
    assert_eq!(
        cas_coordinator(&mut coordinators, "swarm-2", Some("first"), None),
        Some(Some("first".to_string()))
    );
    assert!(!coordinators.contains_key("swarm-2"));
}

#[test]
fn task_run_claim_is_idempotent_per_node() {
    let (guard, _token) =
        try_begin_task_run("claim-worker", "swarm-claim", "node-1").expect("first claim");
    assert!(
        try_begin_task_run("claim-worker-2", "swarm-claim", "node-1").is_none(),
        "duplicate dispatch of the same node must lose the claim"
    );
    let (other_guard, _other_token) =
        try_begin_task_run("claim-worker-2", "swarm-claim", "node-2").expect("other node");
    drop(other_guard);
    drop(guard);
    assert!(!worker_run_active("claim-worker"));
    // After exit the node can be dispatched again (retry/requeue).
    let (guard, _token) =
        try_begin_task_run("claim-worker", "swarm-claim", "node-1").expect("reclaim after exit");
    drop(guard);
}

#[tokio::test]
async fn cancel_worker_runs_aborts_and_confirms_exit() {
    let (guard, token) =
        try_begin_task_run("cancel-worker", "swarm-cancel", "node-1").expect("claim");
    let run_id = guard.id();
    let task = tokio::spawn(async move {
        let _guard = guard;
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
    assert!(!attach_worker_run_abort(run_id, task.abort_handle()));
    let outcome = cancel_worker_runs("cancel-worker", Duration::from_millis(50)).await;
    assert_eq!(outcome, WorkerCancelOutcome::Confirmed);
    assert!(token.is_cancelled());
    assert!(!worker_run_active("cancel-worker"));
}

#[tokio::test]
async fn cancel_worker_runs_fences_when_run_will_not_exit() {
    let (guard, _token) =
        try_begin_task_run("wedged-worker", "swarm-wedged", "node-1").expect("claim");
    let run_id = guard.id();
    // Blocking sleep ignores abort until it returns: cancel must report
    // StillRunning (fence requeue) rather than confirming a live worker.
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let task = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let _ = started_tx.send(());
        std::thread::sleep(Duration::from_millis(400));
    });
    started_rx.await.expect("blocking worker started");
    assert!(!attach_worker_run_abort(run_id, task.abort_handle()));
    let outcome = cancel_worker_runs("wedged-worker", Duration::from_millis(20)).await;
    assert_eq!(
        outcome,
        WorkerCancelOutcome::StillRunning { first_claim: true }
    );
    let outcome = cancel_worker_runs("wedged-worker", Duration::from_millis(20)).await;
    assert_eq!(
        outcome,
        WorkerCancelOutcome::StillRunning { first_claim: false },
        "only one caller owns the exit watcher"
    );
    wait_worker_runs_exited("wedged-worker").await;
    assert!(!worker_run_active("wedged-worker"));
}
