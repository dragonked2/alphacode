use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::alphacode_app_core::prompt::MISSION_CONTINUATION_TEMPLATE;
use crate::alphacode_task_types::goal_contract::{
    GoalContract, PhaseBudgets, StopPolicy, SuccessCriterion,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MissionStatus {
    Active,
    Paused,
    Blocked,
    NeedsDecision,
    BudgetLimited,
    Complete,
    Abandoned,
}

impl MissionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::NeedsDecision => "needs_decision",
            Self::BudgetLimited => "budget_limited",
            Self::Complete => "complete",
            Self::Abandoned => "abandoned",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MissionCheckpoint {
    pub at: DateTime<Utc>,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Mission {
    pub session_id: String,
    pub objective: String,
    pub long_horizon_intent: String,
    pub status: MissionStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub semantic_expansion: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub success_criteria: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_plan: Vec<String>,
    /// Explicit runtime verification definitions, matched to prose criteria by
    /// statement. Missing definitions stay unverified rather than being guessed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verification_criteria: Vec<SuccessCriterion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checkpoints: Vec<MissionCheckpoint>,
    /// Runtime goal evidence and phase, stored as JSON so older missions remain
    /// readable while goal-contract schema changes remain independently versioned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_contract: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub fn load(session_id: &str) -> Result<Option<Mission>> {
    let path = mission_path(session_id)?;
    if !path.exists() {
        return Ok(None);
    }
    crate::storage::read_json(&path)
}

pub fn set(session_id: &str, objective: &str) -> Result<Mission> {
    let objective = objective.trim();
    if objective.is_empty() {
        anyhow::bail!("mission objective cannot be empty");
    }
    let now = Utc::now();
    let mut mission = load(session_id)?.unwrap_or_else(|| Mission {
        session_id: session_id.to_string(),
        objective: String::new(),
        long_horizon_intent: String::new(),
        status: MissionStatus::Active,
        semantic_expansion: Vec::new(),
        success_criteria: Vec::new(),
        validation_plan: Vec::new(),
        verification_criteria: Vec::new(),
        checkpoints: Vec::new(),
        goal_contract: None,
        created_at: now,
        updated_at: now,
    });
    if mission.objective != objective {
        // No objective-specific plan or evidence may carry into an explicit
        // new mission. Clearing all derived state also lets a new mission
        // recover from malformed saved progress instead of remaining stuck.
        mission.goal_contract = None;
        mission.semantic_expansion.clear();
        mission.success_criteria.clear();
        mission.validation_plan.clear();
        mission.verification_criteria.clear();
        mission.checkpoints.clear();
    }
    mission.objective = objective.to_string();
    mission.long_horizon_intent = default_long_horizon_intent(objective);
    mission.status = MissionStatus::Active;
    mission.updated_at = now;
    save(&mission)?;
    Ok(mission)
}

pub fn save_goal_contract(session_id: &str, contract: &GoalContract) -> Result<()> {
    let mut mission = load(session_id)?.ok_or_else(|| {
        anyhow::anyhow!("cannot persist goal contract: mission for session {session_id} is missing")
    })?;
    let value = serde_json::to_value(contract)?;
    if mission.goal_contract.as_ref() == Some(&value) {
        return Ok(());
    }
    mission.goal_contract = Some(value);
    mission.updated_at = Utc::now();
    save(&mission)
}

pub fn update_status(session_id: &str, status: MissionStatus) -> Result<Option<Mission>> {
    let Some(mut mission) = load(session_id)? else {
        return Ok(None);
    };
    mission.status = status;
    mission.updated_at = Utc::now();
    save(&mission)?;
    Ok(Some(mission))
}

pub fn checkpoint(session_id: &str, summary: &str) -> Result<Option<Mission>> {
    let summary = summary.trim();
    if summary.is_empty() {
        anyhow::bail!("checkpoint summary cannot be empty");
    }
    let Some(mut mission) = load(session_id)? else {
        return Ok(None);
    };
    mission.checkpoints.push(MissionCheckpoint {
        at: Utc::now(),
        summary: summary.to_string(),
    });
    mission.updated_at = Utc::now();
    save(&mission)?;
    Ok(Some(mission))
}

pub fn clear(session_id: &str) -> Result<bool> {
    let path = mission_path(session_id)?;
    if path.exists() {
        std::fs::remove_file(path)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn render_status(mission: &Mission) -> String {
    let mut out = format!(
        "Mission **{}**\n\nStatus: **{}**\n\nLong-horizon intent: {}",
        mission.objective,
        mission.status.as_str(),
        mission.long_horizon_intent
    );
    if let Some(last) = mission.checkpoints.last() {
        out.push_str(&format!("\n\nLast checkpoint: {}", last.summary));
    }
    out.push_str("\n\nMission loop: keep updating todos within the authorized scope, validate progress, and continue until complete, blocked, paused, or a decision is needed.");
    out
}

const ACTIVE_MISSION_LIST_LIMIT: usize = 6;
const ACTIVE_MISSION_ITEM_CHARS: usize = 140;

/// Bound repeated prompt data while preserving the start and end of long
/// criteria, where task intent and acceptance details commonly live.
fn mission_prompt_excerpt(value: &str, max_chars: usize) -> String {
    let char_count = value.chars().count();
    if char_count <= max_chars {
        return value.to_owned();
    }
    if max_chars <= 1 {
        return "…".chars().take(max_chars).collect();
    }
    let payload = max_chars - 1;
    let tail_count = payload / 3;
    let head_count = payload - tail_count;
    let head: String = value.chars().take(head_count).collect();
    let tail: String = value.chars().skip(char_count - tail_count).collect();
    format!("{head}…{tail}")
}

fn append_bounded_mission_items(prompt: &mut String, label: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    prompt.push_str(label);
    prompt.push_str(":\n");
    for item in items.iter().take(ACTIVE_MISSION_LIST_LIMIT) {
        prompt.push_str("- ");
        prompt.push_str(&escape_xml_text(&mission_prompt_excerpt(
            item,
            ACTIVE_MISSION_ITEM_CHARS,
        )));
        prompt.push('\n');
    }
    if items.len() > ACTIVE_MISSION_LIST_LIMIT {
        prompt.push_str(&format!(
            "- {} additional items remain in the saved mission; use tool_help to discover `mission`, then page action=criteria by offset before finalizing.\n",
            items.len() - ACTIVE_MISSION_LIST_LIMIT
        ));
    }
}

pub fn active_system_reminder(session_id: &str) -> Result<Option<String>> {
    let Some(mission) = load(session_id)? else {
        return Ok(None);
    };
    if !matches!(mission.status, MissionStatus::Active) {
        return Ok(None);
    }
    let restored_contract = restore_goal_contract(&mission);
    // Provider requests resend the dynamic prompt on every tool iteration.
    // Keep the live reminder to the durable facts needed to resume; the full
    // continuation playbook remains available through the explicit renderer.
    let mut prompt = format!(
        "<active_mission>\nObjective: {}\nLong-horizon intent: {}\n",
        escape_xml_text(&mission_prompt_excerpt(&mission.objective, 700)),
        escape_xml_text(&mission_prompt_excerpt(&mission.long_horizon_intent, 500))
    );
    // A restored contract already incorporates the validation plan as runtime
    // criteria; repeating both lists on every inference wastes tokens.
    if !matches!(&restored_contract, Ok(Some(_))) {
        append_bounded_mission_items(&mut prompt, "Validation plan", &mission.validation_plan);
    }
    if !mission.verification_criteria.is_empty() {
        prompt.push_str("Configured verification predicates (not proof of execution):\n");
        for criterion in mission
            .verification_criteria
            .iter()
            .take(ACTIVE_MISSION_LIST_LIMIT)
        {
            prompt.push_str("- ");
            prompt.push_str(&escape_xml_text(&mission_prompt_excerpt(
                &criterion.statement,
                ACTIVE_MISSION_ITEM_CHARS,
            )));
            prompt.push_str(" [");
            prompt.push_str(match &criterion.check {
                crate::alphacode_task_types::goal_contract::CriterionCheck::ModelAsserted => {
                    "model assertion"
                }
                crate::alphacode_task_types::goal_contract::CriterionCheck::RuntimeDetectable(
                    _,
                ) => "legacy text check; requires independent evidence",
                crate::alphacode_task_types::goal_contract::CriterionCheck::ExternalArtifact {
                    ..
                } => "external artifact predicate",
                crate::alphacode_task_types::goal_contract::CriterionCheck::ToolMetadata {
                    ..
                } => "tool metadata predicate",
            });
            prompt.push_str("]\n");
        }
        if mission.verification_criteria.len() > ACTIVE_MISSION_LIST_LIMIT {
            prompt.push_str(&format!(
                "- {} additional predicates remain persisted; use tool_help to discover `mission`, then page action=criteria by offset when needed.\n",
                mission.verification_criteria.len() - ACTIVE_MISSION_LIST_LIMIT
            ));
        }
    }
    if let Some(checkpoint) = mission.checkpoints.last() {
        prompt.push_str("Latest checkpoint (historical; revalidate): ");
        prompt.push_str(&escape_xml_text(&mission_prompt_excerpt(
            &checkpoint.summary,
            500,
        )));
        prompt.push('\n');
    }
    match restored_contract {
        Ok(Some(contract)) => {
            let verified_count = contract
                .success_criteria
                .iter()
                .enumerate()
                .filter(|(index, _)| contract.criterion_verified(*index))
                .count();
            prompt.push_str(&format!(
                "Acceptance criteria and runtime progress, phase {} ({verified_count}/{} verified):\n",
                contract.phase.as_str(),
                contract.success_criteria.len(),
            ));
            let open_criteria: Vec<_> = contract
                .success_criteria
                .iter()
                .enumerate()
                .filter(|(index, _)| !contract.criterion_verified(*index))
                .collect();
            for (index, criterion) in open_criteria.iter().take(ACTIVE_MISSION_LIST_LIMIT) {
                prompt.push_str(&format!(
                    "- [unverified #{}] {}\n",
                    *index + 1,
                    escape_xml_text(&mission_prompt_excerpt(
                        &criterion.statement,
                        ACTIVE_MISSION_ITEM_CHARS,
                    ))
                ));
            }
            if open_criteria.len() > ACTIVE_MISSION_LIST_LIMIT {
                prompt.push_str(&format!(
                    "- {} more unverified criteria remain in the runtime contract; use tool_help to discover `mission`, then page action=criteria by offset; do not finalize while they remain open.\n",
                    open_criteria.len() - ACTIVE_MISSION_LIST_LIMIT
                ));
            }
            if let Some(evidence) = &contract.terminal_evidence {
                prompt.push_str("Terminal evidence: ");
                prompt.push_str(&escape_xml_text(&mission_prompt_excerpt(
                    &evidence.description,
                    ACTIVE_MISSION_ITEM_CHARS,
                )));
                prompt.push('\n');
            }
        }
        Ok(None) => {
            if !mission.success_criteria.is_empty() {
                append_bounded_mission_items(
                    &mut prompt,
                    "Acceptance criteria (unverified)",
                    &mission.success_criteria,
                );
            }
        }
        Err(_) => prompt.push_str(
            "Persisted runtime progress is unreadable; treat completion as unverified and re-check before concluding.\n",
        ),
    }
    prompt.push_str("Resume the same objective; do not infer completion from a checkpoint or missing history. </active_mission>");
    Ok(Some(prompt))
}

pub fn render_mission_continuation_prompt(mission: &Mission) -> String {
    // Substitute each template token once; never expand token-like text inside
    // user data during a later replacement pass.
    let mut prompt = String::new();
    let mut remainder = MISSION_CONTINUATION_TEMPLATE;
    while let Some(start) = remainder.find("{{ ") {
        prompt.push_str(&remainder[..start]);
        remainder = &remainder[start..];
        let Some(end) = remainder.find(" }}") else {
            break;
        };
        let token = &remainder[..end + 3];
        match token {
            "{{ objective }}" => prompt.push_str(&escape_xml_text(&mission.objective)),
            "{{ long_horizon_intent }}" => {
                prompt.push_str(&escape_xml_text(&mission.long_horizon_intent));
            }
            _ => prompt.push_str(token),
        }
        remainder = &remainder[end + 3..];
    }
    prompt.push_str(remainder);
    // These persisted requirements used to be omitted on continuation, leaving
    // only the broad objective after context loss. Keep them as escaped data.
    prompt.push_str("\n\n<mission_acceptance_context>\n");
    for (label, items) in [
        ("Success criteria", &mission.success_criteria),
        ("Validation plan", &mission.validation_plan),
    ] {
        if !items.is_empty() {
            prompt.push_str(label);
            prompt.push_str(":\n");
            for item in items {
                prompt.push_str("- ");
                prompt.push_str(&escape_xml_text(item));
                prompt.push('\n');
            }
        }
    }
    if !mission.verification_criteria.is_empty() {
        prompt.push_str("Configured verification predicates (not proof of execution):\n");
        if let Ok(criteria) = serde_json::to_string(&mission.verification_criteria) {
            prompt.push_str(&escape_xml_text(&criteria));
            prompt.push('\n');
        }
    }
    if let Some(checkpoint) = mission.checkpoints.last() {
        prompt.push_str("Latest checkpoint (historical context; revalidate current state):\n");
        prompt.push_str(&escape_xml_text(&checkpoint.summary));
        prompt.push('\n');
    }
    if let Some(value) = mission.goal_contract.as_ref() {
        match serde_json::from_value::<GoalContract>(value.clone()) {
            Ok(contract) => {
                prompt.push_str("Persisted runtime goal progress (derived from tool evidence):\n");
                prompt.push_str(&format!("Phase: {}\n", contract.phase.as_str()));
                for (index, criterion) in contract.success_criteria.iter().enumerate() {
                    let state = if contract.criterion_verified(index) {
                        "verified"
                    } else {
                        "not yet verified"
                    };
                    prompt.push_str(&format!(
                        "- [{}] {}",
                        state,
                        escape_xml_text(&criterion.statement)
                    ));
                    if let Some(evidence) = contract
                        .criterion_evidence
                        .iter()
                        .find(|evidence| evidence.criterion_index == index)
                    {
                        prompt.push_str(&format!(
                            " (evidence: {} / {})",
                            escape_xml_text(&evidence.tool_name),
                            escape_xml_text(&evidence.tool_call_id)
                        ));
                    }
                    prompt.push('\n');
                }
                if let Some(evidence) = &contract.terminal_evidence {
                    prompt.push_str("Terminal evidence: ");
                    prompt.push_str(&escape_xml_text(&evidence.description));
                    prompt.push('\n');
                }
            }
            Err(_) => {
                // Keep the damage visible in continuation context. Silently
                // dropping this field made a resumed agent treat missing
                // evidence as if no persisted progress had ever existed.
                prompt.push_str(
                    "Persisted runtime goal progress could not be read. Treat completion as unverified, preserve the mission criteria above, and re-check prior work before concluding.\n",
                );
            }
        }
    }
    prompt.push_str("</mission_acceptance_context>\n");
    prompt
}

fn escape_xml_text(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn save(mission: &Mission) -> Result<()> {
    crate::storage::write_json_fast(&mission_path(&mission.session_id)?, mission)
}

fn mission_path(session_id: &str) -> Result<PathBuf> {
    crate::todo::validate_session_id(session_id)
        .with_context(|| format!("invalid mission session id {session_id:?}"))?;
    Ok(crate::storage::alphacode_dir()?
        .join("missions")
        .join(format!("{session_id}.json")))
}

fn default_long_horizon_intent(objective: &str) -> String {
    format!(
        "Complete `{}` within the user's authorized scope: preserve explicit constraints, refresh the todo frontier as evidence changes, verify acceptance criteria, and propose optional adjacent work separately.",
        objective
    )
}

/// Create a GoalContract from a Mission's success_criteria and validation_plan.
/// Returns `None` if the mission has no success criteria to build a contract from.
pub fn contract_from_mission(mission: &Mission) -> Option<GoalContract> {
    if mission.success_criteria.is_empty()
        && mission.validation_plan.is_empty()
        && mission.verification_criteria.is_empty()
    {
        return None;
    }

    let mut criteria = mission.success_criteria.clone();
    // Validation plan items become additional criteria
    for item in &mission.validation_plan {
        if !criteria.contains(item) {
            criteria.push(item.clone());
        }
    }

    let mut contract = GoalContract::new(&mission.objective, criteria);
    for verification in &mission.verification_criteria {
        if let Some(criterion) = contract
            .success_criteria
            .iter_mut()
            .find(|criterion| criterion.statement == verification.statement)
        {
            *criterion = verification.clone();
        } else {
            contract.success_criteria.push(verification.clone());
        }
    }
    if !mission.verification_criteria.is_empty() {
        // A successful build must not bypass a separately required test or
        // artifact check. Unconfigured prose criteria continue to need review.
        contract.stop_policy = StopPolicy::AllCriteriaSatisfied;
    }
    contract.budgets = PhaseBudgets::default();
    Some(contract)
}

/// Restore runtime progress only when the objective and full criterion set
/// still match the active mission. A changed mission starts with clean evidence.
pub fn restore_goal_contract(mission: &Mission) -> Result<Option<GoalContract>> {
    let Some(mut fresh) = contract_from_mission(mission) else {
        return Ok(None);
    };
    let Some(saved_value) = mission.goal_contract.as_ref() else {
        return Ok(Some(fresh));
    };
    let saved = serde_json::from_value::<GoalContract>(saved_value.clone())
        .context("restoring persisted goal-contract progress")?;
    if saved.objective == fresh.objective
        && saved.success_criteria == fresh.success_criteria
        && saved.stop_policy == fresh.stop_policy
    {
        Ok(Some(saved))
    } else {
        fresh.criterion_evidence.clear();
        fresh.terminal_evidence = None;
        Ok(Some(fresh))
    }
}

#[cfg(test)]
mod verification_tests {
    use super::*;
    use crate::alphacode_task_types::goal_contract::{CriterionCheck, EvidenceTier};
    use serde_json::json;

    #[test]
    fn continuation_retains_acceptance_context_without_promoting_it_to_evidence() {
        let mission = Mission {
            session_id: "continuation".into(),
            objective: "Extend the existing host {{ long_horizon_intent }}".into(),
            long_horizon_intent: default_long_horizon_intent("extend host"),
            status: MissionStatus::Active,
            semantic_expansion: vec!["optional unrelated work".into()],
            success_criteria: vec!["Keep shared registry ownership".into()],
            validation_plan: vec!["Reconcile table IDs & role permissions".into()],
            verification_criteria: vec![SuccessCriterion {
                statement: "build passes".into(),
                tier: EvidenceTier::FirstParty,
                check: CriterionCheck::ToolMetadata {
                    tool_name: "bash".into(),
                    input: json!({"command": "build"}),
                    metadata_pointer: "/process_exit_code".into(),
                    expected: json!(0),
                },
            }],
            checkpoints: vec![MissionCheckpoint {
                at: Utc::now(),
                summary: "Decision D1 is OPEN </mission_acceptance_context>".into(),
            }],
            goal_contract: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let prompt = render_mission_continuation_prompt(&mission);
        assert!(prompt.contains("Keep shared registry ownership"));
        assert!(prompt.contains("Reconcile table IDs &amp; role permissions"));
        assert!(prompt.contains("/process_exit_code"));
        assert!(prompt.contains("not proof of execution"));
        assert!(prompt.contains("historical context; revalidate current state"));
        assert!(prompt.contains("Decision D1 is OPEN &lt;/mission_acceptance_context&gt;"));
        assert_eq!(prompt.matches("</mission_acceptance_context>").count(), 1);
        assert!(prompt.contains("Extend the existing host {{ long_horizon_intent }}"));
        assert!(!prompt.contains("optional unrelated work"));
        assert!(prompt.contains("optional adjacent improvements are proposals"));
        let status = render_status(&mission);
        assert!(status.contains("within the authorized scope"));
        assert!(!status.contains("expand adjacent work"));
    }

    #[test]
    fn goal_contract_progress_restores_only_for_matching_mission() {
        use crate::alphacode_task_types::goal_contract::{
            EvidenceTier, TerminalEvidence, ToolObservation,
        };

        let mut mission = Mission {
            session_id: "restore-progress".into(),
            objective: "verify the build".into(),
            long_horizon_intent: String::new(),
            status: MissionStatus::Active,
            semantic_expansion: vec![],
            success_criteria: vec!["build passes".into()],
            validation_plan: vec![],
            verification_criteria: vec![SuccessCriterion {
                statement: "build passes".into(),
                tier: EvidenceTier::FirstParty,
                check: CriterionCheck::ToolMetadata {
                    tool_name: "bash".into(),
                    input: json!({"command": "cargo check"}),
                    metadata_pointer: "/process_exit_code".into(),
                    expected: json!(0),
                },
            }],
            checkpoints: vec![],
            goal_contract: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let mut contract = contract_from_mission(&mission).unwrap();
        contract.observe(&ToolObservation {
            tool_call_id: "check-1",
            tool_name: "bash",
            input: &json!({"command": "cargo check"}),
            metadata: Some(&json!({"process_exit_code": 0})),
            succeeded: true,
        });
        contract.mark_terminal(TerminalEvidence {
            criterion_index: 0,
            tier: EvidenceTier::FirstParty,
            description: "Build check passed".into(),
            observed_at: Utc::now(),
        });
        mission.goal_contract = Some(serde_json::to_value(&contract).unwrap());

        let serialized = serde_json::to_value(&mission).unwrap();
        let restored_mission: Mission = serde_json::from_value(serialized).unwrap();
        let restored = restore_goal_contract(&restored_mission).unwrap().unwrap();
        assert!(restored.criterion_verified(0));
        assert!(restored.is_terminal());
        assert_eq!(restored.phase, contract.phase);
        assert!(
            render_mission_continuation_prompt(&restored_mission)
                .contains("[verified] build passes")
        );

        let mut changed_mission = restored_mission;
        changed_mission.success_criteria[0] = "all integration checks pass".into();
        let reset = restore_goal_contract(&changed_mission).unwrap().unwrap();
        assert!(!reset.criterion_verified(0));
        assert!(!reset.is_terminal());
    }

    #[test]
    fn mission_checks_replace_matching_prose_and_require_all_criteria() {
        let mut mission = Mission {
            session_id: "test".into(),
            objective: "verify".into(),
            long_horizon_intent: String::new(),
            status: MissionStatus::Active,
            semantic_expansion: vec![],
            success_criteria: vec!["build passes".into()],
            validation_plan: vec!["review output".into()],
            verification_criteria: vec![],
            checkpoints: vec![],
            goal_contract: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let mut saved = serde_json::to_value(&mission).unwrap();
        saved
            .as_object_mut()
            .unwrap()
            .remove("verification_criteria");
        let legacy: Mission = serde_json::from_value(saved).unwrap();
        assert!(legacy.verification_criteria.is_empty());
        mission.verification_criteria.push(SuccessCriterion {
            statement: "build passes".into(),
            tier: EvidenceTier::FirstParty,
            check: CriterionCheck::ToolMetadata {
                tool_name: "bash".into(),
                input: json!({"command": "build"}),
                metadata_pointer: "/process_exit_code".into(),
                expected: json!(0),
            },
        });
        let contract = contract_from_mission(&mission).unwrap();
        assert_eq!(contract.stop_policy, StopPolicy::AllCriteriaSatisfied);
        assert_eq!(contract.success_criteria.len(), 2);
        assert_eq!(
            contract.success_criteria[0],
            mission.verification_criteria[0]
        );
        assert_eq!(
            contract.success_criteria[1].check,
            CriterionCheck::ModelAsserted
        );
    }

    #[test]
    fn mission_storage_rejects_path_traversal_and_reserved_ids() {
        for invalid in ["../escape", "a/b", "a\\b", "", "CON", "session-plan"] {
            assert!(
                mission_path(invalid).is_err(),
                "session id {invalid:?} should be rejected"
            );
        }
        assert!(mission_path("session-safe_123").is_ok());
    }
}
