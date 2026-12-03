//! Persistence regression scenarios.
use super::*;

#[test]
fn worker_outcome_notifications_cover_stale_streaming_and_late_reports() {
    for previous in [
        "running",
        "running_stale",
        "streaming",
        "thinking",
        "queued",
    ] {
        for outcome in ["ready", "failed", "stopped", "crashed"] {
            assert!(super::super::should_notify_member_outcome(
                previous, outcome, true, false, true
            ));
        }
    }
    assert!(super::super::should_notify_member_outcome(
        "ready", "ready", false, true, true
    ));
    assert!(super::super::should_notify_member_outcome(
        "completed",
        "completed",
        false,
        true,
        false
    ));
    assert!(!super::super::should_notify_member_outcome(
        "ready", "ready", false, false, true
    ));
    assert!(!super::super::should_notify_member_outcome(
        "running", "ready", true, false, false
    ));
    assert!(!super::super::should_notify_member_outcome(
        "running", "running", false, true, true
    ));
}

#[tokio::test]
async fn late_report_notifies_owner_once_without_another_status_transition() {
    let worker_id = "工作者你好世界编号";
    let (coord, mut coord_rx) = swarm_member("coord", "coordinator", false);
    let (mut worker, _worker_rx) = swarm_member(worker_id, "agent", true);
    worker.friendly_name = None;
    worker.report_back_to_session_id = Some("coord".into());
    let members = Arc::new(RwLock::new(HashMap::from([
        ("coord".into(), coord),
        (worker_id.into(), worker),
    ])));
    let swarms = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".into(),
        HashSet::from(["coord".into(), worker_id.into()]),
    )])));
    for _ in 0..2 {
        update_member_status_with_report(
            worker_id,
            "ready",
            None,
            Some("Late worker result".into()),
            &members,
            &swarms,
            None,
            None,
            None,
        )
        .await;
    }
    let notifications: Vec<_> = std::iter::from_fn(|| coord_rx.try_recv().ok())
        .filter(|event| {
            matches!(event, ServerEvent::Notification { message, .. }
                if message.contains("Late worker result"))
        })
        .collect();
    assert_eq!(notifications.len(), 1);
}

#[tokio::test]
async fn snapshots_reach_all_live_attachments_and_ignore_closed_ones() {
    let (mut member, mut primary) = swarm_member("worker", "agent", false);
    let (tx1, mut rx1) = mpsc::unbounded_channel();
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    member.event_txs.insert("first".to_string(), tx1);
    member.event_txs.insert("second".to_string(), tx2);
    let event = ServerEvent::SwarmStatus {
        members: Vec::new(),
    };
    assert_eq!(super::super::send_swarm_snapshot(&member, &event), 2);
    assert!(rx1.try_recv().is_ok());
    assert!(rx2.try_recv().is_ok());
    assert!(primary.try_recv().is_err());
    drop(rx1);
    drop(rx2);
    assert_eq!(super::super::send_swarm_snapshot(&member, &event), 1);
    assert!(primary.try_recv().is_ok());
    let members = Arc::new(RwLock::new(HashMap::from([("worker".to_string(), member)])));
    super::super::broadcast_swarm_status_now(vec!["worker".to_string()], &members).await;
    let ServerEvent::SwarmStatus { members } = primary.try_recv().expect("status snapshot") else {
        panic!("expected status snapshot");
    };
    assert_eq!(members[0].live_attachments, Some(0));
}

#[test]
fn truncate_detail_collapses_whitespace_and_ellipsizes() {
    assert_eq!(truncate_detail("hello   there\nworld", 11), "hello th...");
}

#[test]
fn summarize_plan_items_limits_output() {
    let items = vec![
        plan_item("1", "inspect"),
        plan_item("2", "refactor"),
        plan_item("3", "test"),
    ];

    assert_eq!(
        summarize_plan_items(&items, 2),
        "inspect; refactor (+1 more)"
    );
}

#[test]
fn parse_swarm_tasks_accepts_wrapped_json() {
    let text = "Plan:\n[{\"description\":\"A\",\"prompt\":\"B\",\"subagent_type\":\"general\"}]";
    let tasks = parse_swarm_tasks(text);

    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].description, "A");
    assert_eq!(tasks[0].prompt, "B");
    assert_eq!(tasks[0].subagent_type.as_deref(), Some("general"));
}

#[test]
fn append_swarm_completion_report_instructions_is_idempotent() {
    let prompt = "Implement the task.";
    let with_instructions = append_swarm_completion_report_instructions(prompt);

    assert!(with_instructions.starts_with(prompt));
    assert!(with_instructions.contains("SWARM COMPLETION REPORT REQUIRED"));
    assert!(with_instructions.contains("swarm tool with action=\"report\""));
    assert_eq!(
        append_swarm_completion_report_instructions(&with_instructions),
        with_instructions
    );
}

#[test]
fn idle_worker_reap_window_env_zero_disables() {
    // Note: mutating the process env in tests is racy in general, but this
    // env var is read on every call (not cached), and no other test touches
    // it.
    unsafe {
        std::env::set_var("ALPHACODE_SWARM_IDLE_WORKER_REAP_SECS", "0");
    }
    assert_eq!(super::super::swarm_idle_worker_reap_after(), None);
    unsafe {
        std::env::set_var("ALPHACODE_SWARM_IDLE_WORKER_REAP_SECS", "90");
    }
    assert_eq!(
        super::super::swarm_idle_worker_reap_after(),
        Some(Duration::from_secs(90))
    );
    unsafe {
        std::env::remove_var("ALPHACODE_SWARM_IDLE_WORKER_REAP_SECS");
    }
    assert!(super::super::swarm_idle_worker_reap_after().is_some());
}

#[test]
fn swarm_depth_and_ancestry_follow_report_back_chain() {
    let mut members: HashMap<String, SwarmMember> = HashMap::new();
    for (id, parent) in [
        ("root", None),
        ("a", Some("root")),
        ("b", Some("a")),
        ("c", Some("b")),
    ] {
        members.insert(id.to_string(), member_with_parent(id, parent));
    }

    assert_eq!(swarm_spawn_depth(&members, "root"), 0);
    assert_eq!(swarm_spawn_depth(&members, "a"), 1);
    assert_eq!(swarm_spawn_depth(&members, "c"), 3);
    assert_eq!(swarm_ancestors(&members, "c"), vec!["b", "a", "root"]);

    // Ownership: an ancestor (or self) owns the subtree.
    assert!(swarm_is_self_or_ancestor(&members, "a", "c"));
    assert!(swarm_is_self_or_ancestor(&members, "root", "c"));
    assert!(swarm_is_self_or_ancestor(&members, "c", "c"));
    // A sibling/descendant is not an ancestor.
    assert!(!swarm_is_self_or_ancestor(&members, "c", "a"));
    assert!(!swarm_is_self_or_ancestor(&members, "b", "a"));
}

#[test]
fn swarm_ancestry_guards_against_cycles() {
    let mut members: HashMap<String, SwarmMember> = HashMap::new();
    // x -> y -> x is a (pathological) cycle; depth must terminate.
    members.insert("x".to_string(), member_with_parent("x", Some("y")));
    members.insert("y".to_string(), member_with_parent("y", Some("x")));
    assert_eq!(swarm_spawn_depth(&members, "x"), 1);
    assert_eq!(swarm_ancestors(&members, "x"), vec!["y"]);
    assert!(swarm_is_self_or_ancestor(&members, "y", "x"));
    assert!(!swarm_is_self_or_ancestor(&members, "unrelated", "x"));
    assert!(!swarm_is_self_or_ancestor(&members, "root", "missing"));
}

#[tokio::test]
async fn broadcast_swarm_plan_with_previous_includes_newly_ready_ids() {
    let swarm_plans = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![
                PlanItem {
                    content: "setup".to_string(),
                    status: "completed".to_string(),
                    priority: "high".to_string(),
                    id: "setup".to_string(),
                    subsystem: None,
                    file_scope: Vec::new(),
                    blocked_by: Vec::new(),
                    assigned_to: None,
                },
                PlanItem {
                    content: "follow-up".to_string(),
                    status: "queued".to_string(),
                    priority: "high".to_string(),
                    id: "follow-up".to_string(),
                    subsystem: None,
                    file_scope: Vec::new(),
                    blocked_by: vec!["setup".to_string()],
                    assigned_to: None,
                },
            ],
            version: 2,
            participants: HashSet::from(["worker".to_string()]),
            task_progress: HashMap::new(),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])));
    let (worker, mut worker_rx) = swarm_member("worker", "agent", false);
    let swarm_members = Arc::new(RwLock::new(HashMap::from([("worker".to_string(), worker)])));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["worker".to_string()]),
    )])));
    let previous_items = vec![
        PlanItem {
            content: "setup".to_string(),
            status: "running".to_string(),
            priority: "high".to_string(),
            id: "setup".to_string(),
            subsystem: None,
            file_scope: Vec::new(),
            blocked_by: Vec::new(),
            assigned_to: Some("worker".to_string()),
        },
        PlanItem {
            content: "follow-up".to_string(),
            status: "queued".to_string(),
            priority: "high".to_string(),
            id: "follow-up".to_string(),
            subsystem: None,
            file_scope: Vec::new(),
            blocked_by: vec!["setup".to_string()],
            assigned_to: None,
        },
    ];

    broadcast_swarm_plan_with_previous(
        "swarm-1",
        Some("task_completed".to_string()),
        Some(&previous_items),
        &swarm_plans,
        &swarm_members,
        &swarms_by_id,
    )
    .await;

    match worker_rx.recv().await.expect("swarm plan event") {
        ServerEvent::SwarmPlan {
            reason,
            summary: Some(summary),
            ..
        } => {
            assert_eq!(reason.as_deref(), Some("task_completed"));
            assert_eq!(summary.newly_ready_ids, vec!["follow-up".to_string()]);
            assert_eq!(summary.next_ready_ids, vec!["follow-up".to_string()]);
        }
        other => panic!("expected SwarmPlan event, got {other:?}"),
    }
}

/// Routing waits must not let an obsolete plan overtake a new one.
#[tokio::test]
async fn swarm_plan_broadcast_versions_remain_monotonic() {
    let swarm_plans = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![plan_item("t1", "task one")],
            version: 5,
            participants: HashSet::from(["worker".to_string()]),
            task_progress: HashMap::new(),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])));
    let (worker, mut worker_rx) = swarm_member("worker", "agent", false);
    let swarm_members = Arc::new(RwLock::new(HashMap::from([("worker".to_string(), worker)])));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["worker".to_string()]),
    )])));

    // Park broadcast A before it reads the plan snapshot. The plan read is
    // the first await on the broadcast path, so the plan write guard is the
    // deterministic parking point.
    let mut gate = swarm_plans.write().await;

    let a = tokio::spawn({
        let swarm_plans = Arc::clone(&swarm_plans);
        let swarm_members = Arc::clone(&swarm_members);
        let swarms_by_id = Arc::clone(&swarms_by_id);
        async move {
            broadcast_swarm_plan(
                "swarm-1",
                Some("mutator_1".to_string()),
                &swarm_plans,
                &swarm_members,
                &swarms_by_id,
            )
            .await;
        }
    });
    // Current-thread test runtime: yielding runs A until it parks on the
    // contended swarm_plans.read().await, before its snapshot.
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }

    // Advance the plan while A is waiting for the snapshot.
    gate.get_mut("swarm-1").expect("plan").version = 6;
    // Both broadcasts resolve the latest plan once the gate is released.
    drop(gate);
    broadcast_swarm_plan(
        "swarm-1",
        Some("mutator_2".to_string()),
        &swarm_plans,
        &swarm_members,
        &swarms_by_id,
    )
    .await;
    a.await.expect("broadcast task");

    let mut versions = Vec::new();
    while let Ok(event) = worker_rx.try_recv() {
        if let ServerEvent::SwarmPlan { version, .. } = event {
            versions.push(version);
        }
    }
    assert_eq!(versions, vec![6, 6]);
}

/// Legacy scheduler-specific fixture; snapshot fanout now sends without awaiting.
#[tokio::test]
async fn swarm_status_immediate_broadcasts_remain_monotonic() {
    let (worker, mut worker_rx) = swarm_member("worker", "agent", false);
    let swarm_members = Arc::new(RwLock::new(HashMap::from([("worker".to_string(), worker)])));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["worker".to_string()]),
    )])));

    // Exercise a cooperative yield near snapshot acquisition.
    let a = tokio::spawn({
        let swarm_members = Arc::clone(&swarm_members);
        let swarms_by_id = Arc::clone(&swarms_by_id);
        async move {
            for _ in 0..126 {
                tokio::task::coop::consume_budget().await;
            }
            broadcast_swarm_status("swarm-1", &swarm_members, &swarms_by_id).await;
        }
    });
    tokio::task::yield_now().await;

    // Whether A runs before or after this mutation, its send must be ordered.
    {
        let mut members = swarm_members.write().await;
        members.get_mut("worker").expect("worker member").status = "running".to_string();
    }
    broadcast_swarm_status("swarm-1", &swarm_members, &swarms_by_id).await;

    a.await.expect("broadcast task");

    let mut statuses = Vec::new();
    while let Ok(event) = worker_rx.try_recv() {
        if let ServerEvent::SwarmStatus { members } = event {
            assert_eq!(members.len(), 1);
            assert_eq!(members[0].session_id, "worker");
            statuses.push(members[0].status.clone());
        }
    }
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses.last().map(String::as_str), Some("running"));
}

/// A live participant still receives the plan on broadcast.
#[tokio::test]
async fn live_participant_receives_plan_broadcast() {
    let swarm_plans = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![plan_item("t1", "task one")],
            version: 7,
            participants: HashSet::from(["worker".to_string()]),
            task_progress: HashMap::new(),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])));
    let (worker, mut worker_rx) = swarm_member("worker", "agent", false);
    let (bystander, mut bystander_rx) = swarm_member("bystander", "agent", false);
    let swarm_members = Arc::new(RwLock::new(HashMap::from([
        ("worker".to_string(), worker),
        ("bystander".to_string(), bystander),
    ])));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["worker".to_string(), "bystander".to_string()]),
    )])));

    broadcast_swarm_plan(
        "swarm-1",
        Some("test".to_string()),
        &swarm_plans,
        &swarm_members,
        &swarms_by_id,
    )
    .await;

    assert!(matches!(
        worker_rx.try_recv(),
        Ok(ServerEvent::SwarmPlan { version: 7, .. })
    ));
    assert!(
        bystander_rx.try_recv().is_err(),
        "a non-participant member must not receive the plan"
    );
}

/// A brand-new session (never a participant) must not inherit a dormant
/// plan from a previous session in the same workspace on subscribe.
#[tokio::test]
async fn unavailable_plan_is_not_replayed_to_non_participant_session() {
    let swarm_plans = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![plan_item("t1", "task one")],
            version: 4,
            participants: HashSet::from(["old-session".to_string()]),
            task_progress: HashMap::new(),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])));
    let (new_session, mut new_rx) = swarm_member("new-session", "agent", false);
    let swarm_members = Arc::new(RwLock::new(HashMap::from([(
        "new-session".to_string(),
        new_session,
    )])));

    send_swarm_plan_to_session("new-session", &swarm_members, &swarm_plans).await;

    assert!(
        new_rx.try_recv().is_err(),
        "a session that never participated must not be handed the plan on subscribe"
    );
}

/// The plan owner still receives its own plan on subscribe/reconnect.
#[tokio::test]
async fn plan_is_replayed_to_participant_session() {
    let swarm_plans = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![plan_item("t1", "task one")],
            version: 4,
            participants: HashSet::from(["owner".to_string()]),
            task_progress: HashMap::new(),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])));
    let (owner, mut owner_rx) = swarm_member("owner", "agent", false);
    let swarm_members = Arc::new(RwLock::new(HashMap::from([("owner".to_string(), owner)])));

    send_swarm_plan_to_session("owner", &swarm_members, &swarm_plans).await;

    assert!(matches!(
        owner_rx.try_recv(),
        Ok(ServerEvent::SwarmPlan { version: 4, .. })
    ));
}

/// Disconnect must not drop plan participation. Membership and
/// participation are different scopes: a session that reloads, crashes, or
/// resumes has to get its plan graph back on the next subscribe, and
/// `send_swarm_plan_to_session` only replays to participants.
#[tokio::test]
async fn remove_session_from_swarm_keeps_plan_participation_for_resume() {
    let swarm_members = Arc::new(RwLock::new(HashMap::new()));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["owner".to_string()]),
    )])));
    let swarm_coordinators = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        "owner".to_string(),
    )])));
    let swarm_plans = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        VersionedPlan {
            items: vec![plan_item("t1", "task one")],
            version: 3,
            participants: HashSet::from(["owner".to_string()]),
            task_progress: HashMap::new(),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    )])));
    let (owner, _owner_rx) = swarm_member("owner", "coordinator", false);
    swarm_members
        .write()
        .await
        .insert("owner".to_string(), owner);

    remove_session_from_swarm(
        "owner",
        "swarm-1",
        &swarm_members,
        &swarms_by_id,
        &swarm_coordinators,
        &swarm_plans,
    )
    .await;

    let plans = swarm_plans.read().await;
    assert!(
        plans
            .get("swarm-1")
            .is_some_and(|plan| plan.participants.contains("owner")),
        "plan participation must survive disconnect so a resume gets the plan back"
    );
}

#[tokio::test]
async fn remove_session_reparents_children_to_live_grandparent() {
    let swarm_members = Arc::new(RwLock::new(HashMap::new()));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["root".to_string(), "mid".to_string(), "leaf".to_string()]),
    )])));
    let swarm_coordinators = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        "root".to_string(),
    )])));
    let swarm_plans = Arc::new(RwLock::new(HashMap::new()));

    let (root, _root_rx) = swarm_member("root", "coordinator", false);
    let (mut mid, _mid_rx) = swarm_member("mid", "agent", true);
    mid.report_back_to_session_id = Some("root".to_string());
    let (mut leaf, _leaf_rx) = swarm_member("leaf", "agent", true);
    leaf.report_back_to_session_id = Some("mid".to_string());
    {
        let mut members = swarm_members.write().await;
        members.insert("root".to_string(), root);
        members.insert("mid".to_string(), mid);
        members.insert("leaf".to_string(), leaf);
    }

    remove_session_from_swarm(
        "mid",
        "swarm-1",
        &swarm_members,
        &swarms_by_id,
        &swarm_coordinators,
        &swarm_plans,
    )
    .await;

    // Leaf follows the report-back chain up to its grandparent instead of
    // dangling on the removed session.
    let members = swarm_members.read().await;
    assert_eq!(
        members
            .get("leaf")
            .and_then(|member| member.report_back_to_session_id.as_deref()),
        Some("root")
    );
    assert!(swarm_is_self_or_ancestor(&members, "root", "leaf"));
}

#[tokio::test]
async fn remove_session_reparents_children_to_coordinator_when_no_grandparent() {
    let swarm_members = Arc::new(RwLock::new(HashMap::new()));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from([
            "coord".to_string(),
            "peer_root".to_string(),
            "child".to_string(),
        ]),
    )])));
    let swarm_coordinators = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        "coord".to_string(),
    )])));
    let swarm_plans = Arc::new(RwLock::new(HashMap::new()));

    // peer_root is itself a root (no parent), so its children have no
    // grandparent to inherit; they should fall back to the coordinator.
    let (coord, _coord_rx) = swarm_member("coord", "coordinator", false);
    let (peer_root, _peer_rx) = swarm_member("peer_root", "agent", false);
    let (mut child, _child_rx) = swarm_member("child", "agent", true);
    child.report_back_to_session_id = Some("peer_root".to_string());
    {
        let mut members = swarm_members.write().await;
        members.insert("coord".to_string(), coord);
        members.insert("peer_root".to_string(), peer_root);
        members.insert("child".to_string(), child);
    }

    remove_session_from_swarm(
        "peer_root",
        "swarm-1",
        &swarm_members,
        &swarms_by_id,
        &swarm_coordinators,
        &swarm_plans,
    )
    .await;

    let members = swarm_members.read().await;
    assert_eq!(
        members
            .get("child")
            .and_then(|member| member.report_back_to_session_id.as_deref()),
        Some("coord")
    );
}

#[tokio::test]
async fn remove_session_from_swarm_salvages_running_assignments() {
    let swarm_members = Arc::new(RwLock::new(HashMap::new()));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["coord".to_string(), "worker".to_string()]),
    )])));
    let swarm_coordinators = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        "coord".to_string(),
    )])));
    let swarm_plans = running_plan_assigned_to("worker", None);
    let (coord, _coord_rx) = swarm_member("coord", "coordinator", false);
    let (worker, _worker_rx) = swarm_member("worker", "agent", true);
    {
        let mut members = swarm_members.write().await;
        members.insert("coord".to_string(), coord);
        members.insert("worker".to_string(), worker);
    }

    remove_session_from_swarm(
        "worker",
        "swarm-1",
        &swarm_members,
        &swarms_by_id,
        &swarm_coordinators,
        &swarm_plans,
    )
    .await;

    let plans = swarm_plans.read().await;
    let plan = plans.get("swarm-1").expect("plan");
    assert_eq!(plan.items[0].status, "queued");
    assert_eq!(plan.items[0].assigned_to, None);
}

#[tokio::test]
async fn staleness_sweep_salvages_tasks_of_vanished_assignee() {
    // The assignee is not a swarm member at all (zombie left over from a
    // previous process): no grace period applies and the sweep must
    // requeue its running task.
    let swarm_members = Arc::new(RwLock::new(HashMap::new()));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        HashSet::from(["coord".to_string()]),
    )])));
    let swarm_coordinators = Arc::new(RwLock::new(HashMap::from([(
        "swarm-1".to_string(),
        "coord".to_string(),
    )])));
    let swarm_plans = running_plan_assigned_to("ghost", None);
    // Give the task a fresh heartbeat so the first sweep phase does not
    // interfere; the salvage phase must still fire on the dead assignee.
    {
        let mut plans = swarm_plans.write().await;
        let plan = plans.get_mut("swarm-1").expect("plan");
        let progress = plan.task_progress.get_mut("task-1").expect("progress");
        progress.last_heartbeat_unix_ms = Some(now_unix_ms());
    }
    let (coord, _coord_rx) = swarm_member("coord", "coordinator", false);
    swarm_members
        .write()
        .await
        .insert("coord".to_string(), coord);

    refresh_swarm_task_staleness(
        &swarm_members,
        &swarms_by_id,
        &swarm_plans,
        &swarm_coordinators,
    )
    .await;

    let plans = swarm_plans.read().await;
    let plan = plans.get("swarm-1").expect("plan");
    assert_eq!(plan.items[0].status, "queued");
    assert_eq!(plan.items[0].assigned_to, None);
}
