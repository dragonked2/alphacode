use super::{Tool, ToolContext, ToolExecutionClass, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::{Value, json};

fn bounded_excerpt(value: &str, max_chars: usize) -> (String, bool) {
    let mut chars = value.chars();
    let excerpt = chars.by_ref().take(max_chars).collect::<String>();
    let truncated = chars.next().is_some();
    (excerpt, truncated)
}

/// Read persisted mission details only when the bounded system reminder says
/// criteria were omitted. Keeping this off the everyday tool surface avoids
/// paying for a larger schema on every provider request.
pub struct MissionContextTool;

#[async_trait]
impl Tool for MissionContextTool {
    fn name(&self) -> &str {
        "mission"
    }

    fn description(&self) -> &str {
        "Read the compact saved mission summary for the current session. Use action=criteria with offset/limit to page through acceptance criteria and verification predicates. Read-only; this does not change mission status or count as evidence."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["details", "criteria"],
                    "description": "details returns a bounded summary; criteria pages through the complete runtime acceptance list."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "criteria only: zero-based criterion offset."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 12,
                    "description": "criteria only: page size, at most 12 (default 8)."
                }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
        ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let Some(mission) = crate::mission::load(&ctx.session_id)? else {
            return Ok(ToolOutput::new(
                "No saved mission exists for the current session.",
            ));
        };
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("details");
        match action {
            "details" => {
                let acceptance_criteria = crate::mission::contract_from_mission(&mission)
                    .map_or(0, |contract| contract.success_criteria.len());
                let (checkpoint, checkpoint_truncated) = mission
                    .checkpoints
                    .last()
                    .map(|item| bounded_excerpt(&item.summary, 1200))
                    .unwrap_or_default();
                Ok(ToolOutput::new(serde_json::to_string_pretty(&json!({
                    "objective": mission.objective,
                    "long_horizon_intent": mission.long_horizon_intent,
                    "status": mission.status.as_str(),
                    "acceptance_criteria": acceptance_criteria,
                    "validation_items": mission.validation_plan.len(),
                    "verification_predicates": mission.verification_criteria.len(),
                    "checkpoints": mission.checkpoints.len(),
                    "latest_checkpoint": if checkpoint.is_empty() { None } else { Some(checkpoint) },
                    "latest_checkpoint_truncated": checkpoint_truncated,
                    "next": "Use action=criteria to page criteria and evidence-backed verification status. Historical checkpoints must be revalidated.",
                }))?)
                .with_title("Saved mission summary"))
            }
            "criteria" => {
                // A malformed/stale runtime snapshot must not hide the source
                // criteria. Return those as unverified so recovery can proceed
                // without inheriting any possibly corrupt verification state.
                let (contract, runtime_progress_error) = match crate::mission::restore_goal_contract(
                    &mission,
                ) {
                    Ok(contract) => (contract, None),
                    Err(error) => {
                        crate::logging::warn(&format!(
                            "Mission criteria read is falling back to source criteria: {error:#}"
                        ));
                        (None, Some(format!("{error:#}")))
                    }
                };
                let contract = contract.or_else(|| crate::mission::contract_from_mission(&mission));
                let Some(contract) = contract else {
                    return Ok(ToolOutput::new(
                        "This mission has no persisted acceptance criteria.",
                    ));
                };
                let offset = input
                    .get("offset")
                    .and_then(Value::as_u64)
                    .and_then(|value| usize::try_from(value).ok())
                    .unwrap_or(0);
                let limit = input
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|value| usize::try_from(value).ok())
                    .unwrap_or(8)
                    .clamp(1, 12);
                let total = contract.success_criteria.len();
                let items: Vec<Value> = contract
                    .success_criteria
                    .iter()
                    .enumerate()
                    .skip(offset)
                    .take(limit)
                    .map(|(index, criterion)| {
                        let evidence = contract
                            .criterion_evidence
                            .iter()
                            .find(|evidence| evidence.criterion_index == index);
                        json!({
                            "index": index,
                            "criterion": criterion,
                            "verified": contract.criterion_verified(index),
                            "evidence": evidence,
                        })
                    })
                    .collect();
                let next_offset = offset.saturating_add(items.len());
                Ok(ToolOutput::new(serde_json::to_string_pretty(&json!({
                    "phase": contract.phase.as_str(),
                    "progress_recovered": runtime_progress_error.is_none(),
                    "runtime_progress_error": runtime_progress_error,
                    "offset": offset,
                    "count": items.len(),
                    "total": total,
                    "has_more": next_offset < total,
                    "next_offset": (next_offset < total).then_some(next_offset),
                    "criteria": items,
                }))?)
                .with_title("Mission acceptance criteria"))
            }
            _ => anyhow::bail!("unknown mission action `{action}`; use `details` or `criteria`"),
        }
    }
}
