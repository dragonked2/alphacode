use super::*;

fn tool(name: &str, input: serde_json::Value) -> ToolCall {
    ToolCall {
        id: String::new(),
        name: name.to_string(),
        input,
        intent: None,
        thought_signature: None,
    }
}

#[test]
fn skill_name_is_surfaced_for_skill_calls() {
    let load = tool(
        "skill_manage",
        serde_json::json!({"action": "load", "name": "tui_design"}),
    );
    assert_eq!(skill_name_for_tool(&load), Some("tui_design"));

    // Legacy `skill` spelling and `skill` input alias.
    let legacy = tool(
        "skill",
        serde_json::json!({"action": "load", "skill": "ctf"}),
    );
    assert_eq!(skill_name_for_tool(&legacy), Some("ctf"));

    // Non-skill tools never produce a skill suffix.
    assert_eq!(
        skill_name_for_tool(&tool("read", serde_json::json!({"file_path": "a"}))),
        None
    );

    // Missing or blank names produce no suffix (never `( )`).
    assert_eq!(
        skill_name_for_tool(&tool("skill_manage", serde_json::json!({"action": "list"}))),
        None
    );
    assert_eq!(
        skill_name_for_tool(&tool("skill_manage", serde_json::json!({"name": "   "}))),
        None
    );
}

#[test]
fn skill_summary_carries_only_the_action() {
    // The skill name renders inline next to the tool name, so the summary
    // must not repeat it.
    let load = tool(
        "skill_manage",
        serde_json::json!({"action": "load", "name": "tui_design"}),
    );
    assert_eq!(get_tool_summary_with_budget(&load, 50, None), "load");

    // Matches SkillInput's default action when no action is supplied.
    let bare = tool("skill_manage", serde_json::json!({"name": "tui_design"}));
    assert_eq!(get_tool_summary_with_budget(&bare, 50, None), "load");
}
