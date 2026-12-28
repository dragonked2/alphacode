use crate::alphacode_message_types::{
    ContentBlock, Message as ChatMessage, Role, TOOL_OUTPUT_MISSING_TEXT, ToolDefinition,
    sanitize_tool_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const COPILOT_API_VERSION: &str = "2025-04-01";

/// Default model id. This must be a **Copilot catalog** id (dot-separated,
/// e.g. `claude-sonnet-4.6`), not the Anthropic-native hyphenated form: the
/// Copilot API rejects the latter with HTTP 400 `model_not_supported`
/// (issue #640). Keep this in sync with the head of [`FALLBACK_MODELS`].
pub const DEFAULT_MODEL: &str = "claude-sonnet-4.6";

pub const FALLBACK_MODELS: &[&str] = &[
    "claude-sonnet-4.6",
    "claude-sonnet-4.5",
    "claude-haiku-4.5",
    "claude-opus-4.6",
    "claude-opus-4.6-fast",
    "claude-opus-4.5",
    "claude-sonnet-4",
    "gemini-3-pro-preview",
    "gpt-5.4",
    "gpt-5.4-pro",
    "gpt-5.3-codex",
    "gpt-5.2-codex",
    "gpt-5.2",
    "gpt-5.1-codex-max",
    "gpt-5.1-codex",
    "gpt-5.1",
    "gpt-5.1-codex-mini",
    "gpt-5-mini",
    "gpt-4.1",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedCatalog {
    pub models: Vec<String>,
    pub fetched_at_rfc3339: String,
}

pub fn is_known_display_model(model: &str) -> bool {
    FALLBACK_MODELS.contains(&model)
}

pub fn max_token_parameter_for_model(model: &str) -> &'static str {
    let normalized = model.trim().to_ascii_lowercase();
    if normalized.starts_with("gpt-5") {
        "max_completion_tokens"
    } else {
        "max_tokens"
    }
}

pub fn add_max_token_parameter(body: &mut Value, model: &str, max_tokens: u32) {
    body[max_token_parameter_for_model(model)] = json!(max_tokens);
}

/// Build OpenAI-compatible messages array from alphacode's message format.
///
/// Properly pairs tool_use blocks (in assistant messages) with their
/// corresponding tool_result blocks (in user messages), handling out-of-order
/// results and missing outputs.
pub fn build_messages(system: &str, messages: &[ChatMessage]) -> Vec<Value> {
    let mut result = Vec::new();
    let missing_output = format!("[Error] {}", TOOL_OUTPUT_MISSING_TEXT);

    if !system.is_empty() {
        result.push(json!({
            "role": "system",
            "content": system,
        }));
    }

    let mut tool_result_last_pos: HashMap<String, usize> = HashMap::new();
    for (idx, msg) in messages.iter().enumerate() {
        if let Role::User = msg.role {
            for block in &msg.content {
                if let ContentBlock::ToolResult { tool_use_id, .. } = block {
                    tool_result_last_pos.insert(tool_use_id.clone(), idx);
                }
            }
        }
    }

    let mut tool_calls_seen: HashSet<String> = HashSet::new();
    let mut pending_tool_results: HashMap<String, String> = HashMap::new();
    let mut used_tool_results: HashSet<String> = HashSet::new();

    for (idx, msg) in messages.iter().enumerate() {
        match msg.role {
            Role::User => {
                let mut text_parts: Vec<&str> = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            text_parts.push(text.as_str());
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            if used_tool_results.contains(tool_use_id) {
                                continue;
                            }
                            let output = if is_error == &Some(true) {
                                format!("[Error] {}", content)
                            } else if content.is_empty() {
                                TOOL_OUTPUT_MISSING_TEXT.to_string()
                            } else {
                                content.clone()
                            };
                            if tool_calls_seen.contains(tool_use_id) {
                                result.push(json!({
                                    "role": "tool",
                                    "tool_call_id": sanitize_tool_id(tool_use_id),
                                    "content": output,
                                }));
                                used_tool_results.insert(tool_use_id.clone());
                            } else if !pending_tool_results.contains_key(tool_use_id) {
                                pending_tool_results.insert(tool_use_id.clone(), output);
                            }
                        }
                        _ => {}
                    }
                }

                let text = text_parts.join("\n");
                if !text.is_empty() {
                    result.push(json!({
                        "role": "user",
                        "content": text,
                    }));
                }
            }
            Role::Assistant => {
                let mut content_text = String::new();
                let mut tool_calls = Vec::new();
                let mut post_tool_outputs: Vec<(String, String)> = Vec::new();
                let mut missing_tool_outputs: Vec<String> = Vec::new();

                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            content_text.push_str(text);
                        }
                        ContentBlock::ToolUse {
                            id, name, input, ..
                        } => {
                            let args = if input.is_object() {
                                let mut input = input.clone();
                                crate::alphacode_provider_core::sanitize_wire_value(&mut input);
                                input.to_string()
                            } else {
                                "{}".to_string()
                            };
                            tool_calls.push(json!({
                                "id": sanitize_tool_id(id),
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": args,
                                }
                            }));
                            tool_calls_seen.insert(id.clone());
                            if let Some(output) = pending_tool_results.remove(id) {
                                post_tool_outputs.push((id.clone(), output));
                                used_tool_results.insert(id.clone());
                            } else {
                                let has_future_output = tool_result_last_pos
                                    .get(id)
                                    .map(|pos| *pos > idx)
                                    .unwrap_or(false);
                                if !has_future_output {
                                    missing_tool_outputs.push(id.clone());
                                    used_tool_results.insert(id.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }

                let mut assistant_msg = json!({
                    "role": "assistant",
                });

                if !content_text.is_empty() {
                    assistant_msg["content"] = json!(content_text);
                } else {
                    assistant_msg["content"] = json!("");
                }
                if !tool_calls.is_empty() {
                    assistant_msg["tool_calls"] = json!(tool_calls);
                }

                if !content_text.is_empty() || !tool_calls.is_empty() {
                    result.push(assistant_msg);

                    for (tool_call_id, output) in post_tool_outputs {
                        result.push(json!({
                            "role": "tool",
                            "tool_call_id": sanitize_tool_id(&tool_call_id),
                            "content": output,
                        }));
                    }

                    for missing_id in missing_tool_outputs {
                        result.push(json!({
                            "role": "tool",
                            "tool_call_id": sanitize_tool_id(&missing_id),
                            "content": missing_output.clone(),
                        }));
                    }
                }
            }
            // Unknown role from a newer build: no wire equivalent, skip it.
            Role::Unknown => {}
        }
    }

    crate::alphacode_provider_core::sanitize_wire_values(&mut result);
    result
}

/// Memoized wire toolsets: description/schema sanitization and
/// wire sanitization otherwise rerun for every tool on every
/// request iteration and retry, over a toolset that does not
/// change mid-session. Keyed by tool names/descriptions/schemas
/// plus the description cap (the only configuration the build
/// reads); any change rebuilds. Hits clone the stored output, so
/// callers own what they receive and the bytes match an uncached
/// build exactly.
static TOOLS_MEMO: crate::alphacode_provider_core::SchemaMemo<Vec<Value>> =
    crate::alphacode_provider_core::SchemaMemo::new(8, 4 * 1024 * 1024);

/// Build OpenAI-compatible tools array.
pub fn build_tools(tools: &[ToolDefinition]) -> Vec<Value> {
    let mut fingerprint =
        crate::alphacode_provider_core::SchemaFingerprint::new("copilot-build-tools-v1");
    fingerprint.write_usize(crate::alphacode_provider_core::tool_description_max_chars());
    fingerprint.write_tools(tools);
    TOOLS_MEMO.get_or_build(&fingerprint, || build_tools_uncached(tools))
}

fn build_tools_uncached(tools: &[ToolDefinition]) -> Vec<Value> {
    let mut built: Vec<Value> = tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": &t.name,
                    // Prompt-visible. Approximate token cost for this field:
                    // t.description_token_estimate(). Capped via the shared
                    // helper (N-7): Copilot's OpenAI-compatible gateways
                    // enforce the same 1024-char description limit, and
                    // schema descriptions are normalized the same way.
                    "description": crate::alphacode_provider_core::sanitize_tool_description(&t.description),
                    "parameters": crate::alphacode_provider_core::sanitize_schema_descriptions(&t.input_schema),
                }
            })
        })
        .collect();
    crate::alphacode_provider_core::sanitize_wire_values(&mut built);
    built
}

#[cfg(test)]
mod build_tools_normalization_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn build_tools_caps_overlong_description_and_schema_descriptions() {
        // N-7: the Copilot builder must apply the shared normalization
        // like every other provider builder.
        let long = "x".repeat(2_500);
        let tools = vec![ToolDefinition {
            name: "demo".to_string(),
            description: long.clone(),
            input_schema: json!({
                "type": "object",
                "properties": { "path": { "type": "string", "description": long } }
            }),
        }];
        let built = build_tools(&tools);
        let description = built[0]["function"]["description"].as_str().unwrap();
        assert!(
            description.chars().count()
                <= crate::alphacode_provider_core::DEFAULT_TOOL_DESCRIPTION_MAX_CHARS,
            "description must be capped, got {} chars",
            description.chars().count()
        );
        let nested = built[0]["function"]["parameters"]["properties"]["path"]["description"]
            .as_str()
            .unwrap();
        assert!(
            nested.chars().count()
                <= crate::alphacode_provider_core::DEFAULT_TOOL_DESCRIPTION_MAX_CHARS,
            "schema descriptions must be capped too"
        );
    }

    #[test]
    fn build_tools_memoized_output_is_byte_identical_and_change_misses() {
        let tools = vec![ToolDefinition {
            name: "memo_probe_copilot".to_string(),
            description: "probe".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
        }];
        let first = serde_json::to_string(&build_tools(&tools)).unwrap();
        for _ in 0..10 {
            assert_eq!(serde_json::to_string(&build_tools(&tools)).unwrap(), first);
        }
        // Mutating a returned toolset must not poison the cached copy.
        let mut mutated = build_tools(&tools);
        mutated[0]["function"]["name"] = json!("scribbled");
        assert_eq!(serde_json::to_string(&build_tools(&tools)).unwrap(), first);
        // A changed schema rebuilds instead of serving the stale entry.
        let mut changed = tools.clone();
        changed[0].input_schema =
            json!({"type": "object", "properties": {"path": {"type": "string"}}});
        assert_ne!(
            serde_json::to_string(&build_tools(&changed)).unwrap(),
            first
        );
    }
}

#[cfg(test)]
mod wire_sanitize_tests {
    use super::*;

    fn dirty_history() -> Vec<ChatMessage> {
        vec![
            ChatMessage {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "user\0text\u{1}".to_string(),
                    cache_control: None,
                }],
                timestamp: None,
                tool_duration_ms: None,
            },
            ChatMessage {
                role: Role::Assistant,
                content: vec![
                    ContentBlock::Text {
                        text: "assistant\0text".to_string(),
                        cache_control: None,
                    },
                    ContentBlock::ToolUse {
                        id: "call_1".to_string(),
                        name: "read".to_string(),
                        input: serde_json::json!({"path": "a\0b"}),
                        thought_signature: None,
                    },
                ],
                timestamp: None,
                tool_duration_ms: None,
            },
            ChatMessage {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: "call_1".to_string(),
                    content: "tool\0output\u{2}".to_string(),
                    is_error: Some(false),
                }],
                timestamp: None,
                tool_duration_ms: None,
            },
        ]
    }

    fn assert_no_wire_controls(serialized: &str) {
        assert!(
            !serialized.contains("\\u0000")
                && !serialized.contains("\\u0001")
                && !serialized.contains("\\u0002"),
            "wire payload still carries control chars: {serialized}"
        );
    }

    #[test]
    fn copilot_messages_strip_controls_including_system() {
        let built = build_messages("sys\0tem", &dirty_history());
        assert_no_wire_controls(&serde_json::to_string(&built).unwrap());
    }
}
