use crate::alphacode_message_types::{
    ContentBlock, Message, Role, TOOL_OUTPUT_MISSING_TEXT, sanitize_tool_id,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Shared wire sanitizer: strips NUL + C0 controls (except \t\n\r).
fn strip_nul_chars(text: &str) -> std::borrow::Cow<'_, str> {
    crate::alphacode_provider_core::sanitize_wire_text(text)
}

/// Build a JSON object by moving field values in. `json!` with a
/// variable value re-clones the whole tree through `to_value`, which
/// on this path meant cloning every message content/tool-call tree a
/// second time per request.
fn json_object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    let mut object = serde_json::Map::with_capacity(N);
    for (key, value) in fields {
        object.insert(key.to_string(), value);
    }
    Value::Object(object)
}

fn role_content_message(role: &str, content: Value) -> Value {
    json_object([
        ("role", Value::String(role.to_string())),
        ("content", content),
    ])
}

fn tool_output_message(tool_call_id: String, content: String) -> Value {
    json_object([
        ("role", Value::String("tool".to_string())),
        ("tool_call_id", Value::String(tool_call_id)),
        ("content", Value::String(content)),
    ])
}

/// Normalize a tool `parameters` JSON schema for strict OpenAI-compatible
/// endpoints (issue #446).
///
/// Some backends (LM Studio being the prominent example) validate
/// `tools[].function.parameters` strictly and reject any object schema that
/// lacks a `properties` field with HTTP 400. MCP servers commonly declare
/// no-argument tools as a bare `{"type": "object"}`, and because the full tool
/// array is sent on every request, one such tool makes the provider unusable.
///
/// This recursively inserts an empty `properties: {}` into every
/// object-typed schema node that is missing it. The rewrite is semantically a
/// no-op per JSON Schema, so it is safe to apply for every OpenAI-compatible
/// endpoint rather than allow-listing strict ones.
pub fn sanitize_tool_parameters_schema(schema: &Value) -> Value {
    fn walk(node: &mut Value) {
        let Some(obj) = node.as_object_mut() else {
            if let Some(items) = node.as_array_mut() {
                for item in items {
                    walk(item);
                }
            }
            return;
        };

        let is_object_type = match obj.get("type") {
            Some(Value::String(ty)) => ty == "object",
            Some(Value::Array(types)) => types.iter().any(|ty| ty.as_str() == Some("object")),
            _ => false,
        };
        if is_object_type {
            obj.entry("properties")
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
        }

        for (key, value) in obj.iter_mut() {
            match key.as_str() {
                // Schema maps: each value is a schema.
                "properties" | "patternProperties" | "$defs" | "definitions" => {
                    if let Some(map) = value.as_object_mut() {
                        for sub in map.values_mut() {
                            walk(sub);
                        }
                    }
                }
                // Direct sub-schemas (or arrays of schemas).
                "items"
                | "additionalProperties"
                | "anyOf"
                | "oneOf"
                | "allOf"
                | "not"
                | "if"
                | "then"
                | "else"
                | "prefixItems"
                | "contains" => walk(value),
                _ => {}
            }
        }
    }

    // A bare `{}` / non-object parameters value is also rejected by strict
    // validators; OpenAI's spec models "no parameters" as an empty object
    // schema.
    let mut sanitized = if schema.is_object() {
        schema.clone()
    } else {
        serde_json::json!({ "type": "object" })
    };
    if let Some(obj) = sanitized.as_object_mut()
        && obj.is_empty()
    {
        obj.insert("type".to_string(), Value::String("object".to_string()));
    }
    flatten_top_level_combinators(&mut sanitized);
    walk(&mut sanitized);
    sanitized
}

/// Truncate and normalize a tool description to the provider's hard cap.
///
/// Thin re-export of [`crate::alphacode_provider_core::sanitize_tool_description`]
/// so OpenRouter-side callers (and any other OpenAI-compatible provider that
/// already imports from this module) keep their existing import path. See the
/// canonical doc comment in `alphacode_provider_core::tool_description` for the
/// full rationale (strict gateways reject over-long `function.description`,
/// and the swarm tool historically inlines a 16 KB `swarm-prompt.md`).
pub use crate::alphacode_provider_core::sanitize_tool_description;

/// Flatten `oneOf`/`anyOf`/`allOf` at the top level of a tool parameters
/// schema into a single object schema (issue #495).
///
/// OpenRouter forwards tool schemas to whichever upstream serves the model,
/// and Anthropic-family backends (Anthropic, Google Vertex, Amazon Bedrock)
/// reject `input_schema` combinators at the top level with HTTP 400
/// ("input_schema does not support oneOf, allOf, or anyOf at the top level").
/// One such tool bricks every request, so first-time OpenRouter logins fail on
/// their first message when the registry contains a multi-action tool that
/// models its action branches with top-level `anyOf`.
///
/// Mirror the direct Anthropic provider's `anthropic_input_schema`: keep the
/// common object shape, merge branch `properties` in as optional fields, and
/// only promote `required` from `allOf` branches (whose constraints all
/// apply). Runtime tool deserialization remains the authority for
/// action-specific constraints. Nested combinators inside properties are left
/// untouched; upstreams accept those.
fn flatten_top_level_combinators(schema: &mut Value) {
    let Some(output) = schema.as_object_mut() else {
        return;
    };

    let mut merged_properties = output
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut all_of_required = Vec::new();
    let mut saw_combinator = false;

    for keyword in ["oneOf", "anyOf", "allOf"] {
        let Some(branches) = output
            .remove(keyword)
            .and_then(|value| value.as_array().cloned())
        else {
            continue;
        };
        saw_combinator = true;
        for branch in branches {
            let Some(branch) = branch.as_object() else {
                continue;
            };
            if let Some(properties) = branch.get("properties").and_then(Value::as_object) {
                for (name, property) in properties {
                    merged_properties
                        .entry(name.clone())
                        .or_insert_with(|| property.clone());
                }
            }
            if keyword == "allOf"
                && let Some(required) = branch.get("required").and_then(Value::as_array)
            {
                for name in required.iter().filter_map(Value::as_str) {
                    if !all_of_required.iter().any(|existing| existing == name) {
                        all_of_required.push(name.to_string());
                    }
                }
            }
        }
    }

    if !saw_combinator {
        return;
    }

    output.insert("type".to_string(), Value::String("object".to_string()));
    output.insert("properties".to_string(), Value::Object(merged_properties));
    if !all_of_required.is_empty() {
        let required = output
            .entry("required".to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(required) = required {
            for name in all_of_required {
                if !required
                    .iter()
                    .any(|existing| existing.as_str() == Some(&name))
                {
                    required.push(Value::String(name));
                }
            }
        }
    }
}

/// Memoized wire toolsets: description capping and parameters
/// sanitization (combinator flattening, properties insertion)
/// otherwise rerun for every tool on every request iteration and
/// retry, over a toolset that does not change mid-session. Keyed
/// by tool names/descriptions/schemas plus the description cap
/// (the only configuration the build reads); any change rebuilds.
/// Hits clone the stored output, so callers own what they receive
/// and the bytes match an uncached build exactly.
static TOOLS_MEMO: crate::alphacode_provider_core::SchemaMemo<Vec<Value>> =
    crate::alphacode_provider_core::SchemaMemo::new(8, 4 * 1024 * 1024);

/// Build the OpenAI-format `tools` array for OpenRouter/direct
/// compatible providers.
pub fn build_tools(tools: &[crate::alphacode_message_types::ToolDefinition]) -> Vec<Value> {
    let mut fingerprint =
        crate::alphacode_provider_core::SchemaFingerprint::new("openrouter-build-tools-v1");
    fingerprint.write_usize(crate::alphacode_provider_core::tool_description_max_chars());
    fingerprint.write_tools(tools);
    TOOLS_MEMO.get_or_build(&fingerprint, || build_tools_uncached(tools))
}

fn build_tools_uncached(tools: &[crate::alphacode_message_types::ToolDefinition]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    // Prompt-visible. Capped to the provider's hard
                    // limit so a single over-long tool cannot 400
                    // the whole request on strict gateways.
                    "description": sanitize_tool_description(&t.description),
                    // Sanitized so bare `{"type":"object"}` MCP tool
                    // schemas do not 400 on strict endpoints
                    // (issue #446).
                    "parameters": sanitize_tool_parameters_schema(&t.input_schema),
                }
            })
        })
        .collect()
}

/// Build OpenAI-compatible chat `messages` for OpenRouter/direct compatible providers.
///
/// This stays in the OpenRouter leaf crate so provider-specific message normalization,
/// tool-call repair, and reasoning-content compatibility do not type-check inside
/// `alphacode-base` on every provider edit.
pub fn build_chat_messages(
    messages: &[Message],
    system: &str,
    allow_reasoning: bool,
    include_reasoning_content: bool,
    allow_image_input: bool,
) -> Vec<Value> {
    build_chat_messages_for_endpoint(
        messages,
        system,
        allow_reasoning,
        include_reasoning_content,
        allow_image_input,
        "",
    )
}

pub(crate) fn build_chat_messages_for_endpoint(
    messages: &[Message],
    system: &str,
    allow_reasoning: bool,
    include_reasoning_content: bool,
    allow_image_input: bool,
    api_base: &str,
) -> Vec<Value> {
    // History can survive a provider switch. Only Google's endpoint gets its extension.
    let gemini = api_base.trim_end_matches('/')
        == crate::alphacode_provider_metadata::GEMINI_OPENAI_COMPAT_PROFILE.api_base;
    // Build messages in OpenAI format
    // Tool calls can expand one source message into an assistant message plus
    // one or more tool outputs. Reserving a modest upper estimate avoids
    // repeated Vec growth on tool-heavy turns while staying small relative to
    // the serialized message bodies.
    let mut api_messages = Vec::with_capacity(messages.len().saturating_mul(2).saturating_add(1));

    // Add system message if provided
    if !system.is_empty() {
        api_messages.push(role_content_message(
            "system",
            Value::String(system.to_string()),
        ));
    }

    let content_from_parts = |parts: Vec<Value>| -> Option<Value> {
        if parts.is_empty() {
            return None;
        }
        if parts.len() == 1 {
            let part = &parts[0];
            let has_cache = part.get("cache_control").is_some();
            if !has_cache && let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                return Some(serde_json::json!(text));
            }
        }
        // Validate content parts: only allow types the Chat Completions API accepts.
        // Filter out any unexpected types to prevent 400 errors from strict providers.
        let valid_parts: Vec<Value> = parts
            .into_iter()
            .filter(|part| {
                match part.get("type").and_then(|v| v.as_str()) {
                    Some("text" | "image_url") => true,
                    Some("cache_control") => true,
                    _ => {
                        // Log and drop invalid content parts rather than sending them
                        // to the API where they'd cause a 400 deserialization error.
                        crate::alphacode_logging::warn(&format!(
                            "[openrouter] Dropped invalid content part type: {:?}",
                            part.get("type")
                        ));
                        false
                    }
                }
            })
            .collect();
        if valid_parts.is_empty() {
            return None;
        }
        if valid_parts.len() == 1 {
            let part = &valid_parts[0];
            let has_cache = part.get("cache_control").is_some();
            if !has_cache && let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                return Some(serde_json::json!(text));
            }
        }
        Some(Value::Array(valid_parts))
    };

    let mut tool_result_last_pos: HashMap<&str, usize> = HashMap::new();
    for (idx, msg) in messages.iter().enumerate() {
        if let Role::User = msg.role {
            for block in &msg.content {
                if let ContentBlock::ToolResult { tool_use_id, .. } = block {
                    tool_result_last_pos.insert(tool_use_id.as_str(), idx);
                }
            }
        }
    }

    let missing_output = format!("[Error] {}", TOOL_OUTPUT_MISSING_TEXT);
    let mut injected_missing = 0usize;
    let mut delayed_results = 0usize;
    let mut skipped_results = 0usize;
    let mut tool_calls_seen: HashSet<&str> = HashSet::new();
    let mut pending_tool_results: HashMap<&str, String> = HashMap::new();
    let mut used_tool_results: HashSet<&str> = HashSet::new();

    // Convert messages
    for (idx, msg) in messages.iter().enumerate() {
        match msg.role {
            Role::User => {
                let mut pending_user_parts: Vec<Value> = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Text {
                            text,
                            cache_control,
                        } => {
                            let mut part = serde_json::json!({
                                "type": "text",
                                "text": strip_nul_chars(text)
                            });
                            if let Some(cache_control) = cache_control {
                                part["cache_control"] =
                                    serde_json::to_value(cache_control).unwrap_or(Value::Null);
                            }
                            pending_user_parts.push(part);
                        }
                        ContentBlock::Image { media_type, data } => {
                            if allow_image_input {
                                pending_user_parts.push(serde_json::json!({
                                    "type": "image_url",
                                    "image_url": {
                                        "url": format!("data:{};base64,{}", media_type, data)
                                    }
                                }));
                            } else {
                                pending_user_parts.push(serde_json::json!({
                                    "type": "text",
                                    "text": format!(
                                        "[Image omitted: this provider/model does not support image input; media_type={}]",
                                        media_type
                                    )
                                }));
                            }
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            if let Some(content) =
                                content_from_parts(std::mem::take(&mut pending_user_parts))
                            {
                                api_messages.push(role_content_message("user", content));
                            }

                            if used_tool_results.contains(tool_use_id.as_str()) {
                                skipped_results += 1;
                                continue;
                            }
                            let output = if is_error == &Some(true) {
                                format!("[Error] {}", content)
                            } else {
                                content.clone()
                            };
                            if tool_calls_seen.contains(tool_use_id.as_str()) {
                                api_messages.push(tool_output_message(
                                    sanitize_tool_id(tool_use_id),
                                    output,
                                ));
                                used_tool_results.insert(tool_use_id.as_str());
                            } else if pending_tool_results.contains_key(tool_use_id.as_str()) {
                                skipped_results += 1;
                            } else {
                                pending_tool_results.insert(tool_use_id.as_str(), output);
                                delayed_results += 1;
                            }
                        }
                        _ => {}
                    }
                }

                if let Some(content) = content_from_parts(std::mem::take(&mut pending_user_parts)) {
                    api_messages.push(role_content_message("user", content));
                }
            }
            Role::Assistant => {
                let mut text_content = String::new();
                let mut reasoning_content = String::new();
                let mut tool_calls = Vec::new();
                let mut post_tool_outputs: Vec<(&str, String)> = Vec::new();
                let mut missing_tool_outputs: Vec<&str> = Vec::new();

                for block in &msg.content {
                    match block {
                        ContentBlock::Text { text, .. } => {
                            text_content.push_str(text);
                        }
                        ContentBlock::Reasoning { text } => {
                            reasoning_content.push_str(text);
                        }
                        ContentBlock::ToolUse {
                            id,
                            name,
                            input,
                            thought_signature,
                        } => {
                            let args = if input.is_object() {
                                let mut input = input.clone();
                                crate::alphacode_provider_core::sanitize_wire_value(&mut input);
                                serde_json::to_string(&input).unwrap_or_default()
                            } else {
                                "{}".to_string()
                            };
                            let mut call = serde_json::json!({
                                "id": sanitize_tool_id(id),
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": args
                                }
                            });
                            if gemini
                                && let Some(signature) = thought_signature
                                && !signature.is_empty()
                                && !signature
                                    .chars()
                                    .any(crate::alphacode_provider_core::is_wire_control_char)
                            {
                                call["extra_content"] = serde_json::json!({
                                    "google": { "thought_signature": signature }
                                });
                            }
                            tool_calls.push(call);
                            tool_calls_seen.insert(id.as_str());
                            if let Some(output) = pending_tool_results.remove(id.as_str()) {
                                post_tool_outputs.push((id.as_str(), output));
                                used_tool_results.insert(id.as_str());
                            } else {
                                let has_future_output = tool_result_last_pos
                                    .get(id.as_str())
                                    .map(|pos| *pos > idx)
                                    .unwrap_or(false);
                                if !has_future_output {
                                    missing_tool_outputs.push(id.as_str());
                                    used_tool_results.insert(id.as_str());
                                }
                            }
                        }
                        _ => {}
                    }
                }

                let mut assistant_msg = serde_json::json!({
                    "role": "assistant",
                });

                let has_text_content = !text_content.is_empty();
                assistant_msg["content"] = Value::String(text_content);

                let has_tool_calls = !tool_calls.is_empty();
                if has_tool_calls && let Some(object) = assistant_msg.as_object_mut() {
                    object.insert("tool_calls".to_string(), Value::Array(tool_calls));
                }

                let has_reasoning_content = !reasoning_content.is_empty();
                if allow_reasoning
                    && (include_reasoning_content || has_reasoning_content)
                    && (has_reasoning_content || has_tool_calls)
                {
                    let reasoning_payload = if has_reasoning_content {
                        reasoning_content
                    } else {
                        " ".to_string()
                    };
                    assistant_msg["reasoning_content"] = Value::String(reasoning_payload);
                }

                // OpenAI-compatible providers require every assistant
                // message to carry `content` or `tool_calls`. An
                // interrupted turn can persist only a reasoning block; if
                // the provider does not accept a standalone
                // `reasoning_content` field (so it was not set above), this
                // would serialize to a bare `{"role":"assistant"}` and make
                // providers like DeepSeek reject the entire request with
                // 400 "Invalid assistant message: content or tool_calls
                // must be set", permanently wedging the session (issue
                // #321). Guarantee validity: when there is no text/tool
                // payload, only keep the turn if a provider-accepted
                // `reasoning_content` field is present, and in that case add
                // an explicit empty `content` so strict validators still
                // accept it. Otherwise drop the empty interrupted-thinking
                // artifact entirely (no tool outputs are possible without
                // tool calls).
                let keep_assistant_message = if has_text_content || has_tool_calls {
                    true
                } else if assistant_msg.get("reasoning_content").is_some() {
                    assistant_msg["content"] = serde_json::json!("");
                    true
                } else {
                    false
                };

                if keep_assistant_message {
                    api_messages.push(assistant_msg);

                    for (tool_call_id, output) in post_tool_outputs {
                        api_messages
                            .push(tool_output_message(sanitize_tool_id(tool_call_id), output));
                    }

                    if !missing_tool_outputs.is_empty() {
                        injected_missing += missing_tool_outputs.len();
                        for missing_id in missing_tool_outputs {
                            api_messages.push(tool_output_message(
                                sanitize_tool_id(missing_id),
                                missing_output.clone(),
                            ));
                        }
                    }
                }
            }
            // Unknown role from a newer build: no wire equivalent, skip it.
            Role::Unknown => {}
        }
    }

    if delayed_results > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Delayed {} tool output(s) to preserve call ordering",
            delayed_results
        ));
    }

    if !pending_tool_results.is_empty() {
        skipped_results += pending_tool_results.len();
    }

    if injected_missing > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Injected {} synthetic tool output(s) to prevent API error",
            injected_missing
        ));
    }
    if skipped_results > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Filtered {} orphaned tool result(s) to prevent API error",
            skipped_results
        ));
    }

    // Safety pass: ensure tool-call messages include reasoning_content (when allowed)
    // and that every tool call has a matching tool output after it.
    let mut outputs_after: HashSet<String> = HashSet::new();
    let mut missing_by_index: Vec<Vec<String>> = vec![Vec::new(); api_messages.len()];

    for (idx, msg) in api_messages.iter().enumerate().rev() {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role == "tool" {
            if let Some(id) = msg.get("tool_call_id").and_then(|v| v.as_str()) {
                outputs_after.insert(id.to_string());
            }
            continue;
        }

        if role == "assistant"
            && let Some(tool_calls) = msg.get("tool_calls").and_then(|v| v.as_array())
        {
            for call in tool_calls {
                if let Some(id) = call.get("id").and_then(|v| v.as_str())
                    && !outputs_after.contains(id)
                {
                    outputs_after.insert(id.to_string());
                    missing_by_index[idx].push(id.to_string());
                }
            }
        }
    }

    let mut normalized = Vec::with_capacity(api_messages.len());
    let mut extra_outputs = 0usize;
    let mut missing_reasoning = 0usize;

    for (idx, mut msg) in api_messages.into_iter().enumerate() {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role == "assistant"
            && allow_reasoning
            && msg.get("tool_calls").and_then(|v| v.as_array()).is_some()
        {
            let needs_reasoning = match msg.get("reasoning_content") {
                Some(value) => value.as_str().map(|s| s.trim().is_empty()).unwrap_or(true),
                None => true,
            };
            if needs_reasoning {
                msg["reasoning_content"] = serde_json::json!(" ");
                missing_reasoning += 1;
            }
        }

        normalized.push(msg);

        if let Some(missing) = missing_by_index.get(idx) {
            for id in missing {
                extra_outputs += 1;
                normalized.push(tool_output_message(id.clone(), missing_output.clone()));
            }
        }
    }

    api_messages = normalized;

    if missing_reasoning > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Filled reasoning_content on {} tool-call message(s)",
            missing_reasoning
        ));
    }
    if extra_outputs > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Safety-injected {} missing tool output(s) at request build",
            extra_outputs
        ));
    }

    // Final safety pass: ensure every tool_call_id has at least one tool response after it.
    let mut tool_output_positions: HashMap<String, usize> = HashMap::new();
    for (idx, msg) in api_messages.iter().enumerate() {
        if msg.get("role").and_then(|v| v.as_str()) == Some("tool")
            && let Some(id) = msg.get("tool_call_id").and_then(|v| v.as_str())
        {
            tool_output_positions.entry(id.to_string()).or_insert(idx);
        }
    }

    let mut missing_after: HashSet<String> = HashSet::new();
    for (idx, msg) in api_messages.iter().enumerate() {
        if msg.get("role").and_then(|v| v.as_str()) != Some("assistant") {
            continue;
        }
        if let Some(tool_calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
            for call in tool_calls {
                if let Some(id) = call.get("id").and_then(|v| v.as_str()) {
                    let has_after = tool_output_positions
                        .get(id)
                        .map(|pos| *pos > idx)
                        .unwrap_or(false);
                    if !has_after {
                        missing_after.insert(id.to_string());
                    }
                }
            }
        }
    }

    if !missing_after.is_empty() {
        for id in missing_after.iter() {
            api_messages.push(tool_output_message(id.clone(), missing_output.clone()));
        }
        crate::alphacode_logging::info(&format!(
            "[openrouter] Appended {} tool output(s) to satisfy call ordering",
            missing_after.len()
        ));
    }

    // Final pass: ensure tool outputs immediately follow assistant tool calls.
    // Outputs are moved out of their slots by index: building a map of
    // cloned outputs and then cloning them again into the reordered
    // list copied every tool result (often the largest bodies in the
    // request) twice more per request.
    let mut tool_output_index: HashMap<String, usize> = HashMap::new();
    for (idx, msg) in api_messages.iter().enumerate() {
        if msg.get("role").and_then(|v| v.as_str()) == Some("tool")
            && let Some(id) = msg.get("tool_call_id").and_then(|v| v.as_str())
        {
            let is_missing = msg
                .get("content")
                .and_then(|v| v.as_str())
                .map(|v| v == missing_output)
                .unwrap_or(false);
            match tool_output_index.get(id) {
                Some(&existing_idx) => {
                    let existing_missing = api_messages[existing_idx]
                        .get("content")
                        .and_then(|v| v.as_str())
                        .map(|v| v == missing_output)
                        .unwrap_or(false);
                    if existing_missing && !is_missing {
                        tool_output_index.insert(id.to_string(), idx);
                    }
                }
                None => {
                    tool_output_index.insert(id.to_string(), idx);
                }
            }
        }
    }

    let mut slots: Vec<Option<Value>> = api_messages.into_iter().map(Some).collect();
    let mut reordered: Vec<Value> = Vec::with_capacity(slots.len());
    // Where each emitted output landed, so a duplicated tool-call id
    // (which the old clone-based pass answered by cloning the same
    // output again) still can be, without cloning in the common case.
    let mut emitted_output_index: HashMap<String, usize> = HashMap::new();
    let mut injected_ordered = 0usize;
    let mut dropped_orphans = 0usize;

    for idx in 0..slots.len() {
        let (is_assistant, is_tool, tool_call_ids) = match slots[idx].as_ref() {
            // Already moved next to its call above; the old pass counted
            // the in-place copy as a dropped orphan, and so does this.
            None => {
                dropped_orphans += 1;
                continue;
            }
            Some(msg) => {
                let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
                // Clone only the call ids, not the whole tool_calls tree.
                let tool_call_ids = if role == "assistant" {
                    msg.get("tool_calls")
                        .and_then(|v| v.as_array())
                        .map(|calls| {
                            calls
                                .iter()
                                .filter_map(|call| {
                                    call.get("id").and_then(|v| v.as_str()).map(str::to_string)
                                })
                                .collect::<Vec<String>>()
                        })
                } else {
                    None
                };
                (role == "assistant", role == "tool", tool_call_ids)
            }
        };
        if is_assistant && let Some(tool_call_ids) = tool_call_ids {
            if let Some(msg) = slots[idx].take() {
                reordered.push(msg);
            }
            for id in tool_call_ids {
                if let Some(&output_idx) = tool_output_index.get(&id)
                    && let Some(tool_msg) = slots[output_idx].take()
                {
                    emitted_output_index.insert(id, reordered.len());
                    reordered.push(tool_msg);
                } else if let Some(&emitted_idx) = emitted_output_index.get(&id) {
                    // Duplicated call id: clone the already-emitted
                    // output, matching the old pass exactly.
                    let duplicate = reordered[emitted_idx].clone();
                    reordered.push(duplicate);
                } else {
                    injected_ordered += 1;
                    reordered.push(tool_output_message(id, missing_output.clone()));
                }
            }
            continue;
        }
        if is_tool {
            // Every tool output is emitted next to its call above (or
            // was a duplicate/orphan); the in-place copy is dropped.
            dropped_orphans += 1;
            continue;
        }
        if let Some(msg) = slots[idx].take() {
            reordered.push(msg);
        }
    }

    api_messages = reordered;

    if injected_ordered > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Inserted {} tool output(s) to enforce call ordering",
            injected_ordered
        ));
    }
    if dropped_orphans > 0 {
        crate::alphacode_logging::info(&format!(
            "[openrouter] Dropped {} orphaned tool output(s) during re-ordering",
            dropped_orphans
        ));
    }

    // Single conversion funnel: system, assistant, reasoning, tool-result,
    // and tool-argument text are all sanitized here, not per-branch.
    crate::alphacode_provider_core::sanitize_wire_values(&mut api_messages);
    api_messages
}

#[cfg(test)]
mod sanitize_schema_tests {
    use super::{build_chat_messages, build_tools, sanitize_tool_parameters_schema};
    use crate::alphacode_message_types::ToolDefinition;
    use crate::alphacode_message_types::{ContentBlock, Message, Role};
    use serde_json::json;

    #[test]
    fn build_tools_memoized_output_is_byte_identical_and_change_misses() {
        let tools = vec![ToolDefinition {
            name: "memo_probe_openrouter".to_string(),
            description: "probe".to_string(),
            input_schema: json!({"type": "object"}),
        }];
        let first = serde_json::to_string(&build_tools(&tools)).unwrap();
        // Bare object schema gained its properties object.
        assert!(first.contains("\"properties\":{}"), "{first}");
        for _ in 0..10 {
            assert_eq!(serde_json::to_string(&build_tools(&tools)).unwrap(), first);
        }
        let mut mutated = build_tools(&tools);
        mutated[0]["function"]["name"] = json!("scribbled");
        assert_eq!(serde_json::to_string(&build_tools(&tools)).unwrap(), first);
        let mut changed = tools.clone();
        changed[0].input_schema =
            json!({"type": "object", "properties": {"path": {"type": "string"}}});
        assert_ne!(
            serde_json::to_string(&build_tools(&changed)).unwrap(),
            first
        );
    }

    fn assistant_tool_use(id: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: "read".to_string(),
                input: json!({"path": "x"}),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn gemini_replays_only_original_signatures_across_parallel_and_sequential_calls() {
        let signed = |id: &str, signature: &str| {
            let mut message = assistant_tool_use(id);
            if let ContentBlock::ToolUse {
                thought_signature, ..
            } = &mut message.content[0]
            {
                *thought_signature = Some(signature.into());
            }
            message
        };
        let mut parallel = signed("a", "A+/=");
        parallel.content.extend(assistant_tool_use("b").content);
        let history = [
            Message::user("go"),
            parallel,
            Message::tool_result("b", "second", false),
            Message::tool_result("a", "first", false),
            signed("c", "C=="),
            Message::tool_result("c", "third", false),
        ];
        let build =
            |base| super::build_chat_messages_for_endpoint(&history, "", false, false, false, base);
        let gemini = build("https://generativelanguage.googleapis.com/v1beta/openai/");
        let function = json!({"name":"read","arguments":r#"{"path":"x"}"#});
        assert_eq!(
            json!(gemini),
            json!([
                {"role":"user","content":"go"},
                {"role":"assistant","content":"","tool_calls":[
                    {"id":"a","type":"function","function":function,
                     "extra_content":{"google":{"thought_signature":"A+/="}}},
                    {"id":"b","type":"function","function":function}
                ]},
                {"role":"tool","tool_call_id":"a","content":"first"},
                {"role":"tool","tool_call_id":"b","content":"second"},
                {"role":"assistant","content":"","tool_calls":[
                    {"id":"c","type":"function","function":function,
                     "extra_content":{"google":{"thought_signature":"C=="}}}
                ]},
                {"role":"tool","tool_call_id":"c","content":"third"}
            ])
        );
        let other = build("https://example.org/v1");
        assert_eq!(
            other,
            build_chat_messages(&history, "", false, false, false)
        );
        assert!(!json!(other).to_string().contains("extra_content"));
    }

    /// Golden shape for the reorder pass: a tool output that arrives
    /// after an intervening assistant message is moved directly behind
    /// its call, a duplicated call id re-emits the same output, and a
    /// call with no output anywhere gets the missing-output placeholder.
    #[test]
    fn reorder_moves_outputs_behind_calls_and_handles_duplicates() {
        let messages = vec![
            Message::user("go"),
            assistant_tool_use("call-1"),
            Message::assistant_text("working"),
            Message::tool_result("call-1", "output-one", false),
            assistant_tool_use("call-1"),
            assistant_tool_use("call-missing"),
        ];
        let built = build_chat_messages(&messages, "sys", false, false, true);
        let shape: Vec<(&str, Option<&str>)> = built
            .iter()
            .map(|msg| {
                (
                    msg.get("role").and_then(|v| v.as_str()).unwrap_or(""),
                    msg.get("content").and_then(|v| v.as_str()),
                )
            })
            .collect();
        assert_eq!(shape[0], ("system", Some("sys")));
        assert_eq!(shape[1], ("user", Some("go")));
        assert_eq!(shape[2].0, "assistant");
        assert_eq!(shape[3], ("tool", Some("output-one")));
        assert_eq!(shape[4], ("assistant", Some("working")));
        assert_eq!(shape[5].0, "assistant");
        assert_eq!(shape[6], ("tool", Some("output-one")));
        assert_eq!(shape[7].0, "assistant");
        assert_eq!(shape[8].0, "tool");
        assert!(
            shape[8]
                .1
                .is_some_and(|content| content.starts_with("[Error]")),
            "missing output placeholder expected, got {:?}",
            shape[8]
        );
        assert_eq!(built.len(), 9);
    }

    #[test]
    fn top_level_any_of_is_flattened_for_anthropic_family_upstreams() {
        // The swarm-tool shape from issue #495: top-level anyOf action
        // branches make Anthropic/Vertex/Bedrock upstreams reject the whole
        // request with HTTP 400, bricking fresh OpenRouter logins.
        let schema = json!({
            "type": "object",
            "properties": {
                "action": {"type": "string"},
            },
            "required": ["action"],
            "anyOf": [
                {
                    "type": "object",
                    "required": ["action", "label"],
                    "properties": {
                        "action": {"type": "string", "enum": ["spawn"]},
                        "label": {"type": "string"}
                    }
                },
                {
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": {"type": "string", "enum": ["list"]}
                    }
                }
            ]
        });

        let sanitized = sanitize_tool_parameters_schema(&schema);

        for keyword in ["oneOf", "anyOf", "allOf"] {
            assert!(
                sanitized.get(keyword).is_none(),
                "top-level {keyword} must be flattened away: {sanitized}"
            );
        }
        // Branch-only properties merge in as optional fields.
        assert!(sanitized["properties"]["label"].is_object());
        // Pre-existing top-level shape is preserved.
        assert_eq!(sanitized["type"], "object");
        assert_eq!(sanitized["required"], json!(["action"]));
        // anyOf branch `required` must NOT be promoted (branches are
        // alternatives, not conjunctions).
        assert!(
            !sanitized["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "label"),
            "anyOf branch required must not become unconditional: {sanitized}"
        );
    }

    #[test]
    fn top_level_all_of_promotes_required_fields() {
        let schema = json!({
            "type": "object",
            "properties": {"a": {"type": "string"}},
            "allOf": [
                {
                    "type": "object",
                    "required": ["b"],
                    "properties": {"b": {"type": "string"}}
                }
            ]
        });

        let sanitized = sanitize_tool_parameters_schema(&schema);

        assert!(sanitized.get("allOf").is_none());
        assert!(sanitized["properties"]["b"].is_object());
        assert!(
            sanitized["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "b"),
            "allOf required applies unconditionally and must be promoted: {sanitized}"
        );
    }

    #[test]
    fn bare_object_schema_gains_empty_properties() {
        // The no-argument MCP tool shape from issue #446.
        let sanitized = sanitize_tool_parameters_schema(&json!({"type": "object"}));
        assert_eq!(sanitized, json!({"type": "object", "properties": {}}));
    }

    #[test]
    fn empty_and_non_object_schemas_become_empty_object_schema() {
        let expected = json!({"type": "object", "properties": {}});
        assert_eq!(sanitize_tool_parameters_schema(&json!({})), expected);
        assert_eq!(sanitize_tool_parameters_schema(&json!(null)), expected);
    }

    #[test]
    fn existing_properties_and_unrelated_fields_are_preserved() {
        let schema = json!({
            "type": "object",
            "properties": {"path": {"type": "string", "description": "a path"}},
            "required": ["path"],
            "additionalProperties": false
        });
        assert_eq!(sanitize_tool_parameters_schema(&schema), schema);
    }

    #[test]
    fn nested_object_schemas_are_sanitized_recursively() {
        let schema = json!({
            "type": "object",
            "properties": {
                "config": {"type": "object"},
                "items": {"type": "array", "items": {"type": "object"}},
                "choice": {"anyOf": [{"type": "object"}, {"type": "string"}]}
            }
        });
        let sanitized = sanitize_tool_parameters_schema(&schema);
        assert_eq!(
            sanitized["properties"]["config"],
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(
            sanitized["properties"]["items"]["items"],
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(
            sanitized["properties"]["choice"]["anyOf"][0],
            json!({"type": "object", "properties": {}})
        );
        assert_eq!(
            sanitized["properties"]["choice"]["anyOf"][1],
            json!({"type": "string"})
        );
    }

    #[test]
    fn type_arrays_including_object_are_sanitized() {
        let sanitized = sanitize_tool_parameters_schema(&json!({"type": ["object", "null"]}));
        assert_eq!(sanitized["properties"], json!({}));
    }
}

#[cfg(test)]
mod wire_sanitize_tests {
    use super::*;

    fn dirty_history() -> Vec<Message> {
        vec![
            Message {
                role: Role::User,
                content: vec![ContentBlock::Text {
                    text: "user\0text\u{1}".to_string(),
                    cache_control: None,
                }],
                timestamp: None,
                tool_duration_ms: None,
            },
            Message {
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
            Message {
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
    fn chat_messages_strip_controls_including_system_and_tool_args() {
        // Generic OpenAI-compatible funnel regression: NUL/C0 in system,
        // user, assistant, tool-result, and tool-argument text must be
        // stripped before serialization; normal text/unicode untouched.
        let mut history = dirty_history();
        history.push(Message::user("clean héllo → ✓\ttab\nline"));
        let built = build_chat_messages(&history, "sys\0tem", true, true, false);
        let serialized = serde_json::to_string(&built).unwrap();
        assert_no_wire_controls(&serialized);
        assert!(serialized.contains("system"), "{serialized}");
        assert!(serialized.contains("usertext"), "{serialized}");
        assert!(serialized.contains("tooloutput"), "{serialized}");
        assert!(serialized.contains("héllo → ✓"), "{serialized}");
    }
}
