//! Parallel execution of independent read-only tool calls.
//!
//! Both the headless and streaming turn loops share this scheduler.
//!
//! This module partitions a batch of tool calls into consecutive runs of
//! [`ToolExecutionClass::ReadOnly`] tools and executes each maximal run
//! concurrently, capped at `PARALLEL_READ_ONLY_CAP` permits **per
//! session**. Mutating, exclusive, background, and external-effect calls
//! remain serialized and preserve their original ordering. Results are
//! assembled in the original call order regardless of completion order,
//! because some providers (Anthropic in particular) are stricter about
//! result ordering matching call ordering.
//!
//! The cap used to be a single process-wide semaphore: eight swarm
//! workers averaged two concurrent reads each, and one busy session
//! starved every other session's breadth work. The budget is now
//! two-level — a per-session semaphore (the cap above, per session)
//! plus a process-wide protective ceiling that scales with the number
//! of live sessions up to a hard maximum — so sessions cannot clobber
//! each other, while total fan-out stays bounded no matter how many
//! sessions a process hosts.

use crate::alphacode_message_types::ToolCall;
use crate::alphacode_tool_core::ToolExecutionClass;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

/// Default maximum number of read-only tools that may execute
/// concurrently **within one session**. Bounded fan-out reduces latency
/// on read-heavy turns while preserving result order. Each live session
/// gets its own budget of this size (see
/// [`session_read_only_semaphore`]); a process-wide protective ceiling
/// scaled by live sessions (see [`process_read_only_ceiling`]) still
/// bounds the total. The `batch` tool draws from the process-wide
/// budget only, so stacked batches cannot multiply fan-out either.
pub const PARALLEL_READ_ONLY_CAP: usize = 16;

/// Environment override for [`PARALLEL_READ_ONLY_CAP`]
/// (`ALPHACODE_PARALLEL_READ_ONLY_CAP`).
pub const PARALLEL_READ_ONLY_CAP_ENV: &str = "ALPHACODE_PARALLEL_READ_ONLY_CAP";

/// Hard bounds for the configured cap: at least one permit (a zero cap
/// would deadlock a parallel run) and a ceiling that keeps a single
/// session from spawning an unbounded task set.
pub const PARALLEL_READ_ONLY_CAP_MIN: usize = 1;
pub const PARALLEL_READ_ONLY_CAP_MAX: usize = 64;

/// Hard maximum for the process-wide protective ceiling, however many
/// sessions are live: eight default-sized session budgets. Beyond this,
/// sessions share the ceiling rather than each adding fan-out — the
/// per-session budget still guarantees no session can take more than
/// its own cap, so sharing at this scale is contention, not clobbering.
pub const PROCESS_READ_ONLY_CEILING_MAX: usize = PARALLEL_READ_ONLY_CAP * 8;

static PROCESS_READ_ONLY_SEMAPHORE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

/// Permits the process semaphore was created/grown to. Tracked
/// separately because a semaphore's available count drops as permits
/// are held; growth decisions need the total, not the remainder.
static PROCESS_READ_ONLY_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Live per-session budgets, held weakly: a session's semaphore exists
/// exactly while some run holds it, so finished sessions prune
/// themselves on the next lookup instead of leaking a registry entry
/// per session for the life of the process. Two concurrent runs of the
/// same session share one budget (the second lookup upgrades the weak
/// reference the first run still holds); a run that starts after the
/// previous one fully drained gets a fresh budget, which is equivalent
/// because no permits were outstanding.
static SESSION_READ_ONLY_SEMAPHORES: LazyLock<
    Mutex<HashMap<String, Weak<tokio::sync::Semaphore>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Resolve the effective parallel read-only cap from an optional raw
/// override. Pure, so the parsing rules are testable without touching the
/// process environment.
pub fn parse_parallel_read_only_cap(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|n| n.clamp(PARALLEL_READ_ONLY_CAP_MIN, PARALLEL_READ_ONLY_CAP_MAX))
        .unwrap_or(PARALLEL_READ_ONLY_CAP)
}

/// The effective per-session parallel read-only cap: the
/// `ALPHACODE_PARALLEL_READ_ONLY_CAP` override when set and valid, else
/// [`PARALLEL_READ_ONLY_CAP`]. A session's budget is sized when its
/// first parallel run starts, so set the override before starting
/// Alphacode.
pub fn parallel_read_only_cap() -> usize {
    parse_parallel_read_only_cap(std::env::var(PARALLEL_READ_ONLY_CAP_ENV).ok().as_deref())
}

/// The process-wide protective ceiling for a given number of live
/// sessions: one per-session cap per live session, hard-capped at
/// [`PROCESS_READ_ONLY_CEILING_MAX`]. Pure, so the scaling rule is
/// testable without touching the shared semaphore.
pub fn process_read_only_ceiling(live_sessions: usize) -> usize {
    parallel_read_only_cap()
        .saturating_mul(live_sessions.max(1))
        .min(PROCESS_READ_ONLY_CEILING_MAX.max(parallel_read_only_cap()))
}

/// The process-wide protective semaphore every parallel read also draws
/// from. It starts at one session's cap and grows (never shrinks) as
/// more sessions go live, up to [`process_read_only_ceiling`]: growth
/// is a high-water mark, because semaphore permits cannot be safely
/// revoked from holders, and a ceiling that once fit eight sessions
/// fitting them again is the protective bound that matters. The
/// `batch` tool draws from this budget alone (its groups are already
/// width-capped per batch), so stacked batches share the same total.
pub(crate) fn process_read_only_semaphore() -> Arc<tokio::sync::Semaphore> {
    Arc::clone(PROCESS_READ_ONLY_SEMAPHORE.get_or_init(|| {
        let cap = parallel_read_only_cap();
        PROCESS_READ_ONLY_TOTAL.store(cap, Ordering::SeqCst);
        Arc::new(tokio::sync::Semaphore::new(cap))
    }))
}

/// Grow the process ceiling to fit `live_sessions`, if it is not there
/// yet. Called whenever a session budget is handed out, which is the
/// moment a session becomes live for scheduling purposes.
fn grow_process_ceiling(live_sessions: usize) {
    let semaphore = process_read_only_semaphore();
    let target = process_read_only_ceiling(live_sessions);
    let mut current = PROCESS_READ_ONLY_TOTAL.load(Ordering::SeqCst);
    while current < target {
        match PROCESS_READ_ONLY_TOTAL.compare_exchange_weak(
            current,
            target,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {
                semaphore.add_permits(target - current);
                return;
            }
            Err(actual) => current = actual,
        }
    }
}

/// One session's read-only permit budget: [`parallel_read_only_cap`]
/// permits, shared by every concurrent run of that session and by no
/// other session. Handing a budget out also grows the process-wide
/// protective ceiling to cover the now-live session count.
pub(crate) fn session_read_only_semaphore(session_id: &str) -> Arc<tokio::sync::Semaphore> {
    let (semaphore, live_sessions) = {
        let mut sessions = SESSION_READ_ONLY_SEMAPHORES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Prune drained sessions so the live count (and the map) tracks
        // sessions actually holding a budget, not every session ever.
        sessions.retain(|_, budget| budget.strong_count() > 0);
        let semaphore = match sessions.get(session_id).and_then(Weak::upgrade) {
            Some(existing) => existing,
            None => {
                let created = Arc::new(tokio::sync::Semaphore::new(parallel_read_only_cap()));
                sessions.insert(session_id.to_string(), Arc::downgrade(&created));
                created
            }
        };
        let live_sessions = sessions.len();
        (semaphore, live_sessions)
    };
    grow_process_ceiling(live_sessions);
    semaphore
}

/// Permits for one parallel read-only call: its session budget plus the
/// process protective ceiling, held for the call's duration. Session
/// first, then process: a session's queued calls hold only its own
/// budget while waiting for process room, so they cannot starve other
/// sessions of theirs, and process holders always make progress, so
/// the pair cannot deadlock.
pub(crate) struct ReadOnlyPermits {
    _session: tokio::sync::OwnedSemaphorePermit,
    _process: tokio::sync::OwnedSemaphorePermit,
}

/// Acquire both permits for one read-only call, given its session
/// budget from [`session_read_only_semaphore`] (resolved once per run
/// and cloned into each spawned call).
pub(crate) async fn acquire_read_only_permits(
    session_budget: Arc<tokio::sync::Semaphore>,
) -> ReadOnlyPermits {
    // Both semaphores are created by this module and never closed, so
    // `acquire_owned` waits rather than fails; the loops only guard the
    // impossible closed case without a panic (the crate denies
    // `expect` outside tests).
    let session = loop {
        match Arc::clone(&session_budget).acquire_owned().await {
            Ok(permit) => break permit,
            Err(_) => tokio::task::yield_now().await,
        }
    };
    let process_semaphore = process_read_only_semaphore();
    let process = loop {
        match Arc::clone(&process_semaphore).acquire_owned().await {
            Ok(permit) => break permit,
            Err(_) => tokio::task::yield_now().await,
        }
    };
    ReadOnlyPermits {
        _session: session,
        _process: process,
    }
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
    /// Build an execution plan from a slice of tool calls. Production
    /// callers use [`Self::build_indexed`] to preserve source indices;
    /// this contiguous-index form is the test convenience wrapper.
    #[cfg(test)]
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
    fn process_ceiling_semaphore_is_shared_process_wide() {
        let first = process_read_only_semaphore();
        let second = process_read_only_semaphore();
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn session_budgets_are_per_session_and_shared_within_a_session() {
        // Unique ids: the registry is process state shared with other
        // tests, and budgets live while an `Arc` is held.
        let first = session_read_only_semaphore("budget-test-a");
        let same_session = session_read_only_semaphore("budget-test-a");
        let other_session = session_read_only_semaphore("budget-test-b");
        assert!(
            Arc::ptr_eq(&first, &same_session),
            "concurrent runs of one session share its budget"
        );
        assert!(
            !Arc::ptr_eq(&first, &other_session),
            "different sessions must not share a budget"
        );
        assert_eq!(first.available_permits(), parallel_read_only_cap());
        assert_eq!(other_session.available_permits(), parallel_read_only_cap());
    }

    #[test]
    fn process_ceiling_scales_with_live_sessions_up_to_hard_max() {
        let cap = parallel_read_only_cap();
        assert_eq!(process_read_only_ceiling(0), cap);
        assert_eq!(process_read_only_ceiling(1), cap);
        assert_eq!(process_read_only_ceiling(2), cap * 2);
        assert_eq!(
            process_read_only_ceiling(10_000),
            PROCESS_READ_ONLY_CEILING_MAX.max(cap),
            "scaling stops at the hard protective maximum"
        );
    }

    #[tokio::test]
    async fn a_saturated_session_does_not_starve_another_session() {
        // Fill session A's whole budget; session B must still acquire
        // immediately. Under the old single process-wide semaphore at
        // one session's cap, B would queue behind A's entire run.
        let budget_a = session_read_only_semaphore("starvation-test-a");
        let mut held = Vec::new();
        for _ in 0..parallel_read_only_cap() {
            held.push(acquire_read_only_permits(Arc::clone(&budget_a)).await);
        }
        let budget_b = session_read_only_semaphore("starvation-test-b");
        let acquired = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            acquire_read_only_permits(budget_b),
        )
        .await;
        assert!(
            acquired.is_ok(),
            "session B must not wait on session A's saturated budget"
        );
        drop(acquired);
        drop(held);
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
