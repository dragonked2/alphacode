use super::*;

#[test]
fn prompt_size_matches_actual_json_with_escaped_and_unicode_fields() {
    let definition = ToolDefinition {
        name: "tool\"\\\n".into(),
        description: "مرحبا 图片 \t\u{0001}".into(),
        input_schema: serde_json::json!({"nested": {"array": [1, true, null, "\n"]}}),
    };
    assert_eq!(
        definition.prompt_chars(),
        serde_json::to_vec(&definition).unwrap().len()
    );
}
