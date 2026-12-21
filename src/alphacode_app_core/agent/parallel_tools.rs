//! Parallel execution of independent read-only tool calls.
//!
//! Both the headless and streaming turn loops share this scheduler.
//!
//! This module partitions a batch of tool calls into consecutive runs of
//! [`ToolExecutionClass::ReadOnly`] tools and executes each maximal run
//! concurrently, capped at `PARALLEL_READ_ONLY_CAP` permits. Mutating,
//! exclusive, background, and external-effect calls remain serialized and
//! preserve their original ordering. Results are assembled in the original
//! call order regardless of completion order, because some providers
//! (Anthropic in particular) are stricter about result ordering matching
//! call ordering.

use crate::alphacode_message_types::ToolCall;
use crate::alphacode_tool_core::ToolExecutionClass;
use std::sync::{Arc, OnceLock};

/// Default maximum number of read-only tools that may execute concurrently
/// within a single batch. Bounded fan-out reduces latency on read-heavy
/// turns while preserving result order. The `batch` tool draws from the
/// same process-wide permit budget (see [`process_read_only_semaphore`]),
/// so concurrent workers cannot multiply the fan-out by stacking batches.
pub const PARALLEL_READ_ONLY_CAP: usize = 16;

/// Environment override for [`PARALLEL_READ_ONLY_CAP`]
/// (`ALPHACODE_PARALLEL_READ_ONLY_CAP`).
pub const PARALLEL_READ_ONLY_CAP_ENV: &str = "ALPHACODE_PARALLEL_READ_ONLY_CAP";

/// Hard bounds for the configured cap: at least one permit (a zero cap
/// would deadlock a parallel run) and a ceiling that keeps a single batch
/// from spawning an unbounded task set.
pub const PARALLEL_READ_ONLY_CAP_MIN: usize = 1;
pub const PARALLEL_READ_ONLY_CAP_MAX: usize = 64;

static PROCESS_READ_ONLY_SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

/// Resolve the effective parallel read-only cap from an optional raw
/// override. Pure, so the parsing rules are testable without touching the
/// process environment.
pub fn parse_parallel_read_only_cap(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|n| n.clamp(PARALLEL_READ_ONLY_CAP_MIN, PARALLEL_READ_ONLY_CAP_MAX))
        .unwrap_or(PARALLEL_READ_ONLY_CAP)
}

/// The effective parallel read-only cap for this process: the
/// `ALPHACODE_PARALLEL_READ_ONLY_CAP` override when set and valid, else
/// [`PARALLEL_READ_ONLY_CAP`]. The shared permit budget reads this value once,
/// on the first parallel run, so set the override before starting Alphacode.
pub fn parallel_read_only_cap() -> usize {
    parse_parallel_read_only_cap(std::env::var(PARALLEL_READ_ONLY_CAP_ENV).ok().as_deref())
}

/// A single process-wide read-only budget shared by headless turns, streaming
/// turns, `batch` read-only groups, and simultaneous sessions. Initialize it
/// from the environment once so one process cannot multiply its configured
/// connection fan-out by the number of active sessions or stacked batches.
pub(crate) fn process_read_only_semaphore() -> Arc<tokio::sync::Semaphore> {
    Arc::clone(
        PROCESS_READ_ONLY_SEMAPHORE
            .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(parallel_read_only_cap()))),
    )
}

/// A tool task belongs to its awaiting turn until ownership is explicitly
/// transferred to the background runner. Dropping a plain JoinHandle would
/// detach it, allowing cancelled turns to leave untracked tool work behind.
pub(super) struct OwnedToolTask<T> {
    handle: tokio::task::JoinHandle<T>,
    guard: AbortToolTask,
}

struct AbortToolTask {
    handle: tokio::task::AbortHandle,
    armed: bool,
}

impl Drop for AbortToolTask {
    fn drop(&mut self) {
        if self.armed {
            self.handle.abort();
        }
    }
}

impl<T> OwnedToolTask<T> {
    pub(super) fn new(handle: tokio::task::JoinHandle<T>) -> Self {
        Self {
            guard: AbortToolTask {
                handle: handle.abort_handle(),
                armed: true,
            },
            handle,
        }
    }

    pub(super) fn abort(&self) {
        self.handle.abort();
    }

    pub(super) fn into_inner(mut self) -> tokio::task::JoinHandle<T> {
        // Disarm cancellation before transferring the always-present handle.
        self.guard.armed = false;
        self.handle
    }
}

impl<T> std::future::Future for OwnedToolTask<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::future::Future::poll(std::pin::Pin::new(&mut self.get_mut().handle), cx)
    }
}

/// A single tool call awaiting execution, with its original position in the
/// batch preserved so results can be reassembled in order.
#[derive(Clone, Debug)]
pub struct PendingToolCall {
    pub index: usize,
    pub call: ToolCall,
}

/// Partition `calls` into consecutive runs. Each run is either:
/// - `Parallel`: a maximal run of `ReadOnly` tools (length >= 2).
/// - `Serial`: a single non-ReadOnly call, or a run of length 1.
///
/// Runs of length 1 are never parallelized even if ReadOnly, because the
/// overhead of spawning a task for a single call is higher than executing
/// it inline.
pub struct ExecutionPlan {
    pub runs: Vec<Run>,
}

#[derive(Clone, Debug)]
pub enum Run {
    /// Two or more ReadOnly calls that may execute concurrently.
    Parallel(Vec<PendingToolCall>),
    /// One or more calls that must execute sequentially in this order.
    Serial(Vec<PendingToolCall>),
}

impl ExecutionPlan {
    /// Build an execution plan from a slice of tool calls.
    pub fn build(calls: &[ToolCall], classes: &[ToolExecutionClass]) -> ExecutionPlan {
        Self::build_indexed(calls.iter().enumerate(), classes)
    }

    /// Keep source indices when validation or SDK results remove calls.
    pub(super) fn build_indexed<'a>(
        calls: impl ExactSizeIterator<Item = (usize, &'a ToolCall)>,
        classes: &[ToolExecutionClass],
    ) -> ExecutionPlan {
        // One class per scheduled call is the caller's contract, but a
        // mismatch must never panic a live turn: schedule the common
        // prefix (the `zip` below truncates to the shorter side) and log
        // what was dropped so the caller bug stays visible.
        if calls.len() != classes.len() {
            crate::logging::warn(&format!(
                "execution plan class/call mismatch: {} calls, {} classes; \
                 scheduling only the first {}",
                calls.len(),
                classes.len(),
                calls.len().min(classes.len())
            ));
        }
        let mut runs = Vec::new();
        let mut calls = calls.zip(classes).peekable();
        while let Some(((index, call), class)) = calls.next() {
            let parallel = *class == ToolExecutionClass::ReadOnly;
            let mut group = vec![PendingToolCall {
                index,
                call: call.clone(),
            }];
            while let Some(((index, call), _)) =
                calls.next_if(|(_, next)| (**next == ToolExecutionClass::ReadOnly) == parallel)
            {
                group.push(PendingToolCall {
                    index,
                    call: call.clone(),
                });
            }
            runs.push(if parallel && group.len() > 1 {
                Run::Parallel(group)
            } else {
                Run::Serial(group)
            });
        }
        ExecutionPlan { runs }
    }

    /// Total number of tool calls covered by this plan.
    pub fn total_calls(&self) -> usize {
        self.runs
            .iter()
            .map(|r| match r {
                Run::Parallel(v) => v.len(),
                Run::Serial(v) => v.len(),
            })
            .sum()
    }

    /// Whether the plan actually parallelizes anything.
    pub fn has_parallel_runs(&self) -> bool {
        self.runs.iter().any(|r| matches!(r, Run::Parallel(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_message_types::ToolCall;

    struct DroppedTask(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for DroppedTask {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }

    #[tokio::test]
    async fn dropping_turn_owned_task_aborts_its_future() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let task = OwnedToolTask::new(tokio::spawn(async move {
            let _guard = DroppedTask(Some(dropped_tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        }));
        started_rx.await.unwrap();
        drop(task);
        tokio::time::timeout(std::time::Duration::from_secs(1), dropped_rx)
            .await
            .expect("cancelled turn must not detach its owned task")
            .unwrap();
    }

    #[tokio::test]
    async fn explicit_background_transfer_preserves_task_until_new_owner_cancels() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, mut dropped_rx) = tokio::sync::oneshot::channel();
        let task = OwnedToolTask::new(tokio::spawn(async move {
            let _guard = DroppedTask(Some(dropped_tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        }));
        let handle = task.into_inner();
        started_rx.await.unwrap();
        assert!(matches!(
            dropped_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        handle.abort();
        assert!(handle.await.unwrap_err().is_cancelled());
        dropped_rx.await.unwrap();
    }

    #[test]
    fn read_only_permit_budget_is_shared_process_wide() {
        let first = process_read_only_semaphore();
        let second = process_read_only_semaphore();
        assert!(Arc::ptr_eq(&first, &second));
    }

    fn make_call(name: &str, id: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            input: serde_json::json!({}),
            intent: None,
            thought_signature: None,
        }
    }

    #[test]
    fn parallel_run_of_readonly_tools() {
        let calls = vec![
            make_call("read", "1"),
            make_call("read", "2"),
            make_call("read", "3"),
        ];
        let classes = vec![
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::ReadOnly,
        ];
        let plan = ExecutionPlan::build(&calls, &classes);
        assert_eq!(plan.runs.len(), 1);
        assert!(matches!(&plan.runs[0], Run::Parallel(v) if v.len() == 3));
    }

    #[test]
    fn filtered_calls_keep_their_original_positions() {
        let calls = [
            make_call("read", "a"),
            make_call("read", "b"),
            make_call("write", "c"),
        ];
        let classes = [
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::Mutating,
        ];
        let plan = ExecutionPlan::build_indexed([0, 2, 5].into_iter().zip(&calls), &classes);
        assert!(matches!(&plan.runs[0], Run::Parallel(v) if v[0].index == 0 && v[1].index == 2));
        assert!(matches!(&plan.runs[1], Run::Serial(v) if v[0].index == 5));
    }

    #[test]
    fn mixed_run_partitions_correctly() {
        let calls = vec![
            make_call("read", "1"),
            make_call("read", "2"),
            make_call("write", "3"),
            make_call("bash", "4"),
            make_call("ls", "5"),
        ];
        let classes = vec![
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::Mutating,
            ToolExecutionClass::Mutating,
            ToolExecutionClass::ReadOnly,
        ];
        let plan = ExecutionPlan::build(&calls, &classes);
        assert_eq!(plan.runs.len(), 3);
        assert!(matches!(&plan.runs[0], Run::Parallel(v) if v.len() == 2));
        assert!(matches!(&plan.runs[1], Run::Serial(v) if v.len() == 2));
        assert!(matches!(&plan.runs[2], Run::Serial(v) if v.len() == 1));
    }

    #[test]
    fn single_readonly_is_serial() {
        let calls = vec![make_call("read", "1")];
        let classes = vec![ToolExecutionClass::ReadOnly];
        let plan = ExecutionPlan::build(&calls, &classes);
        assert_eq!(plan.runs.len(), 1);
        assert!(matches!(&plan.runs[0], Run::Serial(_)));
    }

    #[test]
    fn cap_parse_defaults_and_clamps() {
        assert_eq!(parse_parallel_read_only_cap(None), PARALLEL_READ_ONLY_CAP);
        assert_eq!(
            parse_parallel_read_only_cap(Some("")),
            PARALLEL_READ_ONLY_CAP
        );
        assert_eq!(
            parse_parallel_read_only_cap(Some("abc")),
            PARALLEL_READ_ONLY_CAP
        );
        assert_eq!(parse_parallel_read_only_cap(Some(" 24 ")), 24);
        assert_eq!(
            parse_parallel_read_only_cap(Some("0")),
            PARALLEL_READ_ONLY_CAP_MIN
        );
        assert_eq!(
            parse_parallel_read_only_cap(Some("100000")),
            PARALLEL_READ_ONLY_CAP_MAX
        );
    }

    #[test]
    fn class_call_mismatch_truncates_instead_of_panicking() {
        // Fewer classes than calls: only the classified prefix is
        // scheduled; the unclassified tail is skipped, not panicked on.
        let calls = vec![
            make_call("read", "1"),
            make_call("read", "2"),
            make_call("write", "3"),
        ];
        let classes = vec![ToolExecutionClass::ReadOnly, ToolExecutionClass::ReadOnly];
        let plan = ExecutionPlan::build(&calls, &classes);
        assert_eq!(plan.total_calls(), 2);
        assert!(matches!(&plan.runs[0], Run::Parallel(v) if v.len() == 2));

        // More classes than calls: surplus classes are ignored.
        let classes = vec![
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::ReadOnly,
            ToolExecutionClass::Mutating,
            ToolExecutionClass::Mutating,
        ];
        let plan = ExecutionPlan::build(&calls, &classes);
        assert_eq!(plan.total_calls(), 3);

        // No classes at all: empty plan, still no panic.
        let plan = ExecutionPlan::build(&calls, &[]);
        assert!(plan.runs.is_empty());
    }

    #[test]
    fn empty_input_yields_empty_plan() {
        let calls: Vec<ToolCall> = vec![];
        let classes: Vec<ToolExecutionClass> = vec![];
        let plan = ExecutionPlan::build(&calls, &classes);
        assert!(plan.runs.is_empty());
        assert!(!plan.has_parallel_runs());
    }
}
