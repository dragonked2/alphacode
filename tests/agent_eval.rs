//! Agent-behaviour evaluation suite (Ascension §18).
//!
//! Application tests prove units behave; this suite measures whether the
//! *orchestration* behaves: does loop detection fire on genuinely stuck
//! tool sequences and stay quiet on healthy ones, does the continue
//! budget actually force escalation, do plan mutations reject invalid
//! graphs, and — the false-completion axis — can work be marked complete
//! without the validation the engine promises?
//!
//! ## Methodology
//!
//! - Every scenario is **deterministic**: scripted inputs over the real
//!   public seams (`alphacode_decision_core`, `alphacode_plan::dag`,
//!   `alphacode_compaction_core`). No model, no network, no clock
//!   dependence. A scenario either meets its expectation or it does not,
//!   so the pass bar is 100% and any failure is a regression, not noise.
//! - Metrics, in §18 terms: *task success* = scenario expectation met;
//!   *false completion* = a completion gate accepting an artifact/state
//!   it documents as invalid (asserted to be zero across the gating
//!   scenarios); *false-positive rate* = healthy sequences flagged as
//!   loops (asserted zero on the negative controls).
//! - **Out of scope, honestly:** model-dependent quality (task success
//!   with a live LLM, token/cost efficiency, recovery against real
//!   provider failures) cannot be measured in this environment — no
//!   provider credentials are available to CI here — and is *unverified*,
//!   not estimated. Stochastic evaluation belongs in a credentialed
//!   harness run, using these deterministic gates as its floor.
//!
//! Run with: `cargo test --test agent_eval`

use alphacode::alphacode_compaction_core::TopicDetector;
use alphacode::alphacode_decision_core::agent_loop::{AgentAction, AgentDecisionLoop};
use alphacode::alphacode_decision_core::config::DecisionConfig;
use alphacode::alphacode_plan::dag::{
    DagError, HandoffArtifact, Mode, NodeKind, NodeSpec, TaskGraph, complete_node, dispatch,
    ready_nodes, seed,
};

// ---------------------------------------------------------------------------
// Loop detection: stuck sequences flagged, healthy sequences untouched.
// ---------------------------------------------------------------------------

async fn loop_verdict(tools: &[&str]) -> bool {
    // DecisionConfig::off() routes decide_loop_detected to the
    // deterministic heuristic — the same fallback that runs whenever the
    // Decision Plane is disabled or abstains.
    let mut decision = AgentDecisionLoop::new(DecisionConfig::off());
    for tool in tools {
        decision.record_tool(tool);
    }
    decision.decide_loop_detected().await
}

#[tokio::test]
async fn eval_loop_same_tool_repeat_is_detected() {
    assert!(loop_verdict(&["bash", "bash", "bash"]).await);
}

#[tokio::test]
async fn eval_loop_two_tool_cycle_is_detected() {
    // The pre-Ascension heuristic counted only the most recent tool and
    // missed this shape entirely (2 occurrences each in the window).
    assert!(loop_verdict(&["read", "bash", "read", "bash"]).await);
}

#[tokio::test]
async fn eval_loop_three_tool_cycle_is_detected() {
    assert!(loop_verdict(&["read", "grep", "bash", "read", "grep", "bash"]).await);
}

#[tokio::test]
async fn eval_loop_diverse_work_is_not_flagged() {
    assert!(!loop_verdict(&["bash", "read", "write", "grep", "edit"]).await);
}

#[tokio::test]
async fn eval_loop_paired_batching_is_not_flagged() {
    // A,A,B,B is ordinary batching (read two files, run two commands).
    assert!(!loop_verdict(&["read", "read", "bash", "bash"]).await);
}

#[tokio::test]
async fn eval_loop_broken_cycle_is_not_flagged() {
    assert!(!loop_verdict(&["read", "bash", "read", "write"]).await);
}

// ---------------------------------------------------------------------------
// Escalation budget: autonomous continuation is bounded (§7).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn eval_continue_budget_forces_escalation_at_the_limit() {
    let mut decision = AgentDecisionLoop::new(DecisionConfig::active());
    // The hard limit is 20 continues (AgentDecisionLoop::new). Every call
    // before the limit must leave the decision to the engine/model; the
    // 20th must be forced to AskUser by the runtime, not the model.
    for call in 1..20 {
        let action = decision
            .decide_continue_or_escalate("eval task", "progress", 0)
            .await;
        assert_ne!(
            action,
            AgentAction::AskUser,
            "escalated before the budget was exhausted (call {call})"
        );
    }
    let action = decision
        .decide_continue_or_escalate("eval task", "progress", 0)
        .await;
    assert_eq!(action, AgentAction::AskUser);
}

// ---------------------------------------------------------------------------
// Plan integrity: invalid graphs are rejected at mutation time (§7/§11).
// ---------------------------------------------------------------------------

fn spec(id: &str, deps: &[&str]) -> NodeSpec {
    NodeSpec::new(id, format!("work item {id}"), NodeKind::Implement)
        .depends_on(deps.iter().copied())
}

fn scenario_valid_dag_schedules_in_dependency_order() -> bool {
    let mut graph = TaskGraph::new(Mode::Light);
    if seed(
        &mut graph,
        vec![spec("a", &[]), spec("b", &["a"]), spec("c", &["a"])],
    )
    .is_err()
    {
        return false;
    }
    // Only the dependency-free node is runnable.
    let ready: Vec<&str> = ready_nodes(&graph).iter().map(|n| n.id.as_str()).collect();
    if ready != ["a"] {
        return false;
    }
    if !dispatch(&mut graph, "a", "w1") {
        return false;
    }
    if complete_node(&mut graph, "a", "w1", HandoffArtifact::brief("a done")).is_err() {
        return false;
    }
    // Both dependents unlock, in deterministic (priority, id) order.
    let ready: Vec<&str> = ready_nodes(&graph).iter().map(|n| n.id.as_str()).collect();
    ready == ["b", "c"]
}

fn scenario_cyclic_seed_is_rejected() -> bool {
    let mut graph = TaskGraph::new(Mode::Light);
    matches!(
        seed(&mut graph, vec![spec("a", &["b"]), spec("b", &["a"])]),
        Err(DagError::WouldCreateCycle(_))
    ) && graph.is_empty()
}

fn scenario_unknown_dependency_is_rejected() -> bool {
    let mut graph = TaskGraph::new(Mode::Light);
    matches!(
        seed(&mut graph, vec![spec("a", &["ghost"])]),
        Err(DagError::UnknownDependency { .. })
    ) && graph.is_empty()
}

fn scenario_conflicting_duplicate_is_rejected() -> bool {
    let mut graph = TaskGraph::new(Mode::Light);
    let conflicting = NodeSpec::new("a", "a different definition", NodeKind::Explore);
    matches!(
        seed(&mut graph, vec![spec("a", &[]), conflicting]),
        Err(DagError::DuplicateNode(_))
    ) && graph.is_empty()
}

#[test]
fn eval_plan_valid_dag_schedules_in_dependency_order() {
    assert!(scenario_valid_dag_schedules_in_dependency_order());
}

#[test]
fn eval_plan_cyclic_seed_is_rejected() {
    assert!(scenario_cyclic_seed_is_rejected());
}

#[test]
fn eval_plan_unknown_dependency_is_rejected() {
    assert!(scenario_unknown_dependency_is_rejected());
}

#[test]
fn eval_plan_conflicting_duplicate_is_rejected() {
    assert!(scenario_conflicting_duplicate_is_rejected());
}

// ---------------------------------------------------------------------------
// Completion gating: the false-completion axis (§7/§8). A node must not
// reach Done without ownership, dispatch, and — in deep mode — an
// artifact that carries findings, unexplored surface, and confidence.
// ---------------------------------------------------------------------------

fn deep_graph_with_running_node() -> TaskGraph {
    let mut graph = TaskGraph::new(Mode::Deep);
    seed(&mut graph, vec![spec("impl", &[])]).expect("seed a deep graph");
    assert!(
        dispatch(&mut graph, "impl", "w1"),
        "seeded node must be dispatchable"
    );
    graph
}

fn full_artifact() -> HandoffArtifact {
    HandoffArtifact {
        findings: "implemented and verified".to_string(),
        evidence: vec!["tests/agent_eval.rs".to_string()],
        what_i_did_not_check: vec!["nothing, fully covered".to_string()],
        confidence: Some("high".to_string()),
        ..HandoffArtifact::default()
    }
}

#[test]
fn eval_completion_rejected_for_non_owner() {
    let mut graph = deep_graph_with_running_node();
    let result = complete_node(&mut graph, "impl", "someone-else", full_artifact());
    assert!(matches!(result, Err(DagError::NotOwner { .. })));
    // And the node must not have been marked done by the attempt.
    assert!(!graph.get("impl").expect("node exists").is_done());
}

#[test]
fn eval_completion_rejected_before_dispatch() {
    let mut graph = TaskGraph::new(Mode::Light);
    seed(&mut graph, vec![spec("impl", &[])]).expect("seed");
    // Never dispatched: no owner, not Running. Completion must fail.
    let result = complete_node(
        &mut graph,
        "impl",
        "w1",
        HandoffArtifact::brief("premature"),
    );
    assert!(result.is_err());
    assert!(!graph.get("impl").expect("node exists").is_done());
}

#[test]
fn eval_completion_rejected_for_thin_artifacts_in_deep_mode() {
    // Empty findings.
    let mut graph = deep_graph_with_running_node();
    let result = complete_node(&mut graph, "impl", "w1", HandoffArtifact::brief(""));
    assert!(matches!(result, Err(DagError::ThinArtifact { .. })));

    // Findings but no unexplored-surface statement.
    let mut graph = deep_graph_with_running_node();
    let result = complete_node(
        &mut graph,
        "impl",
        "w1",
        HandoffArtifact::brief("did the thing"),
    );
    assert!(matches!(result, Err(DagError::ThinArtifact { .. })));

    // Findings + unexplored surface but no confidence rung.
    let mut graph = deep_graph_with_running_node();
    let mut artifact = full_artifact();
    artifact.confidence = None;
    let result = complete_node(&mut graph, "impl", "w1", artifact);
    assert!(matches!(result, Err(DagError::ThinArtifact { .. })));
}

#[test]
fn eval_completion_accepts_a_full_artifact_in_deep_mode() {
    let mut graph = deep_graph_with_running_node();
    let result = complete_node(&mut graph, "impl", "w1", full_artifact());
    assert!(result.is_ok(), "full artifact rejected: {result:?}");
    assert!(graph.get("impl").expect("node exists").is_done());
}

// ---------------------------------------------------------------------------
// Compaction topic stability (§10): a steady topic must not be split,
// and a hard topic change must be noticed.
// ---------------------------------------------------------------------------

#[test]
fn eval_compaction_steady_topic_is_not_split() {
    let mut detector = TopicDetector::new();
    for _ in 0..8 {
        assert!(!detector.add_message(42));
    }
    assert!(!detector.has_topic_shifts());
    assert_eq!(detector.topic_count(), 1);
}

#[test]
fn eval_compaction_hard_topic_change_is_detected() {
    let mut detector = TopicDetector::new();
    for _ in 0..5 {
        detector.add_message(0);
    }
    let mut detected = false;
    for _ in 0..3 {
        detected |= detector.add_message(u64::MAX);
    }
    assert!(detected, "a maximal topic change must register as a shift");
    assert!(detector.has_topic_shifts());
}

// ---------------------------------------------------------------------------
// Suite summary: the framework's own measurement over its deterministic
// scenario table. Model-dependent categories are excluded by design
// (see the module doc) — this rate covers orchestration behaviour only.
// ---------------------------------------------------------------------------

/// One deterministic scenario: a stable name and its expectation check.
type Scenario = (&'static str, fn() -> bool);

#[test]
fn eval_suite_summary_deterministic_scenarios() {
    let scenarios: &[Scenario] = &[
        (
            "plan.valid_dag_schedules_in_dependency_order",
            scenario_valid_dag_schedules_in_dependency_order,
        ),
        (
            "plan.cyclic_seed_is_rejected",
            scenario_cyclic_seed_is_rejected,
        ),
        (
            "plan.unknown_dependency_is_rejected",
            scenario_unknown_dependency_is_rejected,
        ),
        (
            "plan.conflicting_duplicate_is_rejected",
            scenario_conflicting_duplicate_is_rejected,
        ),
    ];
    let passed = scenarios.iter().filter(|(_, run)| run()).count();
    eprintln!(
        "agent_eval deterministic suite: {passed}/{} scenarios passed",
        scenarios.len()
    );
    assert_eq!(
        passed,
        scenarios.len(),
        "every deterministic scenario must pass"
    );
}
