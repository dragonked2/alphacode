//! Invariant tests for the task-DAG engine, including a full simulator run that
//! reproduces the worked example in `docs/SWARM_TASK_GRAPH.md` section 9.

use super::sim::{self, WorkerAction};
use super::*;

fn spec(id: &str, kind: NodeKind) -> NodeSpec {
    NodeSpec::new(id, format!("task {id}"), kind)
}

fn dag(mode: Mode, specs: Vec<NodeSpec>) -> TaskGraph {
    let mut g = TaskGraph::new(mode);
    seed(&mut g, specs).expect("seed should succeed");
    g
}

#[path = "tests/input_and_commands.rs"]
mod input_and_commands;

#[path = "tests/task_coordination.rs"]
mod task_coordination;
