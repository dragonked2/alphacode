#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{Tool, ToolContext, ToolOutput};
use crate::alphacode_app_core::bus::{Bus, BusEvent, TodoEvent};
use crate::alphacode_app_core::todo::{
    GateObservation, GateObservationKind, LOW_CLOSED_FEEDBACK_LOOP, LOW_INTENT_UNDERSTANDING,
    SEVERE_INTENT_MISUNDERSTANDING, TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE,
    TODO_OWNERSHIP_CONTINUATION_MESSAGE, TodoGoal, TodoGoalChange, TodoGoalField, TodoItem,
    TodoPlan, TodoPlanChange, TodoPlanField, append_gate_observations, load_goals, load_plan,
    load_todos, newly_completed_groups_have_sufficient_ownership, save_goals, save_plan,
    save_todos,
};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub struct TodoTool;

impl TodoTool {
    pub fn new() -> Self {
        Self
    }
}

/// Validate identities and canonicalize provider status aliases before writes.
fn validate_score(score: Option<u8>, label: &str) -> Result<()> {
    if score.is_some_and(|score| score > 100) {
        anyhow::bail!("{label} must be between 0 and 100");
    }
    Ok(())
}

fn validate_input_scores(input: &TodoInput) -> Result<()> {
    if let Some(plan) = &input.plan {
        validate_score(plan.understands_user_intent, "Plan understanding")?;
    }
    for goal in input.goals.iter().flatten() {
        validate_score(goal.closed_feedback_loop, "Goal feedback-loop score")?;
        validate_score(goal.end_to_end_ownership, "Goal ownership score")?;
    }
    Ok(())
}

/// Exact item shape shown in validation errors, filled with the
/// offending item's own values where they are usable so the caller can
/// copy, fix one field, and resend instead of guessing the schema.
fn todo_item_example(todo: &TodoItem, status: &str, completion_confidence: Value) -> String {
    json!({
        "id": if todo.id.trim().is_empty() { "my-task-id" } else { todo.id.trim() },
        "content": if todo.content.trim().is_empty() { "What to do" } else { todo.content.trim() },
        "status": status,
        "priority": if todo.priority.trim().is_empty() { "medium" } else { todo.priority.trim() },
        "blocked_by": [],
        "confidence": todo.confidence,
        "completion_confidence": completion_confidence,
    })
    .to_string()
}

fn slug_tokens(text: &str) -> std::collections::HashSet<String> {
    const STOPWORDS: &[&str] = &[
        "the",
        "a",
        "an",
        "to",
        "of",
        "and",
        "or",
        "first",
        "finish",
        "finished",
        "complete",
        "completed",
        "do",
        "done",
        "task",
        "todo",
        "item",
        "work",
        "before",
        "after",
        "then",
        "wait",
        "waiting",
        "for",
        "on",
    ];
    text.to_ascii_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty() && !STOPWORDS.contains(token))
        .map(str::to_string)
        .collect()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b_chars.len()).collect();
    for (i, a_ch) in a.chars().enumerate() {
        let mut current = vec![i + 1];
        for (j, b_ch) in b_chars.iter().enumerate() {
            let substitution = previous[j] + usize::from(a_ch != *b_ch);
            current.push(substitution.min(previous[j + 1] + 1).min(current[j] + 1));
        }
        previous = current;
    }
    previous[b_chars.len()]
}

/// Nearest existing todo id for a free-text or mistyped `blocked_by`
/// entry, matched against both ids and item content. Returns `None`
/// when nothing is close enough to suggest responsibly.
fn nearest_todo_id(blocker: &str, candidates: &[(String, String)]) -> Option<String> {
    let blocker_tokens = slug_tokens(blocker);
    let mut blocker_sorted: Vec<&String> = blocker_tokens.iter().collect();
    blocker_sorted.sort();
    let blocker_slug = blocker_sorted
        .iter()
        .map(|token| token.as_str())
        .collect::<Vec<_>>()
        .join("-");
    let mut best: Option<(f64, &str)> = None;
    for (id, content) in candidates {
        let candidate_tokens = slug_tokens(&format!("{id} {content}"));
        let overlap = blocker_tokens.intersection(&candidate_tokens).count() as f64;
        let union = blocker_tokens.union(&candidate_tokens).count() as f64;
        let token_score = if union == 0.0 { 0.0 } else { overlap / union };
        let mut id_tokens: Vec<String> = slug_tokens(id).into_iter().collect();
        id_tokens.sort();
        let id_slug = id_tokens.join("-");
        let longest = blocker_slug.len().max(id_slug.len()) as f64;
        let edit_score = if longest == 0.0 {
            0.0
        } else {
            1.0 - edit_distance(&blocker_slug, &id_slug) as f64 / longest
        };
        let score = token_score.max(edit_score * 0.9);
        if score >= 0.34 && best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, id));
        }
    }
    best.map(|(_, id)| id.to_string())
}

/// Returns non-blocking warnings (parallel starts ahead of a
/// prerequisite) for the tool output; hard errors still bail.
fn validate_todo_items(
    todos: &mut [TodoItem],
    require_completion_confidence: bool,
) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for todo in todos.iter_mut() {
        validate_score(todo.confidence, "Todo confidence")?;
        validate_score(todo.completion_confidence, "Todo completion confidence")?;
        todo.id = todo.id.trim().to_string();
        if todo.id.is_empty() || !ids.insert(todo.id.clone()) {
            anyhow::bail!("Todo ids must be nonempty and unique: '{}'", todo.id);
        }
        if todo.content.trim().is_empty() {
            anyhow::bail!("Todo '{}' has no content", todo.id);
        }
        todo.status = match todo.status.trim().to_ascii_lowercase().as_str() {
            "pending" | "queued" | "ready" | "todo" | "not_tried" | "not_started" | "not-tried"
            | "not-started" | "not tried" | "not started" => "pending",
            "in_progress" | "in-progress" | "in progress" | "running" | "active" | "started" => {
                "in_progress"
            }
            "completed" | "done" => "completed",
            "cancelled" | "canceled" => "cancelled",
            "blocked" => "blocked",
            _ => anyhow::bail!(
                "Invalid status for todo '{}': '{}'. Expected one of: pending, in_progress, completed, blocked, cancelled. Exact item shape: {}",
                todo.id,
                todo.status,
                todo_item_example(todo, "pending", Value::Null)
            ),
        }
        .to_string();
        if todo.status == "completed" {
            if require_completion_confidence && todo.completion_confidence.is_none() {
                anyhow::bail!(
                    "Completed todo '{}' is missing completion_confidence (required for every completed item). Add an evidence-backed 0-100 score for checks actually run; planning confidence is not copied automatically. Keep the item open if unfinished. Exact item shape (replace 90 with your evidence-backed score): {}",
                    todo.id,
                    todo_item_example(todo, "completed", json!(90))
                );
            }
        } else {
            // A reopen invalidates the previous completion assessment. Keep
            // confidence_history as the audit trail, but require a fresh score
            // if this item is completed again.
            todo.completion_confidence = None;
        }
    }

    // Dependencies must round-trip as real todo IDs. Validate the graph after
    // IDs and status aliases have been canonicalized so downstream consumers
    // (continuation, challenge context, and the TUI) see one consistent DAG.
    let dependency_status = todos
        .iter()
        .map(|todo| (todo.id.clone(), todo.status.clone()))
        .collect::<HashMap<_, _>>();
    let id_candidates: Vec<(String, String)> = todos
        .iter()
        .map(|todo| (todo.id.clone(), todo.content.clone()))
        .collect();
    for todo in todos.iter_mut() {
        let mut seen = std::collections::HashSet::new();
        todo.blocked_by.retain_mut(|blocker| {
            *blocker = blocker.trim().to_string();
            !blocker.is_empty() && seen.insert(blocker.clone())
        });
        for blocker in &todo.blocked_by {
            if blocker == &todo.id {
                anyhow::bail!("Todo '{}' cannot depend on itself", todo.id);
            }
            let Some(dependency_status) = dependency_status.get(blocker) else {
                // `blocked_by` holds ids from this same list, not free
                // text. Name the nearest valid id (fuzzy-matched on id
                // and content) plus the exact shape, so one corrected
                // resend fixes it instead of another guess.
                let suggestion = nearest_todo_id(blocker, &id_candidates);
                let valid_ids = id_candidates
                    .iter()
                    .take(20)
                    .map(|(id, _)| id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let example_id = suggestion
                    .clone()
                    .or_else(|| id_candidates.first().map(|(id, _)| id.clone()))
                    .unwrap_or_else(|| "existing-todo-id".to_string());
                anyhow::bail!(
                    "Todo '{}' depends on unknown todo id '{blocker}'. blocked_by must contain ids of todos in this same list, not free text.{} Valid ids: [{valid_ids}]. Exact shape: {{\"blocked_by\": [\"{example_id}\"]}}",
                    todo.id,
                    suggestion
                        .map(|id| format!(" Did you mean '{id}'?"))
                        .unwrap_or_default()
                );
            };
            // Parallel workstreams legitimately start before a
            // prerequisite finishes (and scaffold-generated dependencies
            // go stale): starting is allowed with a warning. Completing
            // ahead of an open prerequisite stays refused, with the
            // exact fixes named. A cancelled prerequisite satisfies the
            // dependency (it will never complete; blocking forever on it
            // stranded dependents).
            if dependency_status == "cancelled" {
                warnings.push(format!(
                    "Todo '{}' prerequisite '{}' was cancelled; dependency treated as satisfied and pruned",
                    todo.id, blocker
                ));
            } else if todo.status == "in_progress" && dependency_status != "completed" {
                warnings.push(format!(
                    "Todo '{}' started while prerequisite '{}' is {dependency_status} (parallel work allowed; complete '{}' first if the dependency is real, or remove it from blocked_by if stale)",
                    todo.id, blocker, blocker
                ));
            } else if todo.status == "completed" && dependency_status != "completed" {
                anyhow::bail!(
                    "Todo '{}' cannot be completed while prerequisite '{}' is {dependency_status}. Fix one of: complete '{}' first (with completion_confidence), remove '{}' from '{}' blocked_by if the dependency is stale, or keep '{}' in_progress (parallel start is allowed)",
                    todo.id,
                    blocker,
                    blocker,
                    blocker,
                    todo.id,
                    todo.id
                );
            }
        }
    }

    let mut indegree = todos
        .iter()
        .map(|todo| (todo.id.as_str(), todo.blocked_by.len()))
        .collect::<HashMap<_, _>>();
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for todo in todos.iter() {
        for blocker in &todo.blocked_by {
            dependents
                .entry(blocker.as_str())
                .or_default()
                .push(todo.id.as_str());
        }
    }
    let mut ready = indegree
        .iter()
        .filter_map(|(id, count)| (*count == 0).then_some(*id))
        .collect::<Vec<_>>();
    let mut visited = 0;
    while let Some(id) = ready.pop() {
        visited += 1;
        if let Some(children) = dependents.get(id) {
            for child in children {
                if let Some(count) = indegree.get_mut(child) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push(child);
                    }
                }
            }
        }
    }
    if visited != todos.len() {
        anyhow::bail!("Todo dependencies contain a cycle");
    }
    prune_satisfied_dependencies(todos);
    Ok(warnings)
}

/// Drop `blocked_by` entries whose prerequisite has already completed.
///
/// The gate above rejects starting or completing an item while a prerequisite
/// is open, so a reference to a completed item no longer describes a live
/// block: it describes history that every consumer would have to re-resolve
/// against the list. Keeping it also stranded finished items on `(blocked)` in
/// the todo widget, cards, and turn notifications, which tested only
/// `blocked_by.is_empty()`. Pruning at the write boundary makes the stored list
/// mean what it says; [`crate::alphacode_task_types::todo_still_blocked`] still
/// resolves older persisted lists that predate this normalization.
fn prune_satisfied_dependencies(todos: &mut [TodoItem]) {
    let completed: std::collections::HashSet<String> = todos
        .iter()
        .filter(|todo| matches!(todo.status.as_str(), "completed" | "cancelled"))
        .map(|todo| todo.id.clone())
        .collect();
    for todo in todos.iter_mut() {
        todo.blocked_by
            .retain(|blocker| !completed.contains(blocker));
    }
}

/// Fold each incoming todo's confidence into its tool-maintained history.
///
/// The model reports `confidence` while working and `completion_confidence` at
/// completion. Each todo-tool write contributes at most one observation so a
/// single completion update cannot manufacture an apparent intermediate step.
/// The append-only trail lets downstream consumers distinguish an
/// evidence-driven rise (75 -> 85 -> 95 -> 100) from a bulk end-of-task stamp
/// (75 -> 100). Model-supplied `confidence_history` is ignored: the tool owns
/// this field.
fn merge_confidence_history(previous: &[TodoItem], incoming: &mut [TodoItem]) {
    let prior: HashMap<&str, &TodoItem> = previous
        .iter()
        .map(|todo| (todo.id.as_str(), todo))
        .collect();
    for todo in incoming.iter_mut() {
        let previous_todo = prior.get(todo.id.as_str()).copied();
        let mut history = previous_todo
            .map(|prev| prev.confidence_history.clone())
            .unwrap_or_default();
        if history.is_empty()
            && let Some(value) = previous_todo.and_then(|prev| {
                if prev.status == "completed" {
                    prev.completion_confidence.or(prev.confidence)
                } else {
                    prev.confidence
                }
            })
        {
            history.push(value);
        }
        // A completed item is assessed by its own completion score. Never
        // substitute the planning confidence here: it measures a prediction
        // made before the work, not evidence from the completed result.
        let observation = if todo.status == "completed" {
            todo.completion_confidence
        } else {
            todo.confidence
        };
        if let Some(value) = observation
            && history.last() != Some(&value)
        {
            history.push(value);
        }
        todo.confidence_history = history;
    }
}

#[derive(Deserialize)]
struct TodoInput {
    todos: Option<Vec<TodoItem>>,
    goals: Option<Vec<TodoGoal>>,
    plan: Option<TodoPlan>,
}

/// Normalize a goal's group label: trimmed, with empty/whitespace collapsed
/// to `None` (the implicit goal of an ungrouped list).
fn goal_group_key(group: Option<&str>) -> Option<String> {
    group
        .map(str::trim)
        .filter(|group| !group.is_empty())
        .map(str::to_string)
}

/// Append `value` to `history` when it is a new observation.
///
/// One todo-tool write contributes at most one entry per score, so a single
/// bulk update cannot manufacture an apparent gradual climb.
fn record_score_observation(history: &mut Vec<u8>, value: Option<u8>) {
    if let Some(value) = value
        && history.last() != Some(&value)
    {
        history.push(value);
    }
}

/// Merge incoming goal assessments with the stored ones.
///
/// Incoming goals win per group key; stored goals for groups the write does
/// not mention are retained (a todo update should not silently discard goal
/// assessments). Score histories are tool-maintained: whatever the model sends
/// for them is discarded in favor of the stored trail plus this write's
/// observation.
fn merge_goals(stored: &[TodoGoal], incoming: Option<Vec<TodoGoal>>) -> Vec<TodoGoal> {
    let Some(incoming) = incoming else {
        return stored.to_vec();
    };
    let mut merged: Vec<TodoGoal> = Vec::new();
    for mut goal in incoming {
        goal.group = goal_group_key(goal.group.as_deref());
        let previous = stored
            .iter()
            .find(|prev| goal_group_key(prev.group.as_deref()) == goal.group);
        // Seed from the stored score when a legacy record has no history yet;
        // otherwise the first update after upgrade would compare against only
        // the incoming value and lose the earlier point.
        goal.closed_feedback_loop_history = previous
            .map(|prev| {
                if prev.closed_feedback_loop_history.is_empty() {
                    prev.closed_feedback_loop.into_iter().collect()
                } else {
                    prev.closed_feedback_loop_history.clone()
                }
            })
            .unwrap_or_default();
        goal.end_to_end_ownership_history = previous
            .map(|prev| {
                if prev.end_to_end_ownership_history.is_empty() {
                    prev.end_to_end_ownership.into_iter().collect()
                } else {
                    prev.end_to_end_ownership_history.clone()
                }
            })
            .unwrap_or_default();
        // Field-level merge, matching `merge_plan`: a write that revises one
        // assessment must not silently erase the others. Without this the
        // turn-end digest would read a stale `None` and re-raise a point the
        // agent had already resolved.
        if let Some(prev) = previous {
            if goal.closed_feedback_loop.is_none() {
                goal.closed_feedback_loop = prev.closed_feedback_loop;
            }
            if goal.end_to_end_ownership.is_none() {
                goal.end_to_end_ownership = prev.end_to_end_ownership;
            }
            if goal.feedback_loop.is_none() {
                goal.feedback_loop = prev.feedback_loop.clone();
            }
        }
        record_score_observation(
            &mut goal.closed_feedback_loop_history,
            goal.closed_feedback_loop,
        );
        record_score_observation(
            &mut goal.end_to_end_ownership_history,
            goal.end_to_end_ownership,
        );
        if let Some(slot) = merged
            .iter_mut()
            .find(|existing| existing.group == goal.group)
        {
            *slot = goal;
        } else {
            merged.push(goal);
        }
    }
    for prev in stored {
        let key = goal_group_key(prev.group.as_deref());
        if !merged.iter().any(|goal| goal.group == key) {
            merged.push(prev.clone());
        }
    }
    merged
}

fn changed_goal_fields(before: Option<&TodoGoal>, after: Option<&TodoGoal>) -> Vec<TodoGoalField> {
    let mut fields = Vec::new();
    if before.and_then(|goal| goal.closed_feedback_loop)
        != after.and_then(|goal| goal.closed_feedback_loop)
    {
        fields.push(TodoGoalField::ClosedFeedbackLoop);
    }
    if before.and_then(|goal| goal.feedback_loop.as_ref())
        != after.and_then(|goal| goal.feedback_loop.as_ref())
    {
        fields.push(TodoGoalField::FeedbackLoop);
    }
    if before.and_then(|goal| goal.end_to_end_ownership)
        != after.and_then(|goal| goal.end_to_end_ownership)
    {
        fields.push(TodoGoalField::EndToEndOwnership);
    }
    fields
}

/// Merge the incoming plan-level intent assessment with the stored one.
///
/// User intention describes why the user asked for the work and should remain
/// stable while the agent revises its steps or scores, so an omitted intention
/// inherits the stored value. Sending an empty string clears it. The intent
/// score's history is tool-maintained, so a model-supplied trail is discarded.
fn merge_plan(stored: &TodoPlan, incoming: Option<TodoPlan>) -> TodoPlan {
    let Some(mut plan) = incoming else {
        return stored.clone();
    };
    if plan.user_intention.is_none() {
        plan.user_intention = stored.user_intention.clone();
    }
    if plan.understands_user_intent.is_none() {
        plan.understands_user_intent = stored.understands_user_intent;
    }
    plan.understands_user_intent_history = if stored.understands_user_intent_history.is_empty() {
        stored.understands_user_intent.into_iter().collect()
    } else {
        stored.understands_user_intent_history.clone()
    };
    record_score_observation(
        &mut plan.understands_user_intent_history,
        plan.understands_user_intent,
    );
    plan
}

fn plan_change(before: &TodoPlan, after: &TodoPlan) -> Option<TodoPlanChange> {
    let mut fields = Vec::new();
    if before.user_intention != after.user_intention {
        fields.push(TodoPlanField::UserIntention);
    }
    if before.understands_user_intent != after.understands_user_intent {
        fields.push(TodoPlanField::UnderstandsUserIntent);
    }
    (!fields.is_empty()).then(|| TodoPlanChange {
        before: Some(before.clone()),
        after: Some(after.clone()),
        fields,
    })
}

fn goal_changes(before: &[TodoGoal], after: &[TodoGoal]) -> Vec<TodoGoalChange> {
    let mut changes = Vec::new();
    for current in after {
        let key = goal_group_key(current.group.as_deref());
        let previous = before
            .iter()
            .find(|goal| goal_group_key(goal.group.as_deref()) == key);
        let fields = changed_goal_fields(previous, Some(current));
        if !fields.is_empty() {
            changes.push(TodoGoalChange {
                before: previous.cloned(),
                after: Some(current.clone()),
                fields,
            });
        }
    }
    for previous in before {
        let key = goal_group_key(previous.group.as_deref());
        if after
            .iter()
            .any(|goal| goal_group_key(goal.group.as_deref()) == key)
        {
            continue;
        }
        let fields = changed_goal_fields(Some(previous), None);
        if !fields.is_empty() {
            changes.push(TodoGoalChange {
                before: Some(previous.clone()),
                after: None,
                fields,
            });
        }
    }
    changes
}

/// Record the points this write would previously have interrupted on, and
/// return the rare continuation that is still worth sending immediately.
///
/// Previously both checks emitted a continuation on every applicable write for
/// as long as the score stayed low. That punished the common healthy case:
/// understanding of a request starts low and rises as the agent explores, so an
/// agent already resolving the ambiguity was repeatedly told to stop and go
/// resolve the ambiguity. On long iterative turns the same text reattached to
/// every todo call, spending reasoning on re-justifying the plan instead of on
/// the work.
///
/// So the checks are deferred: observations accumulate and are replayed once at
/// turn end by `build_gate_digest`. Deferred, not forgiven. A score that climbs
/// late is still raised, because the work done while it was low was never
/// governed by the better loop that arrived afterwards. The one exception is a
/// first plan write that scores severely low, where the agent is admitting it
/// does not know the task at all and a whole turn of wrong work cannot be undone
/// at turn end.
fn record_reframe_observations(
    plan: &TodoPlan,
    goals: &[TodoGoal],
    todos: &[TodoItem],
    previous: &[TodoItem],
) -> (Vec<GateObservation>, Vec<String>) {
    let mut observations = Vec::new();
    let mut immediate = Vec::new();
    let any_open = todos
        .iter()
        .any(|todo| todo.status != "completed" && todo.status != "cancelled");
    if any_open
        && plan
            .understands_user_intent
            .is_none_or(|score| score < LOW_INTENT_UNDERSTANDING)
    {
        observations.push(GateObservation {
            kind: GateObservationKind::IntentUnderstanding,
            group: None,
            score: plan.understands_user_intent,
        });
        // Only on the first observation of the plan, so a persistently low
        // score is reported once at turn end rather than on every write.
        let first_assessment = plan.understands_user_intent_history.len() <= 1;
        if first_assessment
            && plan
                .understands_user_intent
                .is_some_and(|score| score < SEVERE_INTENT_MISUNDERSTANDING)
        {
            immediate.push(TODO_INTENT_UNDERSTANDING_CONTINUATION_MESSAGE.to_string());
        }
    }
    let closed_now = crate::todo::groups_closed_by_update(previous, todos);
    for goal in goals {
        let group_open = todos.iter().any(|todo| {
            goal_group_key(todo.group.as_deref()) == goal.group
                && todo.status != "completed"
                && todo.status != "cancelled"
        });
        // A group this write closes counts too: a goal created and finished in
        // one step is otherwise never observed, and one-step completions are
        // where a weak feedback loop hides best.
        if !group_open && !closed_now.contains(&goal.group) {
            continue;
        }
        if goal
            .closed_feedback_loop
            .is_none_or(|score| score < LOW_CLOSED_FEEDBACK_LOOP)
        {
            observations.push(GateObservation {
                kind: GateObservationKind::ClosedFeedbackLoop,
                group: goal.group.clone(),
                score: goal.closed_feedback_loop,
            });
        }
    }
    (observations, immediate)
}

fn build_todo_output(
    todos: Vec<TodoItem>,
    plan: TodoPlan,
    goals: Vec<TodoGoal>,
    plan_change: Option<TodoPlanChange>,
    goal_changes: Option<Vec<TodoGoalChange>>,
    continuations: impl IntoIterator<Item = String>,
) -> Result<ToolOutput> {
    let remaining = todos
        .iter()
        .filter(|todo| todo.status != "completed")
        .count();
    // Compact JSON: this result is retained in history and re-uploaded on
    // every iteration, so pretty-print whitespace is pure token cost. The
    // "\n\n<Label>:\n" separators below stay unambiguous because compact
    // JSON contains no literal newlines outside escaped string content.
    let mut text = serde_json::to_string(&todos)?;
    if plan != TodoPlan::default() {
        text.push_str("\n\nPlan:\n");
        text.push_str(&serde_json::to_string(&plan)?);
    }
    if !goals.is_empty() {
        text.push_str("\n\nGoals:\n");
        text.push_str(&serde_json::to_string(&goals)?);
    }
    if let Some(plan_change) = plan_change.as_ref() {
        text.push_str("\n\nPlan updates:\n");
        text.push_str(&serde_json::to_string(plan_change)?);
    }
    if let Some(goal_changes) = goal_changes.as_ref().filter(|changes| !changes.is_empty()) {
        text.push_str("\n\nGoal updates:\n");
        text.push_str(&serde_json::to_string(goal_changes)?);
    }
    for continuation in continuations {
        text.push_str("\n\n");
        text.push_str(&continuation);
    }
    // Reads and quality-gate responses also contain the saved list. They
    // must not be mistaken for a completion written by this turn.
    let mut metadata = json!({
        "todos": todos, "plan": plan, "goals": goals, "todo_list_written": false
    });
    if let Some(plan_change) = plan_change {
        metadata["plan_update"] = serde_json::to_value(plan_change)?;
    }
    if let Some(goal_changes) = goal_changes.filter(|changes| !changes.is_empty()) {
        metadata["goal_updates"] = serde_json::to_value(goal_changes)?;
    }
    Ok(ToolOutput::new(text)
        .with_title(format!("{} todos", remaining))
        .with_metadata(metadata))
}

/// Build a minimal todo item from a plain-text task description.
///
/// Providers sometimes send `todos` (or one entry) as a bare string instead
/// of an array of objects. Salvaging it as a pending item keeps the write
/// useful instead of failing with `invalid type: string`.
fn minimal_todo_item(text: &str) -> Value {
    let slug: String = text
        .to_ascii_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    let slug = slug.chars().take(40).collect::<String>();
    json!({
        "content": text,
        "status": "pending",
        "priority": "medium",
        "confidence": null,
        "id": if slug.is_empty() { "todo-1".to_string() } else { slug },
    })
}

/// Fill defaults for todo-item fields providers commonly omit.
///
/// A missing `status`/`priority`/`id` fails strict deserialization with
/// `missing field ...`. Defaulting them keeps the write useful; `content`
/// stays required so a truly empty item still errors precisely.
fn default_todo_item_fields(fields: &mut serde_json::Map<String, Value>) {
    fields
        .entry("status")
        .or_insert(Value::String("pending".to_string()));
    fields
        .entry("priority")
        .or_insert(Value::String("medium".to_string()));
    if !fields.contains_key("id") {
        let slug: String = fields
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|part| !part.is_empty())
            .take(6)
            .collect::<Vec<_>>()
            .join("-");
        let slug = slug.chars().take(40).collect::<String>();
        fields.insert(
            "id".to_string(),
            Value::String(if slug.is_empty() {
                "todo-1".to_string()
            } else {
                slug
            }),
        );
    }
    // This trail is tool-owned and rebuilt from stored state after parsing.
    // Ignore every model-supplied shape (including malformed arrays) so it
    // cannot trigger a deserialization failure or forge confidence history.
    fields.insert("confidence_history".to_string(), Value::Array(Vec::new()));
    // Providers often omit `completion_confidence` for non-completed items.
    // Fill null before deserialization so the optional field has one stable
    // representation. Completed items are still rejected below unless a
    // score was explicitly supplied.
    fields.entry("completion_confidence").or_insert(Value::Null);
    if let Some(blocked) = fields.get_mut("blocked_by") {
        match blocked {
            Value::String(raw) => {
                let text = raw.trim();
                *blocked = if text.is_empty() {
                    Value::Array(Vec::new())
                } else {
                    Value::Array(vec![Value::String(text.to_string())])
                };
            }
            Value::Array(_) | Value::Null => {}
            _ => {
                *blocked = Value::Array(Vec::new());
            }
        }
    }
    // `group` sent as a number/bool/object: stringify scalars, drop the rest.
    if let Some(group) = fields.get_mut("group") {
        match group {
            Value::String(_) | Value::Null => {}
            Value::Number(n) => *group = Value::String(n.to_string()),
            Value::Bool(b) => *group = Value::String(b.to_string()),
            _ => *group = Value::Null,
        }
    }
}

/// Prefer the canonical score key and drop legacy aliases before serde sees
/// the object. Providers sometimes send both names in one object, which serde
/// rejects as a duplicate field even though both describe the same score.
fn canonicalize_score_alias(
    fields: &mut serde_json::Map<String, Value>,
    canonical: &str,
    aliases: &[&str],
) {
    if !fields.contains_key(canonical)
        && let Some(value) = aliases.iter().find_map(|alias| fields.get(*alias).cloned())
    {
        fields.insert(canonical.to_string(), value);
    }
    for alias in aliases {
        fields.remove(*alias);
    }
}

/// Score histories are tool-owned. Strip every model-supplied shape (including
/// legacy aliases) before deserialization so malformed values cannot fail the
/// write or forge a trajectory, then replace them with a fresh empty trail.
fn strip_model_supplied_histories(
    fields: &mut serde_json::Map<String, Value>,
    canonical: &[&str],
    legacy_aliases: &[&str],
) {
    for key in canonical.iter().chain(legacy_aliases.iter()) {
        fields.remove(*key);
    }
    for key in canonical {
        fields.insert((*key).to_string(), Value::Array(Vec::new()));
    }
}

/// Normalize a goal object in place: stringify scalar `group` labels, since
/// providers occasionally send them as numbers, canonicalize score aliases,
/// and drop model-supplied score histories.
fn default_goal_fields(fields: &mut serde_json::Map<String, Value>) {
    if let Some(group) = fields.get_mut("group") {
        match group {
            Value::String(_) | Value::Null => {}
            Value::Number(n) => *group = Value::String(n.to_string()),
            Value::Bool(b) => *group = Value::String(b.to_string()),
            _ => *group = Value::Null,
        }
    }
    canonicalize_score_alias(fields, "closed_feedback_loop", &["hill_climbability"]);
    strip_model_supplied_histories(
        fields,
        &[
            "closed_feedback_loop_history",
            "end_to_end_ownership_history",
        ],
        &["hill_climbability_history"],
    );
}

/// Leniently normalize raw todo-tool arguments before strict deserialization.
///
/// Some providers (notably Claude tool calling) intermittently emit tool
/// arguments as JSON *strings* instead of native types: the whole `todos`
/// array as one stringified JSON blob, individual items as stringified
/// objects, or numeric fields like `confidence` as `"90"`. Strict
/// `serde_json::from_value` rejects these with `invalid type: string ...`,
/// failing the entire call (issue #357; same provider quirk as #106).
pub(super) fn normalize_todo_input(input: Value) -> Value {
    // Some providers stringify the entire tool-arguments object. Unwrap one
    // layer so downstream code always sees a JSON object (or the original
    // value if the string is not valid JSON).
    let input = match &input {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return input;
            }
            serde_json::from_str::<Value>(trimmed).unwrap_or(input)
        }
        _ => input,
    };
    let Value::Object(mut obj) = input else {
        return input;
    };
    if let Some(plan) = obj.get_mut("plan") {
        if let Value::String(raw) = plan {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                *plan = Value::Null;
            } else if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                match parsed {
                    Value::Object(_) | Value::Null => {
                        *plan = parsed;
                    }
                    Value::String(text) => {
                        // Provider sent a JSON-quoted string for plan;
                        // treat the inner text as user_intention.
                        *plan = json!({"user_intention": text});
                    }
                    Value::Number(n) => {
                        // Provider sent a bare number; treat as
                        // understands_user_intent score.
                        *plan = json!({"understands_user_intent": n});
                    }
                    _ => {
                        // Array, bool, etc. – fall back to treating the
                        // raw string as user_intention.
                        *plan = json!({"user_intention": trimmed});
                    }
                }
            } else {
                // Not valid JSON at all – plain text the model sent as the
                // plan. Treat as user_intention.
                *plan = json!({"user_intention": trimmed});
            }
        } else if matches!(plan, Value::Bool(_) | Value::Array(_)) {
            // Plan is optional: a bool/array carries no intent, so drop it
            // instead of failing the write with `invalid type`.
            *plan = Value::Null;
        } else if let Value::Number(n) = plan {
            *plan = json!({"understands_user_intent": n});
        }
        if let Some(fields) = plan.as_object_mut() {
            canonicalize_score_alias(
                fields,
                "understands_user_intent",
                &["alignment_score", "user_intention_alignment"],
            );
            strip_model_supplied_histories(fields, &["understands_user_intent_history"], &[]);
            for key in [
                "alignment_score",
                "user_intention_alignment",
                "understands_user_intent",
            ] {
                if let Some(value) = fields.get_mut(key) {
                    coerce_value_to_integer(value);
                }
            }
        }
    }
    for key in ["todos", "goals"] {
        let Some(entries) = obj.get_mut(key) else {
            continue;
        };

        // Whole array sent as a stringified JSON blob.
        if let Value::String(raw) = entries {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                *entries = Value::Null;
            } else if let Ok(parsed @ (Value::Array(_) | Value::Null)) =
                serde_json::from_str::<Value>(trimmed)
            {
                *entries = parsed;
            } else if key == "todos" {
                // Plain-text task description, not JSON: salvage as a single
                // minimal item instead of failing the whole write with
                // `invalid type: string, expected sequence`.
                *entries = Value::Array(vec![minimal_todo_item(trimmed)]);
            } else {
                // Goals are optional: drop an unparseable blob rather than
                // failing the todo write around it.
                *entries = Value::Null;
            }
        }

        // A single object sent where an array belongs: wrap it.
        if (key == "todos" || key == "goals") && entries.is_object() {
            let entry = entries.take();
            *entries = Value::Array(vec![entry]);
        }

        // Numbers/bools where an array (or null) belongs: goals are
        // optional so Null is safe; todos fall through to serde for a
        // precise error.
        if key == "goals" && !entries.is_array() && !entries.is_null() {
            *entries = Value::Null;
        }

        if let Value::Array(items) = entries {
            let mut normalized: Vec<Value> = Vec::with_capacity(items.len());
            let mut generated_ids = std::collections::HashSet::new();
            for mut item in items.drain(..) {
                // Individual item sent as a stringified JSON object.
                if let Value::String(raw) = &item
                    && let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(raw.trim())
                {
                    item = parsed;
                }
                // Plain-text item: salvage as a minimal todo instead of
                // failing the whole write with `invalid type: string`.
                if let Value::String(raw) = &item {
                    let text = raw.trim();
                    if text.is_empty() {
                        continue;
                    }
                    if key == "todos" {
                        generated_ids.insert(normalized.len());
                        normalized.push(minimal_todo_item(text));
                    }
                    // Goals need structured scores; a bare string carries
                    // none, so skip it.
                    continue;
                }
                if let Value::Object(fields) = &mut item {
                    if key == "todos" {
                        if !fields.contains_key("id") {
                            generated_ids.insert(normalized.len());
                        }
                        default_todo_item_fields(fields);
                        // Unknown confidence is valid; never manufacture a score.
                        fields.entry("confidence").or_insert(Value::Null);
                    } else {
                        default_goal_fields(fields);
                    }
                    for field in [
                        "confidence",
                        "completion_confidence",
                        "alignment_score",
                        "user_intention_alignment",
                        "closed_feedback_loop",
                        // Pre-rename alias; some prompts and replayed transcripts
                        // still carry the old key.
                        "hill_climbability",
                        "end_to_end_ownership",
                    ] {
                        if let Some(value) = fields.get_mut(field) {
                            coerce_value_to_integer(value);
                        }
                    }
                }
                // Keep invalid scalars for serde to report precisely.
                normalized.push(item);
            }
            // Reserve explicit ids before assigning defaults. Repeated titles
            // and non-ASCII titles must not overwrite each other's history.
            if key == "todos" && !generated_ids.is_empty() {
                let mut used: std::collections::HashSet<String> = normalized
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !generated_ids.contains(index))
                    .filter_map(|(_, item)| {
                        item.get("id").and_then(Value::as_str).map(str::to_string)
                    })
                    .collect();
                for (index, item) in normalized.iter_mut().enumerate() {
                    if !generated_ids.contains(&index) {
                        continue;
                    }
                    let base = item["id"].as_str().unwrap_or("todo").to_string();
                    let mut id = base.clone();
                    let mut suffix = 2;
                    while !used.insert(id.clone()) {
                        id = format!("{base}-{suffix}");
                        suffix += 1;
                    }
                    item["id"] = Value::String(id);
                }
            }
            *entries = Value::Array(normalized);
        }
    }
    Value::Object(obj)
}

/// Coerce a numeric string (`"90"`) or whole float (`90.0`) to a JSON integer,
/// and an empty string to `null`. Leaves anything else untouched so strict
/// deserialization can report a precise error.
fn coerce_value_to_integer(value: &mut Value) {
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                *value = Value::Null;
            } else if let Ok(parsed) = trimmed.parse::<u64>() {
                *value = Value::from(parsed);
            }
        }
        Value::Number(num) => {
            if num.as_u64().is_none()
                && let Some(float) = num.as_f64()
                && float.fract() == 0.0
                && (0.0..=u64::MAX as f64).contains(&float)
            {
                *value = Value::from(float as u64);
            }
        }
        _ => {}
    }
}

#[async_trait]
impl Tool for TodoTool {
    fn name(&self) -> &str {
        "todo"
    }

    fn description(&self) -> &str {
        // SECURITY/EVAL: This is model-visible calibration text. Keep it
        // deliberately handwritten. Never generate it from gate constants or
        // interpolate private thresholds, because that would teach the model
        // how to target the evaluator instead of reporting an honest assessment.
        "Read or update structured todo items and optional goal-level assessments. For writes, each todo item must include id, content, status, priority, and confidence (0-100); a completed item must also include completion_confidence (0-100), while non-completed items send null. Omit todos/plan/goals for a read.

Calibrate scores to evidence, not to mood: `confidence` is the probability, given the evidence you hold now, that this item will be completed correctly. Raise it as checks pass and lower it when a check fails; do not park it at a safe middle. A number that does not move while work progresses is not an assessment. `completion_confidence` reports the checks actually run on the finished result; never copy the planning confidence into it as a substitute."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "todos": {
                    "type": "array",
                    "description": "Todo items require id, content, status, priority, and confidence (0-100). Completed items need completion_confidence based on checks run; keep items open if unavailable. Use null for non-completed items. blocked_by prerequisites: starting (in_progress) ahead of an open prerequisite is allowed with a warning (parallel work); completing ahead of one is refused. Omit to retain the saved list or read only.",
                    "items": {
                        "type": "object",
                        "required": ["content", "status", "priority", "id", "confidence"],
                        "properties": {
                            "content": {
                                "type": "string",
                                "description": "Task."
                            },
                            "status": {
                                "type": "string",
                                "description": "Status."
                            },
                            "priority": {
                                "type": "string",
                                "description": "Priority."
                            },
                            "id": {
                                "type": "string",
                                "description": "ID."
                            },
                            "group": {
                                "type": "string",
                                "description": "Optional group label; one group per coherent goal, new direction = new group. Omit for flat list."
                            },
                            "blocked_by": {
                                "type": "array",
                                "items": {"type": "string"},
                                "description": "Optional prerequisite todo IDs from this same list. Dependencies must exist, cannot point to this item, and cannot form cycles. in_progress ahead of an open prerequisite is allowed (warning returned); completed ahead of one is refused with the exact fixes. Cancelled prerequisites satisfy the dependency."
                            },
                            "confidence": {
                                "type": ["integer", "null"],
                                "minimum": 0,
                                "maximum": 100,
                                "description": "Probability, 0-100, that this item will be completed correctly given the evidence you hold now; null when unassessed. Raise it only as concrete checks pass, lower it when one fails, and reassess every time evidence changes rather than leaving a stale mid-range value."
                            },
                            "completion_confidence": {
                                "type": ["integer", "null"],
                                "minimum": 0,
                                "maximum": 100,
                                "description": "Required on every completed item, null otherwise. Probability, 0-100, that the completed result is actually correct, judged against concrete checks or observations actually run (not against how finished it feels). It should track the specific validation performed; a completed item cannot leave this empty or reuse the pre-work planning score."
                            }
                        }
                    }
                },
                "plan": {
                    "type": "object",
                    "description": "Plan-level understanding. Send on first write and whenever it changes.",
                    "properties": {
                        "user_intention": {
                            "type": "string",
                            "description": "What the user actually wants: underlying reason and desired end state. Omit later to retain."
                        },
                        "understands_user_intent": {
                            "type": ["integer", "null"],
                            "minimum": 0,
                            "maximum": 100,
                            "description": "0-100: how well you understand what the user actually wants. Score low when guessing at intent. Omit later to retain."
                        }
                    }
                },
                "goals": {
                    "type": "array",
                    "description": "Goal-level assessments, one per todo group (null = ungrouped).",
                    "items": {
                        "type": "object",
                        "required": ["closed_feedback_loop", "feedback_loop"],
                        "properties": {
                            "group": {
                                "type": ["string", "null"],
                                "description": "Group label this goal describes. Omit or null for the ungrouped list."
                            },
                            "closed_feedback_loop": {
                                "type": ["integer", "null"],
                                "minimum": 0,
                                "maximum": 100,
                                "description": "0-100: how much of this goal's correctness the feedback_loop can verify on its own. Use null to retain."
                            },
                            "feedback_loop": {
                                "type": ["string", "null"],
                                "description": "requirement-to-check process: an explicit observation or check for each requirement of this goal. Use null to retain."
                            },
                            "end_to_end_ownership": {
                                "type": ["integer", "null"],
                                "minimum": 0,
                                "maximum": 100,
                                "description": "Completion-time 0-100: was the full intended user outcome delivered, with follow-through. Use null to retain."
                            }
                        }
                    }
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: TodoInput =
            serde_json::from_value(normalize_todo_input(input)).map_err(|err| {
                anyhow::anyhow!(
                    "todo arguments not understood ({err}). Send an object like \
                 {{\"todos\": [{{\"content\": \"...\", \"status\": \"pending\", \
                 \"priority\": \"medium\", \"id\": \"...\", \"confidence\": 80}}]}}. \
                 `todos` must be an array of objects (not a string), each item \
                 needs content/status/priority/id, scores must be numbers 0-100, \
                 and completed items also need completion_confidence."
                )
            })?;
        validate_input_scores(&params)?;
        let writes_list = params.todos.is_some();
        let is_write = writes_list || params.goals.is_some() || params.plan.is_some();
        let operation = if is_write { "write" } else { "read" };
        let result = if is_write {
            // Goals/plan-only writes keep the stored todo list.
            let mut previous = load_todos(&ctx.session_id)?;
            // Compare against a normalized baseline. A list persisted before
            // satisfied dependencies were pruned would otherwise look "changed"
            // on every write: the ownership gate would re-review every group,
            // and an assessment-only write would echo a full todo list.
            prune_satisfied_dependencies(&mut previous);
            let mut todos = params.todos.unwrap_or_else(|| previous.clone());
            // Only enforce the completed-item score on writes that actually
            // include todos. Plan/goal-only updates inherit stored legacy
            // completed items that may predate this requirement.
            let dependency_warnings = validate_todo_items(&mut todos, writes_list)?;
            merge_confidence_history(&previous, &mut todos);
            (|| {
                let stored_goals = load_goals(&ctx.session_id)?;
                let stored_plan = load_plan(&ctx.session_id)?;
                let goals_sent = params.goals.is_some();
                let goals = merge_goals(&stored_goals, params.goals);
                let plan = merge_plan(&stored_plan, params.plan);
                // Only enforce the ownership gate when the model is explicitly
                // sending goals. When goals are omitted, stored goals from a
                // previous write may have stale ownership scores that the
                // model has no way to update in the same call, causing the
                // gate to reject every write regardless of intent.
                if goals_sent
                    && !newly_completed_groups_have_sufficient_ownership(&previous, &todos, &goals)
                {
                    crate::telemetry::record_todo_gate(crate::telemetry::TodoGateKind::Ownership);
                    return build_todo_output(
                        previous,
                        stored_plan,
                        stored_goals,
                        None,
                        None,
                        [TODO_OWNERSHIP_CONTINUATION_MESSAGE.to_string()],
                    );
                }
                let (observations, mut nudges) =
                    record_reframe_observations(&plan, &goals, &todos, &previous);
                nudges.extend(dependency_warnings.iter().cloned());
                // Assessment-only writes, especially quality-gate retries,
                // should render the fields that changed instead of repeating an
                // otherwise identical todo plan.
                let assessment_only = todos == previous;
                let concise_goal_changes = (assessment_only && !stored_goals.is_empty())
                    .then(|| goal_changes(&stored_goals, &goals));
                let concise_plan_change = assessment_only
                    .then(|| plan_change(&stored_plan, &plan))
                    .flatten();
                save_todos(&ctx.session_id, &todos)?;
                save_goals(&ctx.session_id, &goals)?;
                save_plan(&ctx.session_id, &plan)?;

                for observation in &observations {
                    let kind = match observation.kind {
                        GateObservationKind::IntentUnderstanding => {
                            crate::telemetry::TodoGateKind::IntentUnderstanding
                        }
                        GateObservationKind::ClosedFeedbackLoop => {
                            crate::telemetry::TodoGateKind::ClosedFeedbackLoop
                        }
                    };
                    crate::telemetry::record_todo_gate(kind);
                }
                // Record the review request only after the state it describes
                // has been saved, so a later turn cannot assess stale scores.
                // Best-effort persistence still keeps a storage fault from
                // failing an otherwise successful todo update.
                if let Err(err) = append_gate_observations(&ctx.session_id, &observations) {
                    crate::logging::warn(&format!(
                        "[tool:todo] failed to record gate observations session_id={} error={}",
                        ctx.session_id, err
                    ));
                    // The observation file is normally replayed at turn end.
                    // If disk rejected that append, deliver the review in this
                    // already-persisted tool result rather than silently lose
                    // the gate. This also keeps the normal successful path
                    // free of extra provider turns.
                    if let Some(digest) =
                        crate::todo::build_gate_digest(&observations, &plan, &goals)
                    {
                        nudges.push(digest);
                    }
                }

                Bus::global().publish(BusEvent::TodoUpdated(TodoEvent {
                    session_id: ctx.session_id.clone(),
                    todos: todos.clone(),
                }));

                let mut output = build_todo_output(
                    todos,
                    plan,
                    goals,
                    concise_plan_change,
                    concise_goal_changes,
                    nudges,
                )?;
                if writes_list && let Some(metadata) = output.metadata.as_mut() {
                    metadata["todo_list_written"] = Value::Bool(true);
                }
                Ok(output)
            })()
        } else {
            (|| {
                let todos = load_todos(&ctx.session_id)?;
                let goals = load_goals(&ctx.session_id)?;
                let plan = load_plan(&ctx.session_id)?;
                build_todo_output(todos, plan, goals, None, None, Vec::new())
            })()
        };
        result.map_err(|err| {
            crate::logging::warn(&format!(
                "[tool:todo] operation failed operation={} session_id={} error={}",
                operation, ctx.session_id, err
            ));
            err
        })
    }
}

#[cfg(test)]
#[path = "todo/tests.rs"]
mod tests;
