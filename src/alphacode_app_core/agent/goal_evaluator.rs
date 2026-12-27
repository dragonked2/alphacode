use crate::alphacode_task_types::goal_contract::{
    ContractPhase, CriterionEvidence, EvidenceTier, GoalContract, StopPolicy, TerminalEvidence,
    ToolObservation,
};

/// Evaluates tool outputs against a GoalContract's success criteria to detect
/// terminal state. This is the runtime enforcement layer that replaces
/// "termination delegated to the model's vibes."
pub struct GoalEvaluator;

impl GoalEvaluator {
    /// Evaluate tool output against the contract. Returns `Some(TerminalEvidence)`
    /// if a terminal condition is met, `None` otherwise.
    pub fn evaluate(
        contract: &mut GoalContract,
        observation: &ToolObservation<'_>,
    ) -> Option<TerminalEvidence> {
        if contract.is_terminal() {
            return None; // already terminated
        }

        contract.observe(observation);
        match contract.stop_policy {
            StopPolicy::FirstAuthoritativeEvidence => Self::check_first_authoritative(contract),
            StopPolicy::AllCriteriaSatisfied => Self::check_all_satisfied(contract),
            StopPolicy::MostCriteriaSatisfied { threshold } => {
                Self::check_most_satisfied(contract, threshold)
            }
        }
    }

    /// Check if any Authoritative-tier criterion is satisfied by tool output.
    fn check_first_authoritative(contract: &GoalContract) -> Option<TerminalEvidence> {
        for (i, criterion) in contract.success_criteria.iter().enumerate() {
            if criterion.tier != EvidenceTier::Authoritative {
                continue;
            }
            if contract.criterion_verified(i) {
                return Some(TerminalEvidence {
                    criterion_index: i,
                    tier: criterion.tier,
                    description: criterion.statement.clone(),
                    observed_at: chrono::Utc::now(),
                });
            }
        }
        None
    }

    /// Check if all criteria (any tier) are satisfied.
    fn check_all_satisfied(contract: &GoalContract) -> Option<TerminalEvidence> {
        if contract.success_criteria.is_empty() {
            return None;
        }

        let all_met = contract
            .success_criteria
            .iter()
            .enumerate()
            .all(|(index, _)| contract.criterion_verified(index));

        if all_met {
            // Find the highest-tier evidence
            let highest = contract
                .success_criteria
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| c.tier)
                .map(|(i, c)| (i, c.clone()));

            if let Some((idx, criterion)) = highest {
                return Some(TerminalEvidence {
                    criterion_index: idx,
                    tier: criterion.tier,
                    description: format!(
                        "All {} criteria satisfied",
                        contract.success_criteria.len()
                    ),
                    observed_at: chrono::Utc::now(),
                });
            }
        }
        None
    }

    /// Check if a threshold of criteria are satisfied.
    fn check_most_satisfied(contract: &GoalContract, threshold: f64) -> Option<TerminalEvidence> {
        let total = contract.success_criteria.len();
        if total == 0 || !(0.0..=1.0).contains(&threshold) {
            return None;
        }
        let mut satisfied = 0;
        let highest = contract
            .success_criteria
            .iter()
            .enumerate()
            .filter(|(index, _)| contract.criterion_verified(*index))
            .inspect(|_| satisfied += 1)
            .min_by_key(|(_, criterion)| criterion.tier);
        let (criterion_index, criterion) = highest?;
        if (satisfied as f64 / total as f64) < threshold {
            return None;
        }
        Some(TerminalEvidence {
            criterion_index,
            tier: criterion.tier,
            description: format!(
                "{satisfied}/{total} criteria satisfied (threshold: {:.0}%)",
                threshold * 100.0
            ),
            observed_at: chrono::Utc::now(),
        })
    }

    /// Build a system-reminder injection for terminal state.
    pub fn terminal_reminder(evidence: &TerminalEvidence) -> String {
        format!(
            "<system-reminder>\nSuccess criterion #{} satisfied by {:?} evidence: \"{}\"\nProduce the final report now. Further tool calls will be rejected.\n</system-reminder>",
            evidence.criterion_index + 1,
            evidence.tier,
            evidence.description
        )
    }

    /// Check if a tool call should be rejected given a terminal contract.
    pub fn should_reject_tool_call(contract: &GoalContract, tool_name: &str) -> bool {
        if !contract.is_terminal() {
            return false;
        }
        // Allow report-adjacent tools but reject action tools
        !matches!(
            crate::alphacode_tool_types::resolve_tool_name(tool_name),
            "read" | "read_file" | "file_read" | "git_status" | "git_log" | "git_diff"
        )
    }
}

/// The hunt goal-persistence decision: may this reply end the turn, or
/// must the hunt continue?
///
/// A hunt stops for exactly four reasons — goal met with proof, coverage
/// exhausted with Blockers/Not-Tested accounting, budget spent, operator
/// stop. Everything else that looks like a stop (announced continuation
/// with no tool call, permission/option-asking with an actionable path,
/// a question while leads/coverage remain open) is non-terminal. The
/// budget input is the caller's existing per-turn continuation counter:
/// persistence lives *inside* that budget, so this can never spin a turn
/// forever — when the budget is spent the turn ends and the state flush
/// (session + engagement record) is what resume reconstructs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HuntPersistenceDecision {
    Continue(crate::todo::HuntStopReason),
    MayStop,
}

pub fn hunt_persistence_decision(
    reply_text: &str,
    context: &crate::todo::HuntContinuationContext,
    goal_met_with_proof: bool,
    budget_spent: bool,
    operator_stop: bool,
) -> HuntPersistenceDecision {
    if goal_met_with_proof || budget_spent || operator_stop {
        return HuntPersistenceDecision::MayStop;
    }
    match crate::todo::hunt_turn_needs_continuation(reply_text, context) {
        Some(reason) => HuntPersistenceDecision::Continue(reason),
        None => HuntPersistenceDecision::MayStop,
    }
}

impl super::Agent {
    /// Identify whether the most recent synthetic continuation already asked
    /// for one of the TODO quality reviews. This survives process restarts
    /// because it is derived from the persisted conversation, avoiding a
    /// separate counter that could drift from the actual delivered prompt.
    fn previous_todo_quality_gate(&self) -> (bool, bool) {
        let Some(message) = self.session.messages.iter().rev().find(|message| {
            message.role == crate::alphacode_message_types::Role::User
                && message.display_role.is_none()
                && !message.content.is_empty()
                && !message.content.iter().all(|block| {
                    matches!(
                        block,
                        crate::alphacode_message_types::ContentBlock::ToolResult { .. }
                    )
                })
        }) else {
            return (false, false);
        };
        let text = message.content_preview();
        if !crate::todo::is_auto_poke_message(&text) {
            return (false, false);
        }
        let summary = crate::todo::auto_poke_display_summary(&text);
        let completion = text.contains(crate::todo::TODO_COMPLETION_CONTINUATION_MESSAGE)
            || text.contains("Completion review:")
            || summary == Some("Reviewing completion evidence...");
        let confidence_spike = text
            .contains(crate::todo::TODO_CONFIDENCE_SPIKE_CONTINUATION_MESSAGE)
            || text.contains("review confidence changes on")
            || summary == Some("Reviewing a confidence change...");
        (completion, confidence_spike)
    }

    /// An interrupted or handed-off rerun has no completed observation yet.
    /// Revoke its old verification without treating a notice as new evidence.
    pub(super) fn invalidate_goal_tool_result(
        &mut self,
        call: &crate::alphacode_message_types::ToolCall,
    ) {
        if let Some(contract) = &mut self.goal_contract {
            contract.observe(&ToolObservation {
                tool_call_id: &call.id,
                tool_name: crate::alphacode_tool_types::resolve_tool_name(&call.name),
                input: &call.input,
                metadata: None,
                succeeded: false,
            });
            // The just-observed handoff/reload means the previous successful
            // result no longer describes this invocation. Keep that revocation
            // in memory even if persistence fails: rolling it back would let
            // stale evidence authorize a terminal decision during this process.
            // `persist_goal_contract` logs the failure so a later checkpoint or
            // restart recovery can repair the durable copy.
            let _ = self.persist_goal_contract();
        }
    }

    fn persist_goal_contract(&self) -> bool {
        let Some(contract) = self.goal_contract.as_ref() else {
            return true;
        };
        if let Err(error) = crate::mission::save_goal_contract(&self.session.id, contract) {
            crate::logging::warn(&format!(
                "Unable to persist goal verification state: {error}"
            ));
            return false;
        }
        true
    }

    /// Deliver deferred TODO quality observations before a turn can report
    /// completion. Save the reminder before clearing its source log so a crash
    /// cannot lose the only copy of the required review.
    pub(super) fn deliver_deferred_todo_gate_digest(&mut self) -> bool {
        let session_id = self.session.id.clone();
        let observations = match crate::todo::load_gate_observations(&session_id) {
            Ok(observations) => Some(observations),
            Err(error) => {
                crate::logging::warn(&format!(
                    "Unable to load deferred TODO gate observations for {session_id}: {error:#}"
                ));
                None
            }
        };
        let mut reminders = Vec::new();
        let mut observations_reviewed = false;
        if let Some(observations) = observations.as_ref().filter(|items| !items.is_empty()) {
            match (
                crate::todo::load_plan(&session_id),
                crate::todo::load_goals(&session_id),
            ) {
                (Ok(plan), Ok(goals)) => {
                    if let Some(digest) =
                        crate::todo::build_gate_digest(observations, &plan, &goals)
                    {
                        reminders.push(digest);
                    }
                    observations_reviewed = true;
                }
                (Err(error), _) | (_, Err(error)) => crate::logging::warn(&format!(
                    "Unable to load TODO state for deferred gate review in {session_id}: {error:#}"
                )),
            }
        }

        // The done latch identifies a list that moved from open to complete
        // during this turn. Review that transition once, without repeatedly
        // challenging older completed work on unrelated user turns.
        if self.budget_enforcer.done_latched() {
            match crate::todo::load_todos(&session_id) {
                Ok(todos) => {
                    let (previous_completion_gate, previous_spike_gate) =
                        self.previous_todo_quality_gate();
                    if crate::todo::completion_confidence_needs_validation(&todos) {
                        crate::telemetry::record_todo_gate(
                            crate::telemetry::TodoGateKind::Completion,
                        );
                        reminders.push(if previous_completion_gate {
                            crate::todo::build_todo_completion_repeat_message(&todos)
                        } else {
                            crate::todo::build_todo_completion_continuation_message(&todos)
                        });
                    } else if !crate::todo::spike_completed_todos(&todos).is_empty() {
                        crate::telemetry::record_todo_gate(
                            crate::telemetry::TodoGateKind::ConfidenceSpike,
                        );
                        reminders.push(if previous_spike_gate {
                            crate::todo::build_todo_confidence_spike_repeat_message(&todos)
                        } else {
                            crate::todo::build_todo_confidence_spike_continuation_message(&todos)
                        });
                    }
                }
                Err(error) => crate::logging::warn(&format!(
                    "Unable to load completed TODOs for confidence review in {session_id}: {error:#}"
                )),
            }
        }

        if reminders.is_empty() {
            if observations_reviewed
                && let Err(error) = crate::todo::clear_gate_observations(&session_id)
            {
                crate::logging::warn(&format!(
                    "Unable to clear resolved TODO gate observations for {session_id}: {error:#}"
                ));
            }
            return false;
        }

        self.add_message(
            crate::alphacode_message_types::Role::User,
            vec![crate::alphacode_message_types::ContentBlock::Text {
                text: reminders.join("\n\n"),
                cache_control: None,
            }],
        );
        if let Err(error) = self.session.save() {
            crate::logging::warn(&format!(
                "Unable to persist deferred TODO gate reminder for {session_id}: {error:#}"
            ));
            // The reminder remains in this live turn, and its observation log
            // remains durable for recovery if the process exits now.
            return true;
        }
        if observations_reviewed
            && let Err(error) = crate::todo::clear_gate_observations(&session_id)
        {
            crate::logging::warn(&format!(
                "Unable to clear delivered TODO gate observations for {session_id}: {error:#}"
            ));
        }
        crate::logging::info(&format!(
            "TODO_GATE_DIGEST action=deliver observations={} reminders={}",
            observations.as_ref().map_or(0, Vec::len),
            reminders.len()
        ));
        true
    }

    pub(super) fn terminal_goal_rejection(&self, tool_name: &str) -> Option<String> {
        self.goal_contract.as_ref().and_then(|contract| {
            GoalEvaluator::should_reject_tool_call(contract, tool_name)
                .then(|| "The goal contract is satisfied. Produce the final report now.".into())
        })
    }

    /// One admission rule for local and streaming execution. Call immediately
    /// before dispatch, since a preceding tool can satisfy the contract.
    pub(super) fn goal_tool_rejection(&mut self, tool_name: &str) -> Option<String> {
        if let Some(message) = self.terminal_goal_rejection(tool_name) {
            return Some(message);
        }
        let contract = self.goal_contract.as_ref()?;
        match self.budget_enforcer.record_call(tool_name, contract) {
            super::budget_enforcer::BudgetVerdict::Rejected(message) => Some(message),
            super::budget_enforcer::BudgetVerdict::OverBudget(message) => {
                crate::logging::info(&format!("Goal checkpoint due: {message}"));
                None
            }
            super::budget_enforcer::BudgetVerdict::Allowed => None,
        }
    }

    /// The session's todo-list state as `(has_todos, all_completed)`.
    /// A read failure is distinct from a successfully cleared plan.
    fn todo_completion_state(&mut self) -> Option<(bool, bool)> {
        let todos = crate::todo::load_todos(&self.session.id).ok()?;
        self.budget_enforcer
            .checkpoint
            .refresh(&self.session.id, &todos);
        let has_todos = !todos.is_empty();
        let all_completed = has_todos
            && todos
                .iter()
                .all(|todo| todo.status.eq_ignore_ascii_case("completed"));
        Some((has_todos, all_completed))
    }

    /// Record the todo-list baseline at turn start, next to `begin_turn`.
    /// A list already fully completed here is an earlier turn's leftovers
    /// and must not latch this turn shut.
    pub(super) fn note_todo_baseline(&mut self) {
        let (has_todos, all_completed) = self.todo_completion_state().unwrap_or((false, false));
        self.budget_enforcer
            .checkpoint
            .capture_resume(&self.session.messages);
        self.budget_enforcer
            .note_todo_baseline(has_todos, all_completed);
    }

    /// Re-read the todo list after one of this turn's own todo writes and
    /// feed the done latch. Called from the tool-result recorders, so both
    /// the serial and streaming paths observe the same transition.
    pub(super) fn refresh_todo_latch(&mut self, metadata: Option<&serde_json::Value>) {
        // Older result producers lack the marker. Preserve their disk-based
        // behavior, but never infer a write from a read or rejected update.
        if metadata
            .and_then(|value| value.get("todo_list_written"))
            .and_then(serde_json::Value::as_bool)
            == Some(false)
        {
            return;
        }
        let Some((has_todos, all_completed)) = self.todo_completion_state() else {
            return;
        };
        if self
            .budget_enforcer
            .observe_todo_completion(has_todos, all_completed)
        {
            crate::logging::info("Done latch engaged: this turn's tracked work is fully completed");
        }
    }

    /// Refuse new action calls once this turn's tracked work is done.
    ///
    /// Mission-less turns had no termination anchor at all: the contract
    /// machinery above only exists when a mission is active, so a plain
    /// task's "done" was purely the model's call — and a model that had
    /// already written its final report kept assigning itself new work
    /// (the 158-call security-page session: three completion declarations,
    /// then thousands of lines of re-verification and a fresh todo list).
    /// The latch is that anchor for mission-less turns. Report-adjacent
    /// read-only tools stay allowed, mirroring the terminal-contract rule,
    /// so the final summary can still verify what it cites.
    pub(super) fn done_latch_rejection(
        &self,
        tool_name: &str,
        input: Option<&serde_json::Value>,
    ) -> Option<String> {
        if self.goal_contract.is_some() || !self.budget_enforcer.done_latched() {
            return None;
        }
        // Plan-management and report-adjacent tools stay allowed; see
        // `done_latch_exempt_tool`. Allowing `todo`/`plan` is what keeps a
        // finished session able to accept a new instruction instead of
        // deadlocking every tool call.
        if done_latch_exempt_call(tool_name, input) {
            return None;
        }
        // Hunt bookkeeping is not new work: recording, reopening,
        // classifying, verifying, or exporting leads after the todo list
        // completed was refused wholesale in a live hunt, forcing a fake
        // todo reopen. Only `execute` (dispatching a probe) is new work
        // and stays gated; oob poll/list/stop are observation/cleanup.
        let resolved = crate::alphacode_tool_types::resolve_tool_name(tool_name);
        let action = input
            .and_then(|value| value.get("action"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if resolved == "investigation" && action != "execute" {
            return None;
        }
        if resolved == "oob" && matches!(action, "poll" | "list" | "stop") {
            return None;
        }
        Some(format!(
            "[done-latch] Refused `{resolved}`{}: this turn's tracked tasks are all \
             complete, so new action calls are paused. This is a completion latch, not a \
             tool failure. Summarize the results, or — if requested work remains \
             (including hunt coverage gaps or blocked leads in the investigation ledger, \
             which todo completion does not override) — reopen or add a todo item first; \
             that re-arms tool execution. Read-only observation (read/ls/alphagrep/\
             websearch/webfetch, skill_manage read/list/info/search/load, read-only \
             httpflow/http/browser actions, investigation bookkeeping) stays allowed.",
            if action.is_empty() {
                String::new()
            } else {
                format!(" action={action}")
            }
        ))
    }

    /// Serve a substantially identical read-only call from this turn's
    /// recorded results instead of re-executing it.
    ///
    /// Repetition inside a turn is pure waste when the question and the
    /// inputs are unchanged: the same page fetched sixteen times in one
    /// session returned the same bytes fifteen times. Only read-only calls
    /// are served — a mutating or external-effect call must really run
    /// (or really be refused), never be replayed from a cache. The served
    /// content names its provenance so the model knows it is looking at
    /// the earlier observation, and can vary the input if it genuinely
    /// needs a fresh one.
    pub(super) async fn repetition_short_circuit(
        &mut self,
        call: &crate::alphacode_message_types::ToolCall,
    ) -> Option<String> {
        if !self.budget_enforcer.has_completed_reads() {
            return None;
        }
        let class = self
            .registry
            .execution_class_ref(&call.name, &call.input)
            .await;
        if class != crate::alphacode_tool_core::ToolExecutionClass::ReadOnly {
            self.budget_enforcer.invalidate_completed_reads();
            return None;
        }
        let (content, completed_at_call) = self
            .budget_enforcer
            .completed_call_content(&call.name, &call.input)?;
        Some(format!(
            "[Repeated call — not re-executed] This exact {} call already completed at call \
             {completed_at_call} of this turn and its result is unchanged on record. Vary the \
             input if you need a different or fresher observation.\n\n{content}",
            crate::alphacode_tool_types::resolve_tool_name(&call.name),
        ))
    }

    /// Compose goal tracking identically for streaming and non-streaming turns.
    pub(super) fn initialize_goal_contract(&mut self) {
        let mission = match crate::mission::load(&self.session.id) {
            Ok(mission) => mission,
            Err(error) => {
                crate::logging::warn(&format!("Unable to refresh goal contract: {error}"));
                return;
            }
        };
        let fresh = match mission
            .as_ref()
            .filter(|mission| mission.status == crate::mission::MissionStatus::Active)
        {
            Some(mission) => match crate::mission::restore_goal_contract(mission) {
                Ok(contract) => contract,
                Err(error) => {
                    crate::logging::warn(&format!(
                        "Unable to restore persisted goal-contract progress: {error:#}"
                    ));
                    // Keep any live contract intact; do not erase criterion
                    // evidence because the saved JSON was malformed.
                    return;
                }
            },
            None => None,
        };
        let fresh = match (&self.goal_contract, &fresh) {
            (Some(current), Some(fresh))
                if current.objective == fresh.objective
                    && current.success_criteria == fresh.success_criteria
                    && current.stop_policy == fresh.stop_policy =>
            {
                Some(current.clone())
            }
            (_, fresh) => fresh.clone(),
        };
        let unchanged = match (&self.goal_contract, &fresh) {
            (Some(current), Some(fresh)) => {
                current.objective == fresh.objective
                    && current.success_criteria == fresh.success_criteria
                    && current.stop_policy == fresh.stop_policy
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.goal_contract = fresh;
            crate::telemetry::waste_metrics::begin_contract();
        }
        self.persist_goal_contract();
    }

    /// Observe native metadata, which survives output truncation. Both recorders
    /// call this after storing the result so the reminder follows its evidence.
    pub(super) fn evaluate_goal_tool_result(
        &mut self,
        call: &crate::alphacode_message_types::ToolCall,
        output: Option<&crate::alphacode_tool_types::ToolOutput>,
    ) -> Option<String> {
        let observation = ToolObservation {
            tool_call_id: &call.id,
            tool_name: crate::alphacode_tool_types::resolve_tool_name(&call.name),
            input: &call.input,
            metadata: output.and_then(|output| output.metadata.as_ref()),
            succeeded: output.is_some(),
        };
        // Snapshot only the fields evaluation can mutate: `observe` touches
        // `criterion_evidence` alone and `mark_terminal` touches
        // `terminal_evidence`/`phase`. Cloning the whole contract (objective,
        // criteria, budgets) on every tool result just to roll back those
        // three fields was wasted allocation; if evaluation ever learns to
        // mutate another field, this snapshot must grow with it.
        let previous_state: Option<(
            Vec<CriterionEvidence>,
            Option<TerminalEvidence>,
            ContractPhase,
        )> = self.goal_contract.as_ref().map(|contract| {
            (
                contract.criterion_evidence.clone(),
                contract.terminal_evidence.clone(),
                contract.phase,
            )
        });
        let evidence = self.goal_contract.as_mut().and_then(|contract| {
            let evidence = GoalEvaluator::evaluate(contract, &observation);
            if let Some(evidence) = &evidence {
                contract.mark_terminal(evidence.clone());
            }
            evidence
        });
        // Persist only when evaluation actually changed the contract.
        // `save_goal_contract` loads and parses the mission file and
        // serializes the contract to a `Value` just to discover nothing
        // changed, and this runs on every tool result. Nuance: an unchanged
        // evaluation no longer repairs (or reports) a mission file that was
        // deleted or edited externally since the last persist — the next
        // actual state change, turn-start initialization, or invalidation
        // still persists and surfaces that failure, with rollback below
        // keeping live and durable evidence in sync.
        let changed = match (&self.goal_contract, &previous_state) {
            (Some(contract), Some((prev_evidence, prev_terminal, prev_phase))) => {
                contract.criterion_evidence != *prev_evidence
                    || contract.terminal_evidence != *prev_terminal
                    || contract.phase != *prev_phase
            }
            (None, None) => false,
            _ => true,
        };
        if changed && !self.persist_goal_contract() {
            // Keep live and durable evidence in sync. In particular, do not
            // report terminal success or reject later tools based on state
            // that would disappear after a restart. A later observation can
            // retry the save while retaining the prior durable verification.
            if let (Some(contract), Some((prev_evidence, prev_terminal, prev_phase))) =
                (&mut self.goal_contract, previous_state)
            {
                contract.criterion_evidence = prev_evidence;
                contract.terminal_evidence = prev_terminal;
                contract.phase = prev_phase;
            }
            return None;
        }
        let evidence = evidence?;
        self.budget_enforcer.mark_goal_achieved();
        crate::telemetry::waste_metrics::mark_goal_achieved(self.budget_enforcer.total_calls());
        crate::logging::info(&format!(
            "Goal evidence: criterion={} tool={} call={}",
            evidence.criterion_index, observation.tool_name, observation.tool_call_id,
        ));
        Some(GoalEvaluator::terminal_reminder(&evidence))
    }

    pub(super) fn observe_goal_tool_result(
        &mut self,
        call: &crate::alphacode_message_types::ToolCall,
        output: Option<&crate::alphacode_tool_types::ToolOutput>,
    ) {
        let reminder = self.evaluate_goal_tool_result(call, output);
        self.append_goal_reminder(reminder);
    }

    pub(super) fn append_goal_reminder(&mut self, reminder: Option<String>) {
        if let Some(reminder) = reminder {
            self.add_message(
                crate::alphacode_message_types::Role::User,
                vec![crate::alphacode_message_types::ContentBlock::Text {
                    text: reminder,
                    cache_control: None,
                }],
            );
        }
    }

    /// SDK-native requests use the same admission and evidence rules. Return
    /// the reminder inside the native result so SDK tool/result ordering stays
    /// intact rather than inserting a history message during an open call.
    pub(super) async fn execute_native_goal_tool(
        &mut self,
        request_id: String,
        tool_name: String,
        input: serde_json::Value,
    ) -> crate::alphacode_app_core::provider::NativeToolResult {
        use crate::alphacode_app_core::provider::NativeToolResult;
        use crate::alphacode_app_core::tool::{ToolContext, ToolExecutionMode};
        use crate::alphacode_message_types::ToolCall;
        let call = ToolCall {
            id: request_id.clone(),
            name: tool_name,
            input: ToolCall::normalize_input_to_object(input),
            ..ToolCall::default()
        };
        if let Some(message) = call.validation_error().or_else(|| {
            self.validate_tool_allowed(&call.name)
                .err()
                .map(|error| error.to_string())
        }) {
            return NativeToolResult::error(request_id, message);
        }
        if let Some(message) = self.goal_tool_rejection(&call.name) {
            return NativeToolResult::error(request_id, message);
        }
        let ctx = ToolContext {
            session_id: self.session.id.clone(),
            message_id: self.session.id.clone(),
            tool_call_id: request_id.clone(),
            working_dir: self.working_dir().map(std::path::PathBuf::from),
            stdin_request_tx: self.stdin_request_tx.clone(),
            graceful_shutdown_signal: Some(self.graceful_shutdown.clone()),
            execution_mode: ToolExecutionMode::AgentTurn,
        };
        crate::telemetry::record_tool_call();
        let result = self
            .registry
            .execute(&call.name, call.input.clone(), ctx)
            .await;
        self.budget_enforcer
            .record_result(&call.name, result.is_ok());
        let reminder = self.evaluate_goal_tool_result(&call, result.as_ref().ok());
        match result {
            Ok(mut output) => {
                self.budget_enforcer
                    .record_recovery_success(&call.name, &call.input);
                if let Some(note) =
                    self.budget_enforcer
                        .success_note(&call.name, &call.input, &output.output)
                {
                    output.output.push_str("\n\n");
                    output.output.push_str(&note);
                }
                if let Some(reminder) = reminder {
                    output.output.push_str("\n\n");
                    output.output.push_str(&reminder);
                }
                NativeToolResult::success(request_id, output.output)
            }
            Err(error) => {
                crate::telemetry::record_tool_failure();
                NativeToolResult::error(
                    request_id,
                    self.budget_enforcer
                        .recovery_error(&call.name, &call.input, &error),
                )
            }
        }
    }
}

/// Tool names the done latch must always allow even when this turn's tracked
/// work is fully completed.
///
/// Report-adjacent read-only tools are allowed so the final summary can verify
/// what it cites. Plan-management tools are allowed because they are the
/// agent's only way to record *new* work: refusing them turned the latch into a
/// one-way door, so a finished session could not accept a new instruction —
/// the `todo` write that would open the new work was itself rejected, and with
/// it every other action tool. Writing a list with open items releases the latch
/// (`BudgetEnforcer::observe_todo_completion`), so allowing these tools restores
/// normal operation rather than only softening the refusal message.
pub(crate) fn done_latch_exempt_tool(tool_name: &str) -> bool {
    let resolved = crate::alphacode_tool_types::resolve_tool_name(tool_name);
    matches!(
        resolved,
        "read"
            | "read_file"
            | "file_read"
            | "ls"
            | "alphagrep"
            | "code_nav"
            | "websearch"
            | "webfetch"
            | "git_status"
            | "git_log"
            | "git_diff"
            | "todo"
            | "plan"
            | "cron"
            | "schedule"
            | "swarm"
            | "communicate"
    )
}

/// Per-action done-latch exemption for multi-action tools.
///
/// The name-only list above blocked pure observation that happened to live
/// behind a multi-action tool: session evidence (Dec 17-22) shows 62 tool
/// results replaced by the latch refusal, including `skill_manage`
/// read/list/search and read-only `httpflow` calls the final summary needed
/// to verify what it cited. Observation is not new work; only actions that
/// mutate state or dispatch new probes stay gated.
pub(crate) fn done_latch_exempt_call(tool_name: &str, input: Option<&serde_json::Value>) -> bool {
    if done_latch_exempt_tool(tool_name) {
        return true;
    }
    let resolved = crate::alphacode_tool_types::resolve_tool_name(tool_name);
    let action = input
        .and_then(|value| value.get("action"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let method = input
        .and_then(|value| value.get("method"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("GET")
        .trim()
        .to_ascii_uppercase();
    let read_only_method = matches!(method.as_str(), "GET" | "HEAD" | "OPTIONS");
    match resolved {
        // `load` is read-only per the tool's own execution class; only
        // reload/reload_all mutate the skill registry.
        "skill_manage" => matches!(
            action.as_str(),
            "" | "load" | "read" | "list" | "info" | "search"
        ),
        "httpflow" => match action.as_str() {
            "compare_preview" | "show_cookies" => true,
            "" | "request" => read_only_method,
            _ => false,
        },
        "http" => read_only_method,
        // Mirrors the browser tool's own pure-read (retryable) action set,
        // plus screenshot-free observation aliases.
        "browser" => matches!(
            action.as_str(),
            "status"
                | "list_tabs"
                | "get_active_tab"
                | "list_frames"
                | "get_content"
                | "snapshot"
                | "interactables"
                | "wait"
                | "get_cookies"
                | "list_cookies"
                | "network_log"
        ),
        "investigation" => action != "execute",
        "oob" => matches!(action.as_str(), "poll" | "list" | "stop"),
        // HAR corpus reads verify evidence the summary cites;
        // record/replay are new work. GraphQL introspection and ws
        // connects send fresh probes to the target, so they stay
        // gated like the httpflow graphql action.
        "har" => matches!(action.as_str(), "list" | "search"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_task_types::goal_contract::{CriterionCheck, SuccessCriterion};
    use serde_json::json;

    fn criterion(statement: &str, pointer: &str, tier: EvidenceTier) -> SuccessCriterion {
        SuccessCriterion {
            statement: statement.into(),
            tier,
            check: CriterionCheck::ToolMetadata {
                tool_name: "bash".into(),
                input: json!({"command": "verify"}),
                metadata_pointer: pointer.into(),
                expected: json!(0),
            },
        }
    }

    #[test]
    fn completion_requires_matching_call_and_native_metadata() {
        let mut contract = GoalContract::new("verify", vec![]);
        contract.success_criteria.push(criterion(
            "verified",
            "/process_exit_code",
            EvidenceTier::Authoritative,
        ));
        let input = json!({"command": "verify"});
        let metadata = json!({"process_exit_code": 0});
        let mut observation = ToolObservation {
            tool_call_id: "call-1",
            tool_name: "bash",
            input: &input,
            metadata: Some(&metadata),
            succeeded: true,
        };
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_some());
        observation.tool_name = "read";
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        observation.tool_name = "bash";
        observation.succeeded = false;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        observation.succeeded = true;
        observation.metadata = None;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
    }

    #[test]
    fn done_latch_exempts_plan_management_and_report_tools() {
        // Regression for the session deadlock: a completed todo list must not
        // block the plan tool, because that tool is how the agent records the
        // *next* instruction's work. If `todo` is refused here, every action
        // tool is refused with it and the session cannot proceed.
        for tool in [
            "todo",
            "plan",
            "cron",
            "schedule",
            "read",
            "read_file",
            "ls",
            "alphagrep",
            "code_nav",
            "websearch",
            "webfetch",
            "git_status",
            "swarm",
            "communicate",
        ] {
            assert!(
                done_latch_exempt_tool(tool),
                "{tool} must stay allowed while the done latch is engaged"
            );
        }
        // Action tools are still refused: the latch must keep its anchor
        // against a finished turn inventing more work.
        for tool in ["bash", "skill_manage", "write", "edit", "http", "browser"] {
            assert!(
                !done_latch_exempt_tool(tool),
                "{tool} must remain gated while the done latch is engaged"
            );
        }
    }

    #[test]
    fn done_latch_exempts_read_only_actions_per_action() {
        // Session evidence: skill_manage read/list/search and read-only
        // httpflow calls were refused wholesale by the name-only list.
        for (tool, input) in [
            ("skill_manage", json!({"action": "read"})),
            ("skill_manage", json!({"action": "list"})),
            ("skill_manage", json!({"action": "info"})),
            ("skill_manage", json!({"action": "search", "query": "idor"})),
            (
                "skill_manage",
                json!({"action": "load", "name": "bugbounty"}),
            ),
            ("httpflow", json!({"action": "compare_preview"})),
            ("httpflow", json!({"action": "show_cookies"})),
            ("httpflow", json!({"action": "request", "method": "GET"})),
            ("httpflow", json!({"url": "https://example.com"})),
            ("http", json!({"method": "HEAD"})),
            ("browser", json!({"action": "snapshot"})),
            ("browser", json!({"action": "list_tabs"})),
            ("investigation", json!({"action": "status"})),
            ("ls", json!({})),
            ("alphagrep", json!({"pattern": "todo"})),
            (
                "code_nav",
                json!({"action": "definition", "file": "src/lib.rs"}),
            ),
            (
                "code_nav",
                json!({"action": "references", "file": "src/lib.rs"}),
            ),
            ("websearch", json!({"query": "x"})),
            ("webfetch", json!({"url": "https://example.com"})),
            ("har", json!({"action": "list"})),
            ("har", json!({"action": "search", "query": "users/2"})),
            ("oob", json!({"action": "poll"})),
        ] {
            assert!(
                done_latch_exempt_call(tool, Some(&input)),
                "{tool} {input} is observation and must stay allowed"
            );
        }
        for (tool, input) in [
            ("skill_manage", json!({"action": "reload_all"})),
            ("httpflow", json!({"action": "request", "method": "POST"})),
            ("httpflow", json!({"action": "race"})),
            ("httpflow", json!({"action": "set_auth"})),
            ("http", json!({"method": "DELETE"})),
            ("browser", json!({"action": "click"})),
            ("browser", json!({"action": "eval"})),
            ("investigation", json!({"action": "execute"})),
            ("bash", json!({"command": "ls"})),
            (
                "har",
                json!({"action": "record", "url": "https://example.com"}),
            ),
            ("har", json!({"action": "replay", "index": 0})),
            (
                "graphql",
                json!({"action": "introspect", "url": "https://example.com/graphql"}),
            ),
            (
                "graphql",
                json!({"action": "batch", "url": "https://example.com/graphql", "query": "{ me { id } }"}),
            ),
            ("ws", json!({"url": "wss://example.com/socket"})),
            ("oob", json!({"action": "start"})),
            (
                "oob",
                json!({"action": "start_dns", "base_domain": "example.com"}),
            ),
        ] {
            assert!(
                !done_latch_exempt_call(tool, Some(&input)),
                "{tool} {input} is new work and must stay gated"
            );
        }
    }

    #[test]
    fn threshold_reports_evidence_from_a_satisfied_criterion() {
        let mut contract = GoalContract::new("verify", vec![]);
        contract.success_criteria = vec![
            criterion("unverified", "/missing", EvidenceTier::Authoritative),
            criterion("verified", "/process_exit_code", EvidenceTier::FirstParty),
        ];
        contract.stop_policy = StopPolicy::MostCriteriaSatisfied { threshold: 0.5 };
        let input = json!({"command": "verify"});
        let metadata = json!({"process_exit_code": 0});
        let observation = ToolObservation {
            tool_call_id: "call-1",
            tool_name: "bash",
            input: &input,
            metadata: Some(&metadata),
            succeeded: true,
        };
        let evidence = GoalEvaluator::evaluate(&mut contract, &observation).unwrap();
        assert_eq!(evidence.criterion_index, 1);
        assert_eq!(evidence.tier, EvidenceTier::FirstParty);
        contract.stop_policy = StopPolicy::AllCriteriaSatisfied;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        contract.stop_policy = StopPolicy::FirstAuthoritativeEvidence;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        for threshold in [-0.1, 1.1, f64::NAN] {
            contract.stop_policy = StopPolicy::MostCriteriaSatisfied { threshold };
            assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        }
    }

    #[test]
    fn all_criteria_accumulate_across_calls_and_failed_reruns_revoke_passes() {
        let mut contract = GoalContract::new("build and test", vec![]);
        let build = criterion("build", "/process_exit_code", EvidenceTier::FirstParty);
        let mut test = build.clone();
        test.statement = "test".into();
        if let CriterionCheck::ToolMetadata { input, .. } = &mut test.check {
            *input = json!({"command": "test"});
        }
        contract.success_criteria = vec![build, test];
        contract.stop_policy = StopPolicy::AllCriteriaSatisfied;
        let build_input = json!({"command": "verify"});
        let test_input = json!({"command": "test"});
        let metadata = json!({"process_exit_code": 0});
        let mut observation = ToolObservation {
            tool_call_id: "build-1",
            tool_name: "bash",
            input: &build_input,
            metadata: Some(&metadata),
            succeeded: true,
        };
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        observation.tool_call_id = "build-2";
        observation.succeeded = false;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        assert!(!contract.criterion_verified(0));
        observation.tool_call_id = "test-1";
        observation.input = &test_input;
        observation.succeeded = true;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_none());
        observation.tool_call_id = "build-3";
        observation.input = &build_input;
        assert!(GoalEvaluator::evaluate(&mut contract, &observation).is_some());
        assert_eq!(contract.criterion_evidence.len(), 2);
        contract.success_criteria[0].statement = "new requirement".into();
        assert!(!contract.criterion_verified(0));
    }

    #[test]
    fn rejects_actions_after_terminal_but_permits_report_reads() {
        let mut contract = GoalContract::new("test", vec![]);
        let evidence = TerminalEvidence {
            criterion_index: 0,
            tier: EvidenceTier::Authoritative,
            description: "verified".into(),
            observed_at: chrono::Utc::now(),
        };
        assert!(GoalEvaluator::terminal_reminder(&evidence).contains("Success criterion #1"));
        contract.mark_terminal(evidence);
        assert!(GoalEvaluator::should_reject_tool_call(&contract, "bash"));
        assert!(!GoalEvaluator::should_reject_tool_call(&contract, "read"));
    }

    #[test]
    fn hunt_persistence_continues_until_goal_coverage_budget_or_operator_stop() {
        let context = crate::todo::HuntContinuationContext {
            engagement_active: true,
            open_leads: 2,
            untested_coverage: 4,
            blocked_items: 1,
            next_hypothesis: Some("upload extension bypass".to_string()),
            ..Default::default()
        };
        let announced = "I'm continuing the hunt \u{2014} no more stopping.";
        assert_eq!(
            hunt_persistence_decision(announced, &context, false, false, false),
            HuntPersistenceDecision::Continue(crate::todo::HuntStopReason::AnnouncedContinuation)
        );
        // Each legitimate stop reason releases the turn.
        assert_eq!(
            hunt_persistence_decision(announced, &context, true, false, false),
            HuntPersistenceDecision::MayStop
        );
        assert_eq!(
            hunt_persistence_decision(announced, &context, false, true, false),
            HuntPersistenceDecision::MayStop
        );
        assert_eq!(
            hunt_persistence_decision(announced, &context, false, false, true),
            HuntPersistenceDecision::MayStop
        );
        // Outside a hunt, a genuine question still stops.
        assert_eq!(
            hunt_persistence_decision(
                "Which design do you want?",
                &crate::todo::HuntContinuationContext::default(),
                false,
                false,
                false
            ),
            HuntPersistenceDecision::MayStop
        );
    }
}
