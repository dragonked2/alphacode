use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::time::Instant;

use crate::alphacode_task_types::goal_contract::{ContractPhase, GoalContract};

/// Tracks per-phase call counts and wall-clock time for checkpoint reminders.
/// Also tracks consecutive failures per tool for the auxiliary-tool stop-loss.
pub struct BudgetEnforcer {
    pub(super) checkpoint: super::work_checkpoint::WorkCheckpoint,
    /// Start time of the current phase.
    phase_start: Instant,
    /// Call count in the current phase.
    phase_calls: u32,
    checkpoint_reported: bool,
    /// Current phase being tracked.
    current_phase: ContractPhase,
    /// Per-tool consecutive failure counts.
    consecutive_failures: HashMap<String, u32>,
    /// Tools flagged as degraded (consecutive failures >= threshold).
    degraded_tools: HashMap<String, DegradedInfo>,
    /// Total calls across all phases.
    total_calls: u32,
    /// Call count when the highest-tier evidence arrived (if any).
    goal_achieved_at_call: Option<u32>,
    /// Bounded fingerprints only: never retain tool inputs or error payloads.
    recent_failures: VecDeque<(u64, u64, u32)>,
    /// Results of read-only calls already completed this turn, keyed by the
    /// same call fingerprint as `recent_failures`. A substantially identical
    /// repeat of a read-only call is re-execution of a question that already
    /// has an answer on record; the turn loop serves the recorded result
    /// instead of paying for the call again. Bounded and cleared per turn.
    completed_calls: VecDeque<(u64, CompletedCall)>,
    /// Whether a todo-list baseline has been observed this turn. The done
    /// latch may only engage on a *transition* observed during the turn: a
    /// list that was already fully completed when the turn began is stale
    /// state from an earlier turn, not this turn's finish line.
    todo_baseline_seen: bool,
    /// Whether the turn began with open (or no) tracked work. Only then can
    /// a later fully-completed list be this turn's finish line.
    todo_baseline_was_open: bool,
    /// Latched once the turn's tracked work transitions to fully completed.
    /// While latched (and no mission contract governs the turn), new action
    /// calls are refused: the only remaining move is the final report.
    done_latched: bool,
    /// Same discipline for successes: (call fingerprint, output
    /// fingerprint, count). Powers the verification-budget advisory —
    /// the mirror of `recent_failures` for calls that keep *succeeding*
    /// identically, which is how verification loops burn budget.
    recent_successes: VecDeque<(u64, u64, u32)>,
}

/// One read-only call's recorded result, retained for the rest of the turn.
#[derive(Debug, Clone)]
pub(crate) struct CompletedCall {
    /// The result content exactly as it entered the conversation history
    /// (already bounded by the history cap), so re-serving it is identical
    /// to what re-execution would have produced this turn.
    content: String,
    /// `total_calls` value when the call completed.
    completed_at_call: u32,
}

/// How many completed read-only calls a turn retains for repetition checks.
/// A turn that repeats a call usually does so within a handful of steps;
/// 48 distinct calls is far past any plausible working set, and the bound
/// keeps a pathological turn from growing the map without limit.
const COMPLETED_CALL_CACHE_CAP: usize = 48;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct DegradedInfo {
    failures: u32,
    flagged_at: u32,
}

impl BudgetEnforcer {
    pub fn new() -> Self {
        Self {
            checkpoint: Default::default(),
            phase_start: Instant::now(),
            phase_calls: 0,
            checkpoint_reported: false,
            current_phase: ContractPhase::Recon,
            consecutive_failures: HashMap::new(),
            degraded_tools: HashMap::new(),
            total_calls: 0,
            goal_achieved_at_call: None,
            recent_failures: VecDeque::new(),
            completed_calls: VecDeque::new(),
            todo_baseline_seen: false,
            todo_baseline_was_open: false,
            done_latched: false,
            recent_successes: VecDeque::new(),
        }
    }

    /// Record a tool call and flag checkpoints or degraded report-phase tools.
    pub fn record_call(&mut self, tool_name: &str, contract: &GoalContract) -> BudgetVerdict {
        let tool_name = crate::alphacode_tool_types::resolve_tool_name(tool_name);
        self.transition_phase(contract.phase);
        self.total_calls = self.total_calls.saturating_add(1);
        self.phase_calls = self.phase_calls.saturating_add(1);

        // Check if the tool is degraded.
        //
        // Use `contract.phase` as the source of truth, not `self.current_phase`:
        // `current_phase` was pinned at `Recon` forever (nothing advanced it on
        // normal progress), so this `Report` arm was unreachable and the
        // stop-loss only ever fired via `is_terminal()`.
        if let Some(info) = self.degraded_tools.get(tool_name) {
            // Only reject if the contract is satisfiable without this tool
            if contract.is_terminal() || contract.phase == ContractPhase::Report {
                return BudgetVerdict::Rejected(format!(
                    "Tool '{}' is degraded ({} consecutive failures). Goal is already satisfiable without it.",
                    tool_name, info.failures
                ));
            }
        }

        if self.checkpoint_reported {
            return BudgetVerdict::Allowed;
        }
        let budget = self.budget_for_phase(contract);
        let elapsed = self.phase_start.elapsed();

        if self.phase_calls > budget.max_calls {
            self.checkpoint_reported = true;
            return BudgetVerdict::OverBudget(format!(
                "Phase '{}' exceeded budget: {} calls (max {})",
                contract.phase.as_str(),
                self.phase_calls,
                budget.max_calls
            ));
        }

        if elapsed.as_secs() > budget.max_seconds {
            self.checkpoint_reported = true;
            return BudgetVerdict::OverBudget(format!(
                "Phase '{}' exceeded time budget: {}s (max {}s)",
                contract.phase.as_str(),
                elapsed.as_secs(),
                budget.max_seconds
            ));
        }

        BudgetVerdict::Allowed
    }

    /// Record a tool call result (success or failure).
    pub fn record_result(&mut self, tool_name: &str, success: bool) {
        let tool_name = crate::alphacode_tool_types::resolve_tool_name(tool_name);
        if success {
            self.consecutive_failures.insert(tool_name.to_string(), 0);
            // A tool that has recovered is not degraded. Without this removal a
            // tool that failed twice (transient DNS, a flaky endpoint) stayed in
            // `degraded_tools` with a stale failure count for the rest of the
            // session, and every later call was rejected with a message that was
            // no longer true.
            self.degraded_tools.remove(tool_name);
        } else {
            let failures = self
                .consecutive_failures
                .entry(tool_name.to_string())
                .or_insert(0);
            *failures = failures.saturating_add(1);

            // Flag as degraded after 2 consecutive failures
            if *failures >= 2 {
                self.degraded_tools.insert(
                    tool_name.to_string(),
                    DegradedInfo {
                        failures: *failures,
                        flagged_at: self.total_calls,
                    },
                );
            }
        }
    }

    fn call_fingerprint(tool_name: &str, input: &serde_json::Value) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        crate::alphacode_tool_types::resolve_tool_name(tool_name).hash(&mut hasher);
        input.hash(&mut hasher);
        hasher.finish()
    }

    /// Add actionable feedback when the same call fails the same way again.
    /// This is advisory: transient retries and alternative inputs remain allowed.
    pub fn recovery_error(
        &mut self,
        tool_name: &str,
        input: &serde_json::Value,
        error: &anyhow::Error,
    ) -> String {
        let call = Self::call_fingerprint(tool_name, input);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        error.to_string().hash(&mut hasher);
        let failure = hasher.finish();
        let prior = self
            .recent_failures
            .iter()
            .position(|(key, message, _)| *key == call && *message == failure)
            .and_then(|index| self.recent_failures.remove(index));
        let count = prior.map_or(1, |(_, _, count)| count.saturating_add(1));
        self.recent_failures.push_back((call, failure, count));
        if self.recent_failures.len() > 16 {
            self.recent_failures.pop_front();
        }
        let mut message = crate::tool::agent_facing_error(
            crate::alphacode_tool_types::resolve_tool_name(tool_name),
            error,
        );
        if count >= 2 {
            message.push_str(&format!(
                "\nRecovery checkpoint: this call has failed with the same inputs and error {count} times. Inspect the cause and change the inputs, repair the prerequisite, or use another approach before retrying. If the failure is transient, verify recovery before repeating a state-changing action. Report any remaining blocker accurately."
            ));
        }
        message
    }

    /// A successful retry invalidates old failure evidence for this call only.
    pub fn record_recovery_success(&mut self, tool_name: &str, input: &serde_json::Value) {
        let call = Self::call_fingerprint(tool_name, input);
        self.recent_failures.retain(|(key, _, _)| *key != call);
    }

    /// Record a read-only call's result for the rest of the turn.
    ///
    /// Only the turn loop's read-only executions are recorded (the caller
    /// checks the execution class): re-serving a mutating or external-effect
    /// call's result would pretend a side effect happened twice, or once
    /// more than it did. A repeat recording of the same fingerprint replaces
    /// the older entry — the newest observation of the same question wins.
    pub fn record_completed_call(
        &mut self,
        tool_name: &str,
        input: &serde_json::Value,
        content: String,
    ) {
        let call = Self::call_fingerprint(tool_name, input);
        self.completed_calls.retain(|(key, _)| *key != call);
        self.completed_calls.push_back((
            call,
            CompletedCall {
                content,
                completed_at_call: self.total_calls,
            },
        ));
        if self.completed_calls.len() > COMPLETED_CALL_CACHE_CAP {
            self.completed_calls.pop_front();
        }
    }

    /// A side-effecting call may change any earlier read, even if it fails
    /// part-way through. Keep usage counters and repetition accounting intact.
    pub(super) fn invalidate_completed_reads(&mut self) {
        self.completed_calls.clear();
    }

    pub(super) fn has_completed_reads(&self) -> bool {
        !self.completed_calls.is_empty()
    }

    /// The recorded result for a substantially identical call, if one
    /// completed earlier this turn: the content as it entered history and
    /// the call number it completed at.
    pub fn completed_call_content(
        &self,
        tool_name: &str,
        input: &serde_json::Value,
    ) -> Option<(&str, u32)> {
        let call = Self::call_fingerprint(tool_name, input);
        self.completed_calls
            .iter()
            .find(|(key, _)| *key == call)
            .map(|(_, record)| (record.content.as_str(), record.completed_at_call))
    }

    /// Record the todo-list state as it stood when the turn began.
    ///
    /// A list that is already fully completed at this point is a previous
    /// turn's leftovers: it establishes the baseline and can never, by
    /// itself, engage the latch — the user's new request must not be
    /// blocked by work that was finished before they sent it.
    pub fn note_todo_baseline(&mut self, has_todos: bool, all_completed: bool) {
        // A user follow-up can start a fresh task inside the same turn.
        // Keep call budgets, repetition history and checkpoint intact.
        self.todo_baseline_seen = true;
        self.todo_baseline_was_open = !(has_todos && all_completed);
        self.done_latched = false;
    }

    /// Feed a todo-list state observed after one of this turn's own todo
    /// writes into the done latch.
    ///
    /// The latch engages when the list is non-empty and fully completed
    /// and the turn began with open tracked work (or the baseline was
    /// never recorded, in which case a todo write this turn is itself the
    /// evidence the list is this turn's).
    ///
    /// It is also released the moment the list is observed to hold open
    /// work again, and by `begin_turn`. The release is not optional: a
    /// one-way latch deadlocks the session. Sequence that used to freeze
    /// every tool call: the list completes (latch engages) → the user
    /// sends a new instruction → the model writes a fresh todo list with
    /// open items → without a release the latch is still engaged, so the
    /// `todo` call that would open the new work is itself refused, and
    /// with it every other action tool. Observed live: after a completed
    /// task, `todo`, `bash`, `read` and every other tool returned the
    /// latch message for the rest of the session, across reloads, with no
    /// in-session escape. Returns `true` only on the call where the latch
    /// newly engages.
    pub fn observe_todo_completion(&mut self, has_todos: bool, all_completed: bool) -> bool {
        if !self.todo_baseline_seen {
            // No turn-start baseline was recorded. This observation follows
            // one of this turn's own todo writes, so the list is this
            // turn's live state, not a leftover: treat the baseline as open.
            self.todo_baseline_seen = true;
            self.todo_baseline_was_open = true;
        }
        if !has_todos {
            // A confirmed clear removes the completed plan.
            self.done_latched = false;
            self.todo_baseline_was_open = true;
            return false;
        }
        if !all_completed {
            // The list currently holds open work observed after one of
            // this turn's own writes: whatever the turn started with,
            // it now has its own finish line. (Without this, a stale
            // fully-completed list from an earlier turn would disarm
            // the latch for work this turn genuinely created.)
            self.todo_baseline_was_open = true;
            // The agent has just declared new, unfinished work. Whatever
            // the latch was doing, the turn is no longer "done": release
            // it. This is the deadlock breaker — see the doc comment.
            if self.done_latched {
                self.done_latched = false;
            }
            return false;
        }
        if self.todo_baseline_was_open && !self.done_latched {
            self.done_latched = true;
            return true;
        }
        false
    }

    /// Whether the done latch has engaged this turn.
    pub fn done_latched(&self) -> bool {
        self.done_latched
    }

    /// Verification-budget advisory: when the exact same call succeeds
    /// with the exact same output for the second time in a turn, the
    /// result is already verified — re-running it buys nothing. Returns a
    /// note to append to the tool result from the second identical
    /// success onward. Advisory only, never a block: a re-run after a
    /// real change produces different output (or different inputs) and
    /// the fingerprint misses, so legitimate re-verification is never
    /// impeded. This generalises the discipline the benchmark measured
    /// anecdotally (a verification loop shrinking 47 → 14 calls once the
    /// agent stopped re-checking) into every turn.
    pub fn success_note(
        &mut self,
        tool_name: &str,
        input: &serde_json::Value,
        output: &str,
    ) -> Option<String> {
        let call = Self::call_fingerprint(tool_name, input);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        output.hash(&mut hasher);
        let output_fingerprint = hasher.finish();
        let prior = self
            .recent_successes
            .iter()
            .position(|(key, out, _)| *key == call && *out == output_fingerprint)
            .and_then(|index| self.recent_successes.remove(index));
        let count = prior.map_or(1, |(_, _, count)| count.saturating_add(1));
        self.recent_successes
            .push_back((call, output_fingerprint, count));
        if self.recent_successes.len() > 16 {
            self.recent_successes.pop_front();
        }
        if count >= 2 {
            Some(format!(
                "Verification checkpoint: this exact call has now succeeded {count} times with identical output. Treat the result as verified and move on; re-run it only if something it depends on has changed since."
            ))
        } else {
            None
        }
    }

    /// Mark the goal as achieved (called when terminal evidence arrives).
    pub fn mark_goal_achieved(&mut self) {
        if self.goal_achieved_at_call.is_none() {
            self.goal_achieved_at_call = Some(self.total_calls);
        }
    }

    /// Transition to a new phase. Resets phase-local counters.
    pub fn transition_phase(&mut self, new_phase: ContractPhase) {
        if new_phase != self.current_phase {
            self.current_phase = new_phase;
            self.phase_calls = 0;
            self.checkpoint_reported = false;
            self.phase_start = Instant::now();
        }
    }

    /// Start a new turn: reset the per-phase counters and adopt the contract's
    /// current phase.
    ///
    /// `BudgetEnforcer` is a per-`Agent` field that lives across turns, so
    /// without this reset `phase_calls` accumulated over an entire session.
    /// A session doing 5 recon calls per turn tripped the 20-call `Execute`
    /// budget after ~4 turns and was then permanently forced into `Report`.
    pub fn begin_turn(&mut self, phase: Option<ContractPhase>) {
        let phase = phase.unwrap_or(ContractPhase::Recon);
        if phase != self.current_phase {
            self.current_phase = phase;
        }
        self.phase_calls = 0;
        self.checkpoint_reported = false;
        self.phase_start = Instant::now();
        self.recent_failures.clear();
        self.completed_calls.clear();
        self.checkpoint = Default::default();
        self.todo_baseline_seen = false;
        self.todo_baseline_was_open = false;
        self.done_latched = false;
        self.recent_successes.clear();
    }

    /// Get the budget for a phase.
    ///
    /// Reads the contract's own `budgets` rather than `PhaseBudgets::default()`.
    /// `GoalContract.budgets` is a real, serialized, per-mission field, but it
    /// was never read here, so any budget a mission actually configured was
    /// silently ignored and the hardcoded default was always enforced.
    fn budget_for_phase(
        &self,
        contract: &GoalContract,
    ) -> crate::alphacode_task_types::goal_contract::Budget {
        let budgets = &contract.budgets;
        match contract.phase {
            ContractPhase::Recon => budgets.recon.clone(),
            ContractPhase::Execute => budgets.execute.clone(),
            ContractPhase::Verify => budgets.verify.clone(),
            ContractPhase::Report => crate::alphacode_task_types::goal_contract::Budget {
                max_calls: 3,
                max_seconds: 60,
            },
        }
    }

    /// Check if the verify phase has outlived the execute phase (wall-clock
    /// awareness). Returns `true` if verification is taking too long.
    #[allow(dead_code)]
    pub fn verify_phase_overrun(&self, contract: &GoalContract) -> bool {
        if contract.phase != ContractPhase::Verify {
            return false;
        }
        let verify_budget = contract.budgets.verify.clone();
        self.phase_start.elapsed().as_secs() > verify_budget.max_seconds
    }

    /// Get the number of calls after the goal was achieved.
    pub fn post_goal_calls(&self) -> u32 {
        match self.goal_achieved_at_call {
            Some(achieved_at) => self.total_calls.saturating_sub(achieved_at),
            None => 0,
        }
    }

    /// Get total calls.
    pub fn total_calls(&self) -> u32 {
        self.total_calls
    }

    /// Get the call count when the goal was achieved.
    #[allow(dead_code)]
    pub fn goal_achieved_at_call(&self) -> Option<u32> {
        self.goal_achieved_at_call
    }

    /// Get consecutive failures for a tool.
    #[allow(dead_code)]
    pub fn consecutive_failures(&self, tool_name: &str) -> u32 {
        let tool_name = crate::alphacode_tool_types::resolve_tool_name(tool_name);
        self.consecutive_failures
            .get(tool_name)
            .copied()
            .unwrap_or(0)
    }

    /// Check if a tool is degraded.
    #[allow(dead_code)]
    pub fn is_degraded(&self, tool_name: &str) -> bool {
        self.degraded_tools
            .contains_key(crate::alphacode_tool_types::resolve_tool_name(tool_name))
    }

    /// Get all degraded tools.
    #[allow(dead_code)]
    pub fn degraded_tools(&self) -> &HashMap<String, DegradedInfo> {
        &self.degraded_tools
    }
}

/// Result of a budget check.
#[derive(Debug, Clone)]
pub enum BudgetVerdict {
    /// Call is allowed.
    Allowed,
    /// Call is allowed and a phase checkpoint is due.
    OverBudget(String),
    /// Call is rejected due to degraded tool.
    Rejected(String),
}

impl BudgetVerdict {
    #[allow(dead_code)]
    pub fn is_allowed(&self) -> bool {
        !matches!(self, Self::Rejected(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_task_types::goal_contract::*;

    fn make_contract(phase: ContractPhase) -> GoalContract {
        GoalContract {
            objective: "test".into(),
            success_criteria: vec![],
            evidence_tiers: vec![],
            budgets: PhaseBudgets::default(),
            stop_policy: StopPolicy::FirstAuthoritativeEvidence,
            phase,
            created_at: chrono::Utc::now(),
            terminal_evidence: None,
            criterion_evidence: Vec::new(),
        }
    }

    #[test]
    fn record_call_within_budget() {
        let mut enforcer = BudgetEnforcer::new();
        let contract = make_contract(ContractPhase::Recon);
        let verdict = enforcer.record_call("read", &contract);
        assert!(verdict.is_allowed());
    }

    #[test]
    fn identical_failures_get_recovery_feedback_across_aliases() {
        let mut enforcer = BudgetEnforcer::new();
        let input = serde_json::json!({"command": "build"});
        let error = anyhow::anyhow!("missing compiler");
        let first = enforcer.recovery_error("Bash", &input, &error);
        assert!(first.contains("missing compiler"));
        assert!(!first.contains("Recovery checkpoint"));
        // An unrelated failure must not hide the repeated attempt.
        enforcer.recovery_error("read", &serde_json::json!({"path": "a"}), &error);
        let repeated = enforcer.recovery_error("functions.shell_exec", &input, &error);
        assert!(repeated.contains("same inputs and error 2 times"));
        assert!(repeated.contains("change the inputs"));
    }

    #[test]
    fn success_note_fires_only_on_identical_repeat_success() {
        let mut enforcer = BudgetEnforcer::new();
        let input = serde_json::json!({"command": "cargo test"});
        // First success: no note.
        assert!(enforcer.success_note("bash", &input, "42 passed").is_none());
        // Identical repeat: the advisory fires and names the count.
        let note = enforcer
            .success_note("bash", &input, "42 passed")
            .expect("second identical success should advise");
        assert!(
            note.contains("succeeded 2 times with identical output"),
            "{note}"
        );
        assert!(note.contains("Treat the result as verified"), "{note}");
        // Third identical success: still advisory, count advances.
        let note = enforcer
            .success_note("bash", &input, "42 passed")
            .expect("third identical success should advise");
        assert!(note.contains("succeeded 3 times"), "{note}");
        // Changed output is a new observation, not a repeat.
        assert!(enforcer.success_note("bash", &input, "43 passed").is_none());
        // Changed inputs are a different call.
        assert!(
            enforcer
                .success_note(
                    "bash",
                    &serde_json::json!({"command": "cargo build"}),
                    "42 passed"
                )
                .is_none()
        );
    }

    #[test]
    fn success_history_resets_each_turn_and_stays_bounded() {
        let mut enforcer = BudgetEnforcer::new();
        let input = serde_json::json!({"command": "verify"});
        enforcer.success_note("bash", &input, "ok");
        enforcer.begin_turn(None);
        assert!(
            enforcer.success_note("bash", &input, "ok").is_none(),
            "a new turn starts with a clean verification slate"
        );
        for index in 0..100 {
            enforcer.success_note("read", &serde_json::json!({"path": index}), "ok");
        }
        assert_eq!(enforcer.recent_successes.len(), 16);
    }

    #[test]
    fn different_inputs_and_errors_are_distinct_attempts() {
        let mut enforcer = BudgetEnforcer::new();
        let input = serde_json::json!({"command": "build"});
        enforcer.recovery_error("bash", &input, &anyhow::anyhow!("missing compiler"));
        let changed_error =
            enforcer.recovery_error("bash", &input, &anyhow::anyhow!("syntax error"));
        let changed_input = enforcer.recovery_error(
            "bash",
            &serde_json::json!({"command": "test"}),
            &anyhow::anyhow!("missing compiler"),
        );
        assert!(!changed_error.contains("Recovery checkpoint"));
        assert!(!changed_input.contains("Recovery checkpoint"));
    }

    #[test]
    fn recovery_success_clears_only_the_successful_call() {
        let mut enforcer = BudgetEnforcer::new();
        let first = serde_json::json!({"command": "build"});
        let second = serde_json::json!({"command": "test"});
        let error = anyhow::anyhow!("failure");
        enforcer.recovery_error("bash", &first, &error);
        enforcer.recovery_error("bash", &second, &error);
        enforcer.record_recovery_success("Bash", &first);
        assert!(
            !enforcer
                .recovery_error("bash", &first, &error)
                .contains("Recovery checkpoint")
        );
        assert!(
            enforcer
                .recovery_error("bash", &second, &error)
                .contains("Recovery checkpoint")
        );
        enforcer.begin_turn(None);
        assert!(
            !enforcer
                .recovery_error("bash", &second, &error)
                .contains("Recovery checkpoint")
        );
    }

    #[test]
    fn recovery_history_is_bounded_and_evicts_old_failures() {
        let mut enforcer = BudgetEnforcer::new();
        let error = anyhow::anyhow!("failure");
        for index in 0..100 {
            enforcer.recovery_error("read", &serde_json::json!({"path": index}), &error);
        }
        assert_eq!(enforcer.recent_failures.len(), 16);
        assert!(
            !enforcer
                .recovery_error("read", &serde_json::json!({"path": 0}), &error)
                .contains("Recovery checkpoint")
        );
    }

    #[test]
    fn aliases_share_degradation_and_recovery_state() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.record_result("functions.shell_exec", false);
        enforcer.record_result("Bash", false);
        assert_eq!(enforcer.consecutive_failures("shell"), 2);
        assert!(enforcer.is_degraded("bash"));
        let contract = make_contract(ContractPhase::Report);
        assert!(matches!(
            enforcer.record_call("functions.Bash", &contract),
            BudgetVerdict::Rejected(_)
        ));
        enforcer.record_result("bash", true);
        assert!(!enforcer.is_degraded("Bash"));
        assert!(enforcer.record_call("shell_exec", &contract).is_allowed());
    }

    #[test]
    fn record_result_tracks_failures() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.record_result("browser", false);
        enforcer.record_result("browser", false);
        assert!(enforcer.is_degraded("browser"));
        assert_eq!(enforcer.consecutive_failures("browser"), 2);
    }

    #[test]
    fn record_result_success_resets_failures() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.record_result("browser", false);
        enforcer.record_result("browser", true);
        assert!(!enforcer.is_degraded("browser"));
        assert_eq!(enforcer.consecutive_failures("browser"), 0);
    }

    /// A tool that reached the degraded threshold and then succeeded must be
    /// cleared, not left degraded forever.
    ///
    /// `record_result_success_resets_failures` above cannot catch a missing
    /// `degraded_tools.remove`: it only accumulates one failure before the
    /// success, so the tool was never inserted in the first place. This one
    /// crosses the threshold (2 failures), confirms it is degraded, then
    /// succeeds — which is the sequence a transient failure produces.
    #[test]
    fn success_clears_a_tool_that_was_already_degraded() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.record_result("webfetch", false);
        enforcer.record_result("webfetch", false);
        assert!(enforcer.is_degraded("webfetch"), "2 failures must degrade");

        enforcer.record_result("webfetch", true);
        assert!(
            !enforcer.is_degraded("webfetch"),
            "a recovered tool must not stay degraded"
        );
        assert_eq!(enforcer.consecutive_failures("webfetch"), 0);
    }

    /// A degraded tool is still rejected once the goal is satisfiable without
    /// it — and that must key off `contract.phase`, which is the only phase
    /// source that actually advances. `current_phase` was pinned at `Recon`
    /// forever, so this branch was previously unreachable.
    #[test]
    fn degraded_tool_is_rejected_in_the_report_phase() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.record_result("webfetch", false);
        enforcer.record_result("webfetch", false);

        let contract = make_contract(ContractPhase::Report);
        match enforcer.record_call("webfetch", &contract) {
            BudgetVerdict::Rejected(_) => {}
            other => panic!("expected Rejected in the Report phase, got {other:?}"),
        }
    }

    /// The contract's own budgets must be enforced, not the hardcoded defaults.
    #[test]
    fn configured_budget_is_an_advisory_checkpoint() {
        let mut enforcer = BudgetEnforcer::new();
        let mut contract = make_contract(ContractPhase::Execute);
        // Default `execute` budget is 20 calls; make this contract much tighter.
        contract.budgets.execute.max_calls = 2;

        assert!(enforcer.record_call("read", &contract).is_allowed());
        assert!(enforcer.record_call("read", &contract).is_allowed());
        let checkpoint = enforcer.record_call("read", &contract);
        assert!(matches!(checkpoint, BudgetVerdict::OverBudget(_)));
        assert!(checkpoint.is_allowed());
        assert!(matches!(
            enforcer.record_call("read", &contract),
            BudgetVerdict::Allowed
        ));
    }

    /// `begin_turn` must reset the per-phase counters, otherwise a long session
    /// carries one turn's progress counters into the next.
    #[test]
    fn begin_turn_resets_phase_counters() {
        let mut enforcer = BudgetEnforcer::new();
        let contract = make_contract(ContractPhase::Execute);
        for _ in 0..19 {
            enforcer.record_call("read", &contract);
        }
        enforcer.begin_turn(Some(ContractPhase::Execute));
        assert!(enforcer.record_call("read", &contract).is_allowed());
    }

    #[test]
    fn post_goal_calls_tracking() {
        let mut enforcer = BudgetEnforcer::new();
        let contract = make_contract(ContractPhase::Execute);

        // Simulate 5 calls
        for _ in 0..5 {
            enforcer.record_call("read", &contract);
        }

        // Goal achieved at call 3
        enforcer.mark_goal_achieved();

        // 2 more calls
        for _ in 0..2 {
            enforcer.record_call("read", &contract);
        }

        assert_eq!(enforcer.post_goal_calls(), 2);
        assert_eq!(enforcer.total_calls(), 7);
    }

    #[test]
    fn completed_call_result_is_served_for_an_identical_repeat() {
        let mut enforcer = BudgetEnforcer::new();
        let input = serde_json::json!({"path": "src/main.rs"});
        enforcer.record_completed_call("read", &input, "fn main() {}".to_string());
        let (content, _) = enforcer
            .completed_call_content("read", &input)
            .expect("identical repeat must hit the cache");
        assert_eq!(content, "fn main() {}");
        // A different input is a different question.
        let other = serde_json::json!({"path": "src/lib.rs"});
        assert!(enforcer.completed_call_content("read", &other).is_none());
        // Aliases resolve to the same tool, so they share the record.
        assert!(
            enforcer
                .completed_call_content("read_file", &input)
                .is_some()
        );
    }

    #[test]
    fn completed_call_cache_is_bounded_and_turn_scoped() {
        let mut enforcer = BudgetEnforcer::new();
        for index in 0..(COMPLETED_CALL_CACHE_CAP + 8) {
            enforcer.record_completed_call(
                "read",
                &serde_json::json!({"path": index}),
                format!("contents {index}"),
            );
        }
        assert_eq!(enforcer.completed_calls.len(), COMPLETED_CALL_CACHE_CAP);
        // The oldest entries were evicted; the newest survive.
        assert!(
            enforcer
                .completed_call_content("read", &serde_json::json!({"path": 0}))
                .is_none()
        );
        assert!(
            enforcer
                .completed_call_content(
                    "read",
                    &serde_json::json!({"path": COMPLETED_CALL_CACHE_CAP + 7})
                )
                .is_some()
        );
        // A new turn starts with an empty cache: last turn's answers are
        // not this turn's evidence.
        enforcer.begin_turn(None);
        assert!(
            enforcer
                .completed_call_content(
                    "read",
                    &serde_json::json!({"path": COMPLETED_CALL_CACHE_CAP + 7})
                )
                .is_none()
        );
    }

    #[test]
    fn done_latch_engages_when_this_turns_work_completes() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.note_todo_baseline(true, false);
        assert!(!enforcer.done_latched());
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(enforcer.done_latched());
        // The latch reports its engagement once.
        assert!(!enforcer.observe_todo_completion(true, true));
    }

    #[test]
    fn done_latch_ignores_a_list_completed_before_the_turn_began() {
        let mut enforcer = BudgetEnforcer::new();
        // Stale leftovers: everything was already done when the turn began.
        enforcer.note_todo_baseline(true, true);
        assert!(!enforcer.observe_todo_completion(true, true));
        assert!(!enforcer.done_latched());
        // But work this turn adds on top of the stale list is its own:
        // once the list shows open work and then completes, the latch
        // engages.
        assert!(!enforcer.observe_todo_completion(true, false));
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(enforcer.done_latched());
    }

    #[test]
    fn done_latch_covers_work_created_and_finished_within_the_turn() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.note_todo_baseline(false, false);
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(enforcer.done_latched());
        // And a fresh turn releases it.
        enforcer.begin_turn(None);
        assert!(!enforcer.done_latched());
    }

    #[test]
    fn follow_up_replaces_completed_baseline_without_resetting_turn_budget() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.note_todo_baseline(true, false);
        enforcer.phase_calls = 7;
        assert!(enforcer.observe_todo_completion(true, true));
        enforcer.note_todo_baseline(true, true);
        assert!(!enforcer.done_latched());
        assert_eq!(enforcer.phase_calls, 7);
        assert!(!enforcer.observe_todo_completion(true, true));
        assert!(!enforcer.observe_todo_completion(true, false));
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(!enforcer.observe_todo_completion(false, false));
        assert!(!enforcer.done_latched());
    }

    #[test]
    fn done_latch_needs_a_nonempty_fully_completed_list() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.note_todo_baseline(true, false);
        assert!(!enforcer.observe_todo_completion(false, true));
        assert!(!enforcer.observe_todo_completion(true, false));
        assert!(!enforcer.done_latched());
    }

    /// Regression: the latch is not one-way.
    ///
    /// A one-way latch deadlocked the whole session. Sequence, observed
    /// live: this turn's list completes → latch engages → the user sends a
    /// new instruction → the model writes a fresh list with open items →
    /// the latch was still engaged, so every action tool (including the
    /// `todo` call that would have opened the new work) was refused, for
    /// the rest of the session and across reloads, with no in-session
    /// escape. New open work must release the latch.
    #[test]
    fn done_latch_releases_when_new_open_work_is_recorded() {
        let mut enforcer = BudgetEnforcer::new();
        enforcer.note_todo_baseline(true, false);
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(enforcer.done_latched());
        // A new instruction arrives and the agent records fresh open work.
        assert!(!enforcer.observe_todo_completion(true, false));
        assert!(
            !enforcer.done_latched(),
            "recording new open work must release the latch, or the session deadlocks"
        );
        // The new work completing again re-engages it, exactly once.
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(enforcer.done_latched());
        assert!(!enforcer.observe_todo_completion(true, true));
    }

    /// The release must also work when the latch engaged without a
    /// turn-start baseline (the "no baseline recorded" path).
    #[test]
    fn done_latch_release_works_without_a_recorded_baseline() {
        let mut enforcer = BudgetEnforcer::new();
        assert!(enforcer.observe_todo_completion(true, true));
        assert!(enforcer.done_latched());
        assert!(!enforcer.observe_todo_completion(true, false));
        assert!(!enforcer.done_latched());
    }

    #[test]
    fn phase_transition_resets_counters() {
        let mut enforcer = BudgetEnforcer::new();
        let contract = make_contract(ContractPhase::Recon);

        for _ in 0..3 {
            enforcer.record_call("read", &contract);
        }

        enforcer.transition_phase(ContractPhase::Execute);
        assert_eq!(enforcer.phase_calls, 0);
    }
}
