//! Shared turn-termination bounds for both turn loops.
//!
//! The headless loop (`turn_loops.rs`) and the streaming loop
//! (`turn_streaming_mpsc.rs`) are parallel implementations of the same
//! turn. Every bound that decides when a turn must stop lives here, in
//! one place, so the two loops cannot drift apart again: a cap added
//! for one loop is a cap for both, by construction.
//!
//! Three bounds compose into the explicit worst case for one user turn:
//!
//! * at most [`MAX_TURN_ITERATIONS`] provider iterations, whatever the
//!   model does (tool calls, continuations, error retries, soft
//!   interrupts all consume iterations);
//! * at most [`MAX_TOTAL_CONTINUATIONS`] pooled no-tool-call
//!   continuations across every reason (see [`ContinuationBudget`]);
//! * the done latch force-ends the turn after
//!   [`MAX_DONE_LATCH_REJECTIONS`] refused action calls once the tracked
//!   work is complete.
//!
//! This module is pure `std` with no crate dependencies so its logic can
//! be verified standalone (`rustc --test termination.rs`).

/// Soft cap on provider iterations inside one user turn. Each iteration
/// is a full model call; legitimate long work fits well inside this,
/// while a turn that keeps re-verifying finished work (complete ->
/// summarise -> re-check -> ...) is cut off with a labelled partial
/// instead of running until killed from outside.
pub(crate) const MAX_TURN_ITERATIONS: u32 = 250;

/// Done-latch rejections tolerated inside one turn before the turn is
/// force-ended. The latch already refuses new action calls once the
/// tracked work is complete; a model that keeps trying anyway gets two
/// refusals to take the hint and summarise, then the turn ends with a
/// labelled partial rather than looping on rejections.
pub(crate) const MAX_DONE_LATCH_REJECTIONS: u32 = 2;

/// Total pooled continuation budget for one turn, across all reasons.
///
/// Before the pool, each continuation reason carried an independent
/// counter (security-report corrections, empty post-tool replies,
/// incomplete/stranded replies, announced tool calls, deferred work,
/// open-mission nudges, the todo-gate digest, the empty-prompt retry),
/// and deferred work alone could renew to 32 (8 attempts, reset on
/// progress up to 3 times). A reply shape that cycled through reasons
/// could spend roughly 60+ extra full-context iterations before any
/// single budget bound.
///
/// The pool total equals the largest single-reason envelope that
/// already existed (deferred work's renewable 32), so no legitimate
/// single-reason path loses allowance it had; what the pool removes is
/// the multiplication across reasons. Error-recovery retries
/// (provider-error and context-limit) are deliberately not pooled:
/// they reset on the first successful response, are bounded per
/// streak by their own budgets, and pooling them would let transient
/// blips spread over a long hunt starve its end. They still consume
/// iterations, so [`MAX_TURN_ITERATIONS`] bounds them in total.
pub(crate) const MAX_TOTAL_CONTINUATIONS: u32 = 32;

pub(crate) fn turn_iteration_cap_reached(iteration_count: u32) -> bool {
    iteration_count > MAX_TURN_ITERATIONS
}

pub(crate) fn done_latch_force_break(rejections: u32) -> bool {
    rejections >= MAX_DONE_LATCH_REJECTIONS
}

/// Reason text for the iteration-cap partial, shared so both loops
/// label the stop identically.
pub(crate) fn iteration_cap_reason() -> String {
    format!("turn stopped at the {MAX_TURN_ITERATIONS}-iteration limit; work may be incomplete")
}

/// Reason text for the done-latch partial, shared so both loops label
/// the stop identically.
pub(crate) const DONE_LATCH_REASON: &str = "tracked work is complete and further action calls were refused; \
     ending with the recorded state";

/// Final text for a force-ended turn: the partial label first, then
/// whatever the model last said, so the stop is never mistaken for a
/// clean completion.
pub(crate) fn partial_turn_text(reason: &str, last_visible_text: &str) -> String {
    let last = last_visible_text.trim();
    if last.is_empty() {
        format!("PARTIAL — {reason}.")
    } else {
        format!("PARTIAL — {reason}.\n\n{last}")
    }
}

/// One reason a turn that produced no tool call is continued anyway.
///
/// Each reason keeps the per-reason sub-cap its existing counter
/// already enforced (including progress renewals/credits where those
/// exist); the pool adds the shared total on top. The helpers that
/// decide whether a continuation applies still own their counters and
/// messages — the pool is consulted before a helper runs and charged
/// only when the helper actually continues the turn, so a declined
/// helper never spends pool budget or progress credits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContinuationReason {
    /// Unverified security report / hunt goal-persistence correction.
    SecurityReport,
    /// Empty reply right after tool results.
    EmptyPostTool,
    /// Truncated reply, or a `tool_use` stop with no parsed call.
    /// Both share one counter today, so they share one pool slot.
    Incomplete,
    /// Reply announced a tool call in text but emitted none.
    AnnouncedToolCall,
    /// Reply reported partial/deferred work and stopped.
    DeferredWork,
    /// Open mission re-prompt (progress-hash bounded per state).
    OpenMission,
    /// Deferred todo quality-gate digest (confidence/completion poke).
    TodoGateDigest,
    /// One retry of an empty reply to a fresh user prompt.
    EmptyPromptRetry,
}

impl ContinuationReason {
    pub(crate) const ALL: [Self; 8] = [
        Self::SecurityReport,
        Self::EmptyPostTool,
        Self::Incomplete,
        Self::AnnouncedToolCall,
        Self::DeferredWork,
        Self::OpenMission,
        Self::TodoGateDigest,
        Self::EmptyPromptRetry,
    ];

    /// Per-reason sub-cap: the most continuations this reason may spend
    /// in one turn, matching the envelope its existing counter already
    /// allows (base attempts plus progress credits/renewals).
    pub(crate) const fn sub_cap(self) -> u32 {
        match self {
            // Report corrections cap at 2; hunt persistence caps at 3
            // consecutive no-progress continuations and renews on
            // progress, so a long productive hunt needs headroom
            // inside the pooled total.
            Self::SecurityReport => 12,
            // 3 attempts + up to 3 interruption credits.
            Self::EmptyPostTool => 6,
            // 8 attempts + up to 3 interruption credits.
            Self::Incomplete => 11,
            Self::AnnouncedToolCall => 8,
            // 8 attempts, reset on gained ground up to 3 renewals.
            Self::DeferredWork => 32,
            // Bounded per distinct progress state by hash; the pool
            // total is its explicit ceiling.
            Self::OpenMission => MAX_TOTAL_CONTINUATIONS,
            Self::TodoGateDigest => 1,
            Self::EmptyPromptRetry => 1,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::SecurityReport => 0,
            Self::EmptyPostTool => 1,
            Self::Incomplete => 2,
            Self::AnnouncedToolCall => 3,
            Self::DeferredWork => 4,
            Self::OpenMission => 5,
            Self::TodoGateDigest => 6,
            Self::EmptyPromptRetry => 7,
        }
    }
}

/// The shared continuation pool for one turn: per-reason sub-caps plus
/// one total. Both turn loops construct one per turn and charge every
/// pooled continuation through it, so the worst case is
/// [`MAX_TOTAL_CONTINUATIONS`] extra iterations however the reasons
/// interleave.
#[derive(Clone, Debug, Default)]
pub(crate) struct ContinuationBudget {
    spent_by_reason: [u32; ContinuationReason::ALL.len()],
    spent_total: u32,
}

impl ContinuationBudget {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Whether one more continuation for `reason` fits both its
    /// sub-cap and the shared total. Checked before the continuation
    /// helper runs, so an exhausted pool also preserves the helper's
    /// own counters and progress credits.
    pub(crate) fn allows(&self, reason: ContinuationReason) -> bool {
        self.spent_total < MAX_TOTAL_CONTINUATIONS
            && self.spent_by_reason[reason.index()] < reason.sub_cap()
    }

    /// Charge one continuation that actually happened. Callers check
    /// [`Self::allows`] first and record only on success; recording
    /// past a cap is a caller bug, caught in debug builds and clamped
    /// in release so the bound still holds.
    pub(crate) fn record(&mut self, reason: ContinuationReason) {
        debug_assert!(
            self.allows(reason),
            "continuation recorded past its budget: {reason:?}"
        );
        if self.allows(reason) {
            self.spent_by_reason[reason.index()] += 1;
            self.spent_total += 1;
        }
    }

    #[cfg(test)]
    pub(crate) fn spent(&self, reason: ContinuationReason) -> u32 {
        self.spent_by_reason[reason.index()]
    }

    #[cfg(test)]
    pub(crate) fn spent_total(&self) -> u32 {
        self.spent_total
    }

    #[cfg(test)]
    pub(crate) fn remaining(&self) -> u32 {
        MAX_TOTAL_CONTINUATIONS.saturating_sub(self.spent_total)
    }
}

/// Results resolved out of execution order, held by batch index so
/// they can be recorded in issued order. A blocked call's result is
/// known during pre-execution gates, before earlier cleared calls
/// execute; recording it immediately put it ahead of those calls in
/// history, which some upstreams reject or misattribute. Callers push
/// blocked results with their batch index, drain with
/// `drain_before(index)` before recording the executed result for
/// `index`, and drain with `usize::MAX` at the end of the batch.
#[derive(Debug)]
pub(crate) struct IndexedQueue<T> {
    queue: std::collections::VecDeque<(usize, T)>,
}

// Manual impl: derived Default would require T: Default, which queued
// tool results do not satisfy.
impl<T> Default for IndexedQueue<T> {
    fn default() -> Self {
        Self {
            queue: std::collections::VecDeque::new(),
        }
    }
}

impl<T> IndexedQueue<T> {
    pub(crate) fn push(&mut self, index: usize, item: T) {
        debug_assert!(
            self.queue.back().is_none_or(|(queued, _)| *queued < index),
            "queued results must be pushed in call order"
        );
        self.queue.push_back((index, item));
    }

    /// Remove and return every queued item whose index precedes
    /// `before_index`, in index order.
    pub(crate) fn drain_before(&mut self, before_index: usize) -> Vec<T> {
        let mut drained = Vec::new();
        while self
            .queue
            .front()
            .is_some_and(|(index, _)| *index < before_index)
        {
            if let Some((_, item)) = self.queue.pop_front() {
                drained.push(item);
            }
        }
        drained
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iteration_cap_is_a_soft_bound() {
        assert!(!turn_iteration_cap_reached(1));
        assert!(!turn_iteration_cap_reached(MAX_TURN_ITERATIONS));
        assert!(turn_iteration_cap_reached(MAX_TURN_ITERATIONS + 1));
    }

    #[test]
    fn done_latch_force_breaks_after_two_rejections() {
        assert!(!done_latch_force_break(0));
        assert!(!done_latch_force_break(1));
        assert!(done_latch_force_break(2));
        assert!(done_latch_force_break(3));
    }

    #[test]
    fn partial_turn_text_labels_the_stop() {
        assert_eq!(
            partial_turn_text("budget spent", ""),
            "PARTIAL — budget spent."
        );
        let labelled = partial_turn_text("budget spent", "  All checks passed.  ");
        assert!(
            labelled.starts_with("PARTIAL — budget spent."),
            "{labelled}"
        );
        assert!(labelled.contains("All checks passed."), "{labelled}");
    }

    #[test]
    fn shared_bounds_are_pinned() {
        // Parity gate: both turn loops read these constants from here.
        // Changing a bound is a deliberate, reviewed act — update this
        // pin in the same change so the new worst case is stated.
        assert_eq!(MAX_TURN_ITERATIONS, 250);
        assert_eq!(MAX_DONE_LATCH_REJECTIONS, 2);
        assert_eq!(MAX_TOTAL_CONTINUATIONS, 32);
        assert!(iteration_cap_reason().contains("250-iteration"));
    }

    #[test]
    fn pool_total_binds_across_reasons() {
        // Cycling through reasons cannot multiply the budget: however
        // the spends interleave, the pool stops at the shared total.
        let mut budget = ContinuationBudget::new();
        let mut granted = 0;
        loop {
            let mut progressed = false;
            for reason in ContinuationReason::ALL {
                if budget.allows(reason) {
                    budget.record(reason);
                    granted += 1;
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
        assert_eq!(granted, MAX_TOTAL_CONTINUATIONS);
        assert_eq!(budget.spent_total(), MAX_TOTAL_CONTINUATIONS);
        assert_eq!(budget.remaining(), 0);
        for reason in ContinuationReason::ALL {
            assert!(!budget.allows(reason), "{reason:?} still allowed");
            assert!(budget.spent(reason) <= reason.sub_cap());
        }
    }

    #[test]
    fn sub_caps_bind_before_the_total() {
        let mut budget = ContinuationBudget::new();
        let cap = ContinuationReason::SecurityReport.sub_cap();
        for _ in 0..cap {
            assert!(budget.allows(ContinuationReason::SecurityReport));
            budget.record(ContinuationReason::SecurityReport);
        }
        assert!(!budget.allows(ContinuationReason::SecurityReport));
        // Other reasons still have pool budget left.
        assert!(budget.allows(ContinuationReason::DeferredWork));
        assert_eq!(budget.spent(ContinuationReason::SecurityReport), cap);
    }

    #[test]
    fn largest_single_reason_envelope_is_preserved() {
        // Deferred work could already renew to 32 on progress; the pool
        // must not shorten that legitimate single-reason path.
        let mut budget = ContinuationBudget::new();
        for _ in 0..32 {
            assert!(budget.allows(ContinuationReason::DeferredWork));
            budget.record(ContinuationReason::DeferredWork);
        }
        assert!(!budget.allows(ContinuationReason::DeferredWork));
    }

    #[test]
    fn existing_mixed_spend_fits_the_pool() {
        // The heaviest legitimate mix the loops already produce in
        // tests: announced (8) + deferred (8) + one mission nudge,
        // plus a security correction pair and the one-shot pokes.
        let mut budget = ContinuationBudget::new();
        for (reason, count) in [
            (ContinuationReason::AnnouncedToolCall, 8),
            (ContinuationReason::DeferredWork, 8),
            (ContinuationReason::OpenMission, 1),
            (ContinuationReason::SecurityReport, 2),
            (ContinuationReason::TodoGateDigest, 1),
            (ContinuationReason::EmptyPromptRetry, 1),
        ] {
            for _ in 0..count {
                assert!(budget.allows(reason), "{reason:?}");
                budget.record(reason);
            }
        }
        assert_eq!(budget.spent_total(), 21);
        assert_eq!(budget.remaining(), MAX_TOTAL_CONTINUATIONS - 21);
    }

    #[test]
    fn sub_cap_sum_exceeds_total_so_pool_is_the_binding_bound() {
        // Documents why the pool exists: independent sub-caps alone
        // sum well past the total the pool enforces.
        let sum: u32 = ContinuationReason::ALL
            .iter()
            .map(|reason| reason.sub_cap())
            .sum();
        assert!(
            sum > MAX_TOTAL_CONTINUATIONS * 2,
            "sub-cap sum {sum} should dwarf the pooled total"
        );
    }
    #[test]
    fn indexed_queue_records_mixed_batch_in_call_order() {
        // Batch [cleared A(0), blocked B(1), cleared C(2), blocked
        // D(3)]: recording executed results at their indices must
        // interleave queued blocked results as A, B, C, D — never B
        // before A, as recording during prepare did.
        let mut queue = IndexedQueue::default();
        queue.push(1, "b");
        queue.push(3, "d");
        let mut recorded: Vec<&str> = Vec::new();
        for (index, executed) in [(0, "a"), (2, "c")] {
            recorded.extend(queue.drain_before(index));
            recorded.push(executed);
        }
        recorded.extend(queue.drain_before(usize::MAX));
        assert_eq!(recorded, ["a", "b", "c", "d"]);
    }

    #[test]
    fn indexed_queue_flushes_fully_when_nothing_clears() {
        let mut queue = IndexedQueue::default();
        queue.push(0, "a");
        queue.push(1, "b");
        assert_eq!(queue.drain_before(usize::MAX), ["a", "b"]);
        assert!(queue.drain_before(usize::MAX).is_empty());
    }
}
