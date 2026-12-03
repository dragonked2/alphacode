//! Model selection regression scenarios.
use super::*;

#[test]
fn test_render_batch_subcall_line_shows_model_provided_intent() {
    tools_ui::tests_tool_call_details_override::set(true);
    let tool = ToolCall {
        id: "batch-1-read".to_string(),
        name: "read".to_string(),
        input: serde_json::json!({"file_path": "src/tui/ui_messages.rs"}),
        intent: Some("Inspect completed batch rendering".to_string()),
        thought_signature: None,
    };

    let mut lines = Vec::new();
    tools_ui::push_batch_subcall_lines(
        &mut lines,
        &tool,
        "✓",
        rgb(100, 180, 100),
        50,
        Some(120),
        None,
    );
    let rendered = extract_line_text(&lines[0]);

    assert!(
        rendered.contains("read · Inspect completed batch rendering ·"),
        "rendered={rendered:?}"
    );
    assert!(rendered.contains("ui_messages.rs"), "rendered={rendered:?}");
    tools_ui::tests_tool_call_details_override::set(false);
}
