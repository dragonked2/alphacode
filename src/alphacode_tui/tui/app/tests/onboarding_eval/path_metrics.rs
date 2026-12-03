//! Path metrics.
use super::*;

pub(super) fn classify_phase_surface(phase: &OnboardingPhase) -> ScreenSurface {
    match phase {
        OnboardingPhase::Login { .. } => ScreenSurface::WelcomeBody,
        OnboardingPhase::LoginOpenAi { .. } => ScreenSurface::WelcomeBody,
        OnboardingPhase::ContinuePrompt { .. } => ScreenSurface::WelcomeBody,
        OnboardingPhase::Suggestions => ScreenSurface::WelcomeBody,
        OnboardingPhase::StartChoice { .. } => ScreenSurface::PickerOverlay,
        // ModelSelect immediately auto-advances; it never rests on screen.
        OnboardingPhase::ModelSelect => ScreenSurface::Transient,
        OnboardingPhase::Done => ScreenSurface::Terminal,
    }
}

/// Every `OnboardingPhase` variant, used to assert screen coverage. Kept in
/// sync with the enum by the same wildcard-free discipline as the classifier.
pub(super) fn all_onboarding_phases() -> Vec<(&'static str, OnboardingPhase)> {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;
    let now = std::time::Instant::now();
    let review = ImportReview::new(vec![
        ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
        ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
    ])
    .unwrap();
    vec![
        ("Login{import}", OnboardingPhase::Login { import: Some(review) }),
        ("Login{recovery}", OnboardingPhase::Login { import: None }),
        ("LoginOpenAi", OnboardingPhase::LoginOpenAi { yes_highlighted: true }),
        ("ModelSelect", OnboardingPhase::ModelSelect),
        (
            "ContinuePrompt",
            OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: now,
            },
        ),
        (
            "StartChoice",
            OnboardingPhase::StartChoice { shown_at: now },
        ),
        ("Suggestions", OnboardingPhase::Suggestions),
        ("Done", OnboardingPhase::Done),
    ]
}

pub(super) fn entry_paths() -> Vec<Path> {
    vec![
        Path {
            name: "Fresh install, no detected logins (accept OpenAI)",
            weight: 0.40,
            reaches_ready: true,
            steps: vec![
                Step { phase: "LoginOpenAi", keystrokes: 1, is_decision: true, external_boundary: true },
                Step { phase: "StartChoice", keystrokes: 1, is_decision: true, external_boundary: false },
            ],
        },
        Path {
            name: "Fresh install, decline login (defer to /login)",
            weight: 0.10,
            reaches_ready: false,
            steps: vec![
                Step { phase: "LoginOpenAi", keystrokes: 1, is_decision: true, external_boundary: false },
                Step { phase: "Done", keystrokes: 0, is_decision: false, external_boundary: false },
            ],
        },
        Path {
            name: "Fresh install, import 1 detected login",
            weight: 0.20,
            reaches_ready: true,
            steps: vec![
                Step { phase: "Login{import}", keystrokes: 1, is_decision: true, external_boundary: false },
                Step { phase: "StartChoice", keystrokes: 1, is_decision: true, external_boundary: false },
            ],
        },
        Path {
            name: "Fresh install, import 2 detected logins",
            weight: 0.10,
            reaches_ready: true,
            steps: vec![
                // Single-screen checkbox list, all pre-checked: one Enter imports
                // every detected login at once (no per-candidate page).
                Step { phase: "Login{import}", keystrokes: 1, is_decision: true, external_boundary: false },
                Step { phase: "StartChoice", keystrokes: 1, is_decision: true, external_boundary: false },
            ],
        },
        Path {
            name: "Already authenticated at startup",
            weight: 0.20,
            reaches_ready: true,
            steps: vec![
                Step { phase: "StartChoice", keystrokes: 1, is_decision: true, external_boundary: false },
            ],
        },
    ]
}

pub(super) fn path_metrics(path: &Path) -> PathMetrics {
    PathMetrics {
        keystrokes: path.steps.iter().map(|s| s.keystrokes).sum(),
        decisions: path.steps.iter().filter(|s| s.is_decision).count() as u32,
        screens: path.steps.len() as u32,
        external_boundaries: path.steps.iter().filter(|s| s.external_boundary).count() as u32,
        reaches_ready: path.reaches_ready,
    }
}

/// Tier 1 score for a path, 0..=100. Penalize keystrokes, decisions, and extra
/// screens; reward reaching a ready state. The weights are deliberately simple
/// and transparent so the number is explainable.
pub(super) fn tier1_path_score(m: &PathMetrics) -> f64 {
    tier1_path_score_w(m, &Tier1Weights::default())
}

pub(super) fn tier1_path_score_w(m: &PathMetrics, w: &Tier1Weights) -> f64 {
    let mut score = 100.0;
    score -= (m.keystrokes as f64) * w.per_keystroke;
    score -= (m.decisions as f64) * w.per_decision;
    score -= (m.screens.saturating_sub(1) as f64) * w.per_extra_screen;
    if !m.reaches_ready {
        score -= w.not_ready;
    }
    score.clamp(0.0, 100.0)
}

/// Anti-drift map: every real phase lands on exactly one graph node. No `_`
/// arm, so a new `OnboardingPhase` variant fails to compile here until placed.
pub(super) fn phase_to_node(phase: &OnboardingPhase) -> GraphNode {
    match phase {
        OnboardingPhase::LoginOpenAi { .. } => GraphNode::LoginOpenAi,
        OnboardingPhase::Login { import: Some(_) } => GraphNode::LoginImport,
        OnboardingPhase::Login { import: None } => GraphNode::LoginRecovery,
        OnboardingPhase::ModelSelect => GraphNode::ModelSelect,
        OnboardingPhase::ContinuePrompt { .. } => GraphNode::ContinuePrompt,
        OnboardingPhase::StartChoice { .. } => GraphNode::StartChoice,
        OnboardingPhase::Suggestions => GraphNode::Suggestions,
        OnboardingPhase::Done => GraphNode::Done,
    }
}

pub(super) fn node_props(n: GraphNode) -> NodeProps {
    use GraphNode::*;
    match n {
        Start => NodeProps { is_decision: false, has_default: false, is_ready: false, is_terminal: false },
        // Forced Yes/No: there is no timeout default on the OpenAI sign-in prompt.
        LoginOpenAi => NodeProps { is_decision: true, has_default: false, is_ready: false, is_terminal: false },
        // Import review returns to manual sign-in on DECISION_TIMEOUT.
        LoginImport => NodeProps { is_decision: true, has_default: true, is_ready: false, is_terminal: false },
        // Recovery fallback: a single Enter opens the provider picker.
        LoginRecovery => NodeProps { is_decision: true, has_default: false, is_ready: false, is_terminal: false },
        // Transient: auto-advances, the user never chooses here.
        ModelSelect => NodeProps { is_decision: false, has_default: true, is_ready: false, is_terminal: false },
        // Continue prompt auto-opens the resume menu on timeout (default Yes).
        ContinuePrompt => NodeProps { is_decision: true, has_default: true, is_ready: false, is_terminal: false },
        // Choosing either action reaches a ready session.
        StartChoice => NodeProps { is_decision: true, has_default: false, is_ready: true, is_terminal: false },
        Suggestions => NodeProps { is_decision: false, has_default: false, is_ready: true, is_terminal: true },
        Done => NodeProps { is_decision: false, has_default: false, is_ready: false, is_terminal: true },
    }
}

/// The authored flow graph. Each edge is a real transition the onboarding code
/// can take. Kept faithful to the entry paths in `entry_paths()` and the real
/// transitions exercised by `onboarding_eval_fidelity_real_transitions`.
pub(super) fn flow_edges() -> Vec<Edge> {
    use GraphNode::*;
    vec![
        // Entry routing from the virtual Start (zero-cost: chosen by detected
        // environment, not by a keystroke).
        Edge { from: Start, to: LoginOpenAi, keystrokes: 0 },
        Edge { from: Start, to: LoginImport, keystrokes: 0 },
        Edge { from: Start, to: ModelSelect, keystrokes: 0 },
        // OpenAI sign-in: Yes -> (browser OAuth) -> Suggestions; No -> Done.
        Edge { from: LoginOpenAi, to: StartChoice, keystrokes: 1 },
        Edge { from: LoginOpenAi, to: Done, keystrokes: 1 },
        // Import review: accept/decline each candidate, then suggestions. A
        // failed/declined import drops to the recovery fallback.
        Edge { from: LoginImport, to: StartChoice, keystrokes: 1 },
        Edge { from: LoginImport, to: LoginRecovery, keystrokes: 1 },
        // Recovery: Enter opens the provider picker, ending at suggestions.
        Edge { from: LoginRecovery, to: StartChoice, keystrokes: 1 },
        // Transient model-select auto-advances with no keystroke.
        Edge { from: ModelSelect, to: StartChoice, keystrokes: 0 },
        // The two actions either enter the normal blank-session suggestions or
        // finish onboarding while launching the suggested review.
        Edge { from: StartChoice, to: Suggestions, keystrokes: 1 },
        Edge { from: StartChoice, to: Done, keystrokes: 1 },
        // Continue prompt: Yes -> resume picker; No -> suggestions.
        Edge { from: ContinuePrompt, to: StartChoice, keystrokes: 1 },
        Edge { from: ContinuePrompt, to: Suggestions, keystrokes: 1 },
    ]
}

/// Dijkstra over keystroke cost: minimum keystrokes from `start` to the nearest
/// node satisfying `is_goal`. Returns None if no goal is reachable.
pub(super) fn min_keystrokes_to<F: Fn(GraphNode) -> bool>(
    start: GraphNode,
    edges: &[Edge],
    is_goal: F,
) -> Option<u32> {
    use std::collections::HashMap;
    let mut best: HashMap<GraphNode, u32> = HashMap::new();
    best.insert(start, 0);
    // Small graph: relax to a fixed point (Bellman-Ford style) instead of a heap.
    let mut changed = true;
    while changed {
        changed = false;
        for e in edges {
            if let Some(&du) = best.get(&e.from) {
                let nd = du + e.keystrokes;
                if best.get(&e.to).map(|&d| nd < d).unwrap_or(true) {
                    best.insert(e.to, nd);
                    changed = true;
                }
            }
        }
    }
    best.iter()
        .filter(|(n, _)| is_goal(**n))
        .map(|(_, &d)| d)
        .min()
}

/// True if the directed flow graph contains no cycle (is a DAG).
pub(super) fn graph_is_acyclic(edges: &[Edge]) -> bool {
    use std::collections::{HashMap, HashSet};
    let mut adj: HashMap<GraphNode, Vec<GraphNode>> = HashMap::new();
    let mut nodes: HashSet<GraphNode> = HashSet::new();
    for e in edges {
        adj.entry(e.from).or_default().push(e.to);
        nodes.insert(e.from);
        nodes.insert(e.to);
    }
    // 0 = unvisited, 1 = on stack, 2 = done.
    let mut state: HashMap<GraphNode, u8> = HashMap::new();
    fn dfs(
        n: GraphNode,
        adj: &std::collections::HashMap<GraphNode, Vec<GraphNode>>,
        state: &mut std::collections::HashMap<GraphNode, u8>,
    ) -> bool {
        state.insert(n, 1);
        if let Some(succ) = adj.get(&n) {
            for &m in succ {
                match state.get(&m).copied().unwrap_or(0) {
                    1 => return false,            // back-edge -> cycle
                    0 => {
                        if !dfs(m, adj, state) {
                            return false;
                        }
                    }
                    _ => {}
                }
            }
        }
        state.insert(n, 2);
        true
    }
    for &n in &nodes {
        if state.get(&n).copied().unwrap_or(0) == 0 && !dfs(n, &adj, &mut state) {
            return false;
        }
    }
    true
}

/// Map an entry path (from `entry_paths`) to its graph entry node, by its first
/// authored step's phase label. Wildcard-free over the known labels.
pub(super) fn entry_node_for(path: &Path) -> GraphNode {
    match path.steps.first().map(|s| s.phase) {
        Some("LoginOpenAi") => GraphNode::LoginOpenAi,
        Some("Login{import}") => GraphNode::LoginImport,
        Some("Login{recovery}") => GraphNode::LoginRecovery,
        Some("Suggestions") => GraphNode::Suggestions,
        Some("StartChoice") => GraphNode::StartChoice,
        Some("ContinuePrompt") => GraphNode::ContinuePrompt,
        // ModelSelect/Done never lead an entry path; default to Start so an
        // unexpected label is conservatively treated as full-path overhead.
        _ => GraphNode::Start,
    }
}

pub(super) fn tier5_metrics() -> Tier5Metrics {
    let edges = flow_edges();
    let paths = entry_paths();

    // ---- min_vs_actual_path: excess keystrokes per ready-reaching path ----
    let mut excess = 0.0;
    let mut latency = 0u32;
    for p in &paths {
        let m = path_metrics(p);
        if !m.reaches_ready {
            continue;
        }
        let entry = entry_node_for(p);
        let min = min_keystrokes_to(entry, &edges, |n| node_props(n).is_ready).unwrap_or(m.keystrokes);
        excess += (m.keystrokes.saturating_sub(min) as f64) * p.weight;

        // first_input_latency: keystrokes spent on steps before the first
        // decision step (a pure intro screen with keystrokes>0 would count).
        let mut pre = 0u32;
        for s in &p.steps {
            if s.is_decision {
                break;
            }
            pre += s.keystrokes;
        }
        latency = latency.max(pre);
    }

    // ---- irreducible_decisions: decision nodes a user must answer ----
    let irreducible = [
        GraphNode::LoginOpenAi,
        GraphNode::LoginImport,
        GraphNode::LoginRecovery,
        GraphNode::ContinuePrompt,
        GraphNode::StartChoice,
    ]
    .into_iter()
    .filter(|&n| {
        let p = node_props(n);
        p.is_decision && !p.has_default
    })
    .count() as u32;

    // ---- dead_end_screens: non-terminal nodes with no outgoing edge ----
    let all_nodes = [
        GraphNode::Start,
        GraphNode::LoginOpenAi,
        GraphNode::LoginImport,
        GraphNode::LoginRecovery,
        GraphNode::ModelSelect,
        GraphNode::ContinuePrompt,
        GraphNode::StartChoice,
        GraphNode::Suggestions,
        GraphNode::Done,
    ];
    let dead_ends = all_nodes
        .into_iter()
        .filter(|&n| {
            let p = node_props(n);
            let has_out = edges.iter().any(|e| e.from == n);
            !p.is_terminal && !has_out
        })
        .count() as u32;

    Tier5Metrics {
        excess_keystrokes: excess,
        first_input_latency: latency,
        irreducible_decisions: irreducible,
        dead_end_screens: dead_ends,
        acyclic: graph_is_acyclic(&edges),
    }
}

pub(super) fn tier5_score(m: &Tier5Metrics) -> f64 {
    tier5_score_w(m, &Tier5Weights::default())
}

pub(super) fn tier5_score_w(m: &Tier5Metrics, w: &Tier5Weights) -> f64 {
    let mut score = 100.0;
    score -= m.excess_keystrokes * w.per_excess_keystroke;
    score -= (m.first_input_latency as f64) * w.per_latency_keystroke;
    score -= (m.irreducible_decisions as f64) * w.per_irreducible_decision;
    score -= (m.dead_end_screens as f64) * w.per_dead_end;
    if !m.acyclic {
        score -= w.has_cycle;
    }
    score.clamp(0.0, 100.0)
}
