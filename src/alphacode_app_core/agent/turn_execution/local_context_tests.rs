use super::*;
use serde_json::json;

#[test]
fn compact_schemas_preserve_named_properties_and_literal_data() {
    let literal = json!({"description": "payload", "title": "value", "examples": [1]});
    let mut schema = json!({
        "type": "object", "description": "verbose annotation",
        "properties": {
            "description": {"type": "string", "description": "annotation"},
            "title": {"type": "object", "const": literal, "default": literal},
            "examples": {"type": "array", "items": {"type": "string", "title": "annotation"}}
        },
        "required": ["description", "title", "examples"],
        "anyOf": [{"description": "annotation", "properties": {"title": {"const": "kept"}}}]
    });
    strip_schema_annotations(&mut schema);
    assert!(schema.get("description").is_none());
    assert_eq!(
        schema["properties"]["description"],
        json!({"type": "string"})
    );
    assert_eq!(schema["properties"]["title"]["const"], literal);
    assert_eq!(schema["properties"]["title"]["default"], literal);
    assert_eq!(
        schema["properties"]["examples"]["items"],
        json!({"type": "string"})
    );
    assert_eq!(schema["anyOf"][0]["properties"]["title"]["const"], "kept");
    assert!(schema["anyOf"][0].get("description").is_none());
}

fn definition(name: &str, description: String, input_schema: serde_json::Value) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        description,
        input_schema,
    }
}

#[test]
fn trivial_local_chat_does_not_advertise_tools() {
    let tools = vec![definition(
        "bash",
        "Run a shell command".to_string(),
        json!({}),
    )];
    assert!(context_adaptive_tools(&tools, "hello", 16_384).is_empty());
}

#[test]
fn local_tool_selection_keeps_discovery_and_explicit_promotions() {
    let tools = vec![
        definition("read", "Read files".into(), json!({"type":"object"})),
        definition("tool_help", "Find tools".into(), json!({"type":"object"})),
        definition(
            "sqlmap",
            "Test SQL injection".into(),
            json!({"type":"object"}),
        ),
    ];
    let promoted = ["sqlmap".to_string()].into_iter().collect();
    let selected =
        context_adaptive_tools_with_promotions(&tools, "Inspect the repository", 4096, &promoted);
    assert!(selected.iter().any(|tool| tool.name == "tool_help"));
    assert!(selected.iter().any(|tool| tool.name == "sqlmap"));
}

#[test]
fn local_task_gets_compact_relevant_tools_within_its_schema_budget() {
    let annotated_schema = json!({
        "type": "object",
        "title": "Search arguments",
        "description": "Search source files by a query.",
        "properties": {
            "query": {
                "type": "string",
                "title": "Query",
                "description": "Text to search for.",
                "examples": ["context_window"]
            }
        },
        "required": ["query"]
    });
    let mut tools = vec![
        definition(
            "alphagrep",
            "Search source code for matching definitions.".to_string(),
            annotated_schema,
        ),
        definition("read", "Read a file".to_string(), json!({"type":"object"})),
        definition(
            "write",
            "Write a file".to_string(),
            json!({"type":"object"}),
        ),
    ];
    for index in 0..83 {
        tools.push(definition(
            &format!("unrelated_{index}"),
            format!(
                "{}\n\nAdditional details that are unnecessary for this request.",
                "An unrelated specialized workflow. ".repeat(24)
            ),
            json!({"type":"object", "properties":{"payload":{"type":"string"}}}),
        ));
    }

    let selected = context_adaptive_tools(
        &tools,
        "Search the repository source for the function definition",
        16_384,
    );

    assert!(selected.len() < tools.len());
    assert!(selected.iter().any(|tool| tool.name == "alphagrep"));
    assert!(selected.iter().any(|tool| tool.name == "read"));
    assert!(ToolDefinition::aggregate_prompt_token_estimate(&selected) <= 4_096);
    let search = selected
        .iter()
        .find(|tool| tool.name == "alphagrep")
        .expect("relevant search tool should remain available");
    assert_eq!(
        search.input_schema,
        json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"]
        })
    );
}
