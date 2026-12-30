use crate::alphacode_message_types::{ContentBlock, Message, Role, ToolCall, ToolDefinition};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const DEFAULT_MODEL: &str = "gemini-2.5-pro";
pub const AVAILABLE_MODELS: &[&str] = &[
    "gemini-3.1-pro-preview",
    "gemini-3-pro-preview",
    "gemini-3-flash-preview",
    "gemini-2.5-pro",
    "gemini-2.5-flash",
    "gemini-2.0-flash",
    "gemini-1.5-pro",
    "gemini-1.5-flash",
];
pub const FALLBACK_MODELS: &[&str] = &[
    "gemini-3.1-pro-preview",
    "gemini-3-pro-preview",
    "gemini-2.5-pro",
    "gemini-3-flash-preview",
    "gemini-2.5-flash",
    "gemini-2.0-flash",
];
pub const CODE_ASSIST_ENDPOINT: &str = "https://cloudcode-pa.googleapis.com";
pub const CODE_ASSIST_API_VERSION: &str = "v1internal";
/// Official Gemini Developer API (Google AI Studio) endpoint. Used when an API
/// key is configured instead of OAuth Code Assist credentials.
pub const GEMINI_API_ENDPOINT: &str = "https://generativelanguage.googleapis.com";
pub const GEMINI_API_VERSION: &str = "v1beta";
pub const USER_TIER_FREE: &str = "free-tier";
pub const USER_TIER_LEGACY: &str = "legacy-tier";

#[derive(Debug, Clone)]
pub struct GeminiRuntimeState {
    pub project_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientMetadata {
    pub ide_type: &'static str,
    pub platform: &'static str,
    pub plugin_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duet_project: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadCodeAssistRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloudaicompanion_project: Option<String>,
    pub metadata: ClientMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<&'static str>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadCodeAssistResponse {
    #[serde(default)]
    pub current_tier: Option<GeminiUserTier>,
    #[serde(default)]
    pub allowed_tiers: Option<Vec<GeminiUserTier>>,
    #[serde(default)]
    pub ineligible_tiers: Option<Vec<IneligibleTier>>,
    #[serde(default)]
    pub cloudaicompanion_project: Option<String>,
    #[serde(default)]
    pub paid_tier: Option<GeminiUserTier>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiUserTier {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IneligibleTier {
    #[serde(default)]
    pub reason_code: Option<String>,
    #[serde(default)]
    pub reason_message: Option<String>,
    #[serde(default)]
    pub validation_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardUserRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloudaicompanion_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ClientMetadata>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LongRunningOperationResponse {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub done: Option<bool>,
    #[serde(default)]
    pub response: Option<OnboardUserResponse>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardUserResponse {
    #[serde(default)]
    pub cloudaicompanion_project: Option<ProjectRef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectRef {
    #[serde(default)]
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CodeAssistGenerateRequest {
    pub model: String,
    pub project: String,
    pub user_prompt_id: String,
    pub request: VertexGenerateContentRequest,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VertexGenerateContentRequest {
    pub contents: Vec<GeminiContent>,
    #[serde(rename = "systemInstruction", skip_serializing_if = "Option::is_none")]
    pub system_instruction: Option<GeminiContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<GeminiTool>>,
    #[serde(rename = "toolConfig", skip_serializing_if = "Option::is_none")]
    pub tool_config: Option<GeminiToolConfig>,
    #[serde(rename = "session_id", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiContent {
    // Requests always set `role` (see `build_contents`), but `generateContent`
    // responses occasionally omit it on a candidate's `content` (observed on
    // Antigravity/Cloud Code Gemini-3 turns). The response-side value is never
    // read, so default it rather than failing the whole decode with
    // "missing field `role`".
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub parts: Vec<GeminiPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GeminiPart {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_data: Option<InlineData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_call: Option<GeminiFunctionCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function_response: Option<GeminiFunctionResponse>,
    /// Gemini 3 thought signature for this part. Must be replayed verbatim on
    /// the `functionCall` part in later turns or the Cloud Code backend rejects
    /// the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineData {
    pub mime_type: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiFunctionCall {
    pub name: String,
    #[serde(default)]
    pub args: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiFunctionResponse {
    pub name: String,
    pub response: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

pub fn build_system_instruction(system: &str) -> Option<GeminiContent> {
    let trimmed = system.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(GeminiContent {
            role: "user".to_string(),
            parts: vec![GeminiPart {
                text: Some(
                    crate::alphacode_provider_core::sanitize_wire_text(trimmed).into_owned(),
                ),
                ..Default::default()
            }],
        })
    }
}

/// Prevention guidance appended to the Gemini system prompt when tools are
/// advertised. Gemini-3 "thinking" models intermittently emit Python-style
/// pseudo-code (e.g. `print(default_api.read(...))`) instead of a clean
/// `functionCall`, which the backend rejects with `MALFORMED_FUNCTION_CALL` and
/// empty content. Explicitly forbidding code/namespaces measurably reduces that
/// failure mode at no latency cost (see the Gemini function-calling guidance and
/// field reports of this exact behavior).
const GEMINI_FUNCTION_CALL_GUARD: &str = "\n\n## Function calling\n\
     - When you call a tool, emit a native function call, not code. Never write \
     Python (or any language) that calls the tool, and never wrap a call in \
     print(...) or a code block.\n\
     - Use the function name exactly as defined. Do not prepend `default_api.` \
     or any other namespace to the function name.";

/// Build the Gemini `system_instruction`, appending [`GEMINI_FUNCTION_CALL_GUARD`]
/// when tools are advertised so the model is steered away from the
/// `MALFORMED_FUNCTION_CALL` pseudo-code failure mode.
pub fn build_system_instruction_with_tool_guard(
    system: &str,
    has_tools: bool,
) -> Option<GeminiContent> {
    if !has_tools {
        return build_system_instruction(system);
    }
    let mut combined = system.trim().to_string();
    combined.push_str(GEMINI_FUNCTION_CALL_GUARD);
    build_system_instruction(&combined)
}

pub fn build_contents(messages: &[Message]) -> Vec<GeminiContent> {
    build_contents_with_signature_policy(messages, SignaturePolicy::ReplayCarriedForward)
}

/// How [`build_contents_with_signature_policy`] handles Gemini-3 function-call
/// `thoughtSignature` replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignaturePolicy {
    /// Normal path: replay each call's own signature, carrying the most recent
    /// real signature forward onto calls that lack one.
    ReplayCarriedForward,
    /// Recovery path for a `missing a thought_signature` 400. The backend has
    /// told us it will not accept this history's function-call parts, so
    /// downgrade every tool call and tool result to plain text. This loses the
    /// structured form but keeps the conversation's *content*, turning a hard
    /// dead-end into a turn that completes.
    DowngradeToolCallsToText,
}

/// Whether a provider error body is the Cloud Code / Antigravity backend
/// rejecting a turn because its function calls lack a usable thought signature.
pub fn is_missing_thought_signature_error(message: &str) -> bool {
    let lowered = message.to_ascii_lowercase();
    lowered.contains("thought_signature") || lowered.contains("thoughtsignature")
}

pub fn build_contents_with_signature_policy(
    messages: &[Message],
    policy: SignaturePolicy,
) -> Vec<GeminiContent> {
    // Gemini-3 attaches an opaque `thoughtSignature` to function-call parts, and
    // the Cloud Code / Antigravity backend rejects an assistant turn whose
    // function calls are ALL unsigned with `Function call is missing a
    // thought_signature in functionCall parts` (HTTP 400, issue #339). This
    // happens because:
    //   * a parallel multi-call turn only signs its FIRST call (siblings persist
    //     unsigned), and
    //   * locally synthesized tool calls (batch sub-calls, manual tool use,
    //     auto-poke continuations, recovery) and pre-signature/imported sessions
    //     carry no signature at all.
    //
    // Live-verified backend rule: a turn is accepted as long as *at least one*
    // of its function calls carries a (valid) signature; a fully-unsigned turn
    // 400s. All calls in a session share the same opaque reasoning channel and
    // the backend accepts a previously-emitted signature replayed on later
    // calls, so we carry the most recent real signature forward across the whole
    // conversation onto any function call that lacks one. This keeps multi-call
    // turns and synthesized/imported histories replayable instead of hard-failing.
    let mut last_signature: Option<String> = None;
    let mut contents: Vec<GeminiContent> = messages
        .iter()
        .filter_map(|message| {
            let role = match message.role {
                Role::User => "user",
                Role::Assistant => "model",
                // Unknown role from a newer build: no wire equivalent, skip it.
                Role::Unknown => return None,
            };
            let mut parts = Vec::new();
            for block in &message.content {
                match block {
                    ContentBlock::Text { text, .. } => {
                        parts.push(GeminiPart {
                            text: Some(text.clone()),
                            ..Default::default()
                        });
                    }
                    ContentBlock::Reasoning { .. }
                    | ContentBlock::ReasoningTrace { .. }
                    | ContentBlock::AnthropicThinking { .. }
                    | ContentBlock::OpenAIReasoning { .. } => {}
                    ContentBlock::ToolUse {
                        id,
                        name,
                        input,
                        thought_signature,
                    } => {
                        if policy == SignaturePolicy::DowngradeToolCallsToText {
                            // The backend rejected this history's function-call
                            // parts. Preserve the call as readable text so the
                            // model keeps its context instead of 400ing forever.
                            parts.push(GeminiPart {
                                text: Some(format!(
                                    "[previous tool call] {name}({})",
                                    ToolCall::input_as_object(input)
                                )),
                                ..Default::default()
                            });
                            continue;
                        }
                        let own_signature = thought_signature
                            .as_ref()
                            .filter(|sig| !sig.is_empty())
                            .cloned();
                        if own_signature.is_some() {
                            last_signature = own_signature.clone();
                        }
                        let signature = own_signature.or_else(|| last_signature.clone());
                        parts.push(GeminiPart {
                            function_call: Some(GeminiFunctionCall {
                                name: name.clone(),
                                args: ToolCall::input_as_object(input),
                                id: Some(id.clone()),
                            }),
                            thought_signature: signature,
                            ..Default::default()
                        });
                    }
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => {
                        if policy == SignaturePolicy::DowngradeToolCallsToText {
                            // A `functionResponse` with no matching signed
                            // `functionCall` is also rejected, so downgrade it too.
                            let label = if is_error.unwrap_or(false) {
                                "previous tool error"
                            } else {
                                "previous tool result"
                            };
                            parts.push(GeminiPart {
                                text: Some(format!(
                                    "[{label}] {}: {content}",
                                    tool_name_from_tool_result(tool_use_id, messages)
                                )),
                                ..Default::default()
                            });
                            continue;
                        }
                        parts.push(GeminiPart {
                            function_response: Some(GeminiFunctionResponse {
                                name: tool_name_from_tool_result(tool_use_id, messages),
                                response: if is_error.unwrap_or(false) {
                                    json!({ "error": content })
                                } else {
                                    json!({ "content": content })
                                },
                                id: Some(tool_use_id.clone()),
                            }),
                            ..Default::default()
                        });
                    }
                    ContentBlock::Image { media_type, data } => {
                        parts.push(GeminiPart {
                            inline_data: Some(InlineData {
                                mime_type: media_type.clone(),
                                data: data.clone(),
                            }),
                            ..Default::default()
                        });
                    }
                    ContentBlock::OpenAICompaction { .. } => {}
                    ContentBlock::Unknown => {}
                }
            }
            if parts.is_empty() {
                None
            } else {
                Some(GeminiContent {
                    role: role.to_string(),
                    parts,
                })
            }
        })
        .collect();
    // Single conversion funnel (also covers Antigravity, which reuses
    // this builder): strip NUL/C0 from text, function-call args, and
    // function responses. Thought signatures stay byte-exact.
    for content in &mut contents {
        for part in &mut content.parts {
            if let Some(text) = &mut part.text {
                crate::alphacode_provider_core::sanitize_wire_string(text);
            }
            if let Some(call) = &mut part.function_call {
                crate::alphacode_provider_core::sanitize_wire_value(&mut call.args);
            }
            if let Some(response) = &mut part.function_response {
                crate::alphacode_provider_core::sanitize_wire_value(&mut response.response);
            }
        }
    }
    contents
}

fn tool_name_from_tool_result(tool_use_id: &str, messages: &[Message]) -> String {
    for message in messages.iter().rev() {
        for block in &message.content {
            if let ContentBlock::ToolUse { id, name, .. } = block
                && id == tool_use_id
            {
                return name.clone();
            }
        }
    }
    "tool".to_string()
}

/// Memoized wire toolsets: the keyword-subset conversion, description
/// sanitization, and wire sanitization below otherwise rerun for
/// every tool on every request iteration and retry, over a toolset
/// that does not change mid-session. Keyed by tool
/// names/descriptions/schemas plus the description cap (the only
/// configuration the build reads); any change rebuilds. Hits clone
/// the stored output, so callers that rewrite declarations for a
/// specific backend (Antigravity) own what they receive, and the
/// bytes match an uncached build exactly.
static TOOLS_MEMO: crate::alphacode_provider_core::SchemaMemo<Vec<GeminiTool>> =
    crate::alphacode_provider_core::SchemaMemo::new(8, 4 * 1024 * 1024);

pub fn build_tools(tools: &[ToolDefinition]) -> Option<Vec<GeminiTool>> {
    if tools.is_empty() {
        return None;
    }
    let mut fingerprint =
        crate::alphacode_provider_core::SchemaFingerprint::new("gemini-build-tools-v1");
    fingerprint.write_usize(crate::alphacode_provider_core::tool_description_max_chars());
    fingerprint.write_tools(tools);
    Some(TOOLS_MEMO.get_or_build(&fingerprint, || build_tools_uncached(tools)))
}

fn build_tools_uncached(tools: &[ToolDefinition]) -> Vec<GeminiTool> {
    vec![GeminiTool {
        function_declarations: tools
            .iter()
            .map(|tool| GeminiFunctionDeclaration {
                name: tool.name.clone(),
                // Prompt-visible. Approximate token cost for this field:
                // tool.description_token_estimate(). Capped via the shared
                // helper (N-7), and schema descriptions are normalized the
                // same way after the Gemini keyword-subset conversion.
                description: crate::alphacode_provider_core::sanitize_tool_description(
                    &tool.description,
                ),
                parameters: {
                    let mut params = crate::alphacode_provider_core::sanitize_schema_descriptions(
                        &gemini_compatible_schema(&tool.input_schema),
                    );
                    crate::alphacode_provider_core::sanitize_wire_value(&mut params);
                    params
                },
            })
            .collect(),
    }]
}

/// JSON Schema keywords the Gemini Code Assist `generateContent` endpoint
/// rejects outright (HTTP 400 "Unknown name ... Cannot find field"). Gemini
/// accepts only an OpenAPI 3.0 subset for `function_declarations.parameters`,
/// so these draft-style keywords must be stripped before sending.
/// JSON Schema keywords the Gemini Code Assist / Cloud Code `generateContent`
/// endpoint rejects outright (HTTP 400 "Unknown name ... Cannot find field").
/// Gemini accepts only an OpenAPI 3.0 subset for
/// `function_declarations.parameters`, so these draft-style keywords must be
/// stripped before sending.
const GEMINI_UNSUPPORTED_SCHEMA_KEYS: &[&str] = &[
    "additionalProperties",
    "patternProperties",
    "unevaluatedProperties",
    "propertyNames",
    "dependentRequired",
    "dependentSchemas",
    "contains",
    "minContains",
    "maxContains",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "examples",
    "if",
    "then",
    "else",
    "readOnly",
    "writeOnly",
    "deprecated",
    "contentMediaType",
    "contentEncoding",
    "$schema",
    "$id",
    "$ref",
    "$defs",
    "$anchor",
    "$dynamicRef",
    "$dynamicAnchor",
    "$vocabulary",
    "definitions",
    "$comment",
];

/// Normalize a JSON Schema value into the OpenAPI 3.0 / Vertex `Schema` subset
/// accepted by Gemini Code Assist and Antigravity Cloud Code `generateContent`.
pub fn gemini_compatible_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                // Drop draft-JSON-Schema keywords the Gemini API does not model;
                // leaving them in fails the whole request with HTTP 400.
                if GEMINI_UNSUPPORTED_SCHEMA_KEYS.contains(&key.as_str()) {
                    continue;
                }
                match key.as_str() {
                    "type" => normalize_gemini_schema_type(value, map, &mut out),
                    "properties" => {
                        if value.is_object() {
                            out.insert(
                                "properties".to_string(),
                                normalize_gemini_properties(value),
                            );
                        }
                    }
                    "const" => {
                        if value.is_null() {
                            out.entry("nullable".to_string())
                                .or_insert(Value::Bool(true));
                        } else {
                            out.insert(
                                "enum".to_string(),
                                Value::Array(vec![gemini_compatible_schema(value)]),
                            );
                        }
                    }
                    "enum" => normalize_gemini_schema_enum(value, &mut out),
                    _ => {
                        // When a multi-type `type: ["string", "array"]` array was
                        // lowered into `anyOf`, `items`/`properties`/`required`
                        // were already moved onto the matching branch.
                        if out.contains_key("anyOf")
                            && matches!(key.as_str(), "items" | "properties" | "required")
                            && map
                                .get("type")
                                .and_then(Value::as_array)
                                .is_some_and(|arr| {
                                    arr.iter()
                                        .filter_map(Value::as_str)
                                        .filter(|t| !t.eq_ignore_ascii_case("null"))
                                        .count()
                                        > 1
                                })
                        {
                            continue;
                        }
                        out.insert(key.clone(), gemini_compatible_schema(value));
                    }
                }
            }
            prune_dangling_required(&mut out);
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(gemini_compatible_schema).collect()),
        _ => schema.clone(),
    }
}

/// Normalize JSON Schema `type` values for Google's `Schema` protobuf.
///
/// `Schema.type` is a non-repeating enum field (`STRING`, `NUMBER`, `INTEGER`,
/// `BOOLEAN`, `ARRAY`, `OBJECT`). JSON Schema type arrays such as
/// `["integer", "null"]` fail Cloud Code's protobuf JSON parser with
/// `Unknown name "type" ...: Proto field is not repeating, cannot start list`.
fn normalize_gemini_schema_type(
    value: &Value,
    source_map: &serde_json::Map<String, Value>,
    out: &mut serde_json::Map<String, Value>,
) {
    match value {
        Value::String(ty) => {
            let trimmed = ty.trim();
            if trimmed.eq_ignore_ascii_case("null") {
                out.entry("nullable".to_string())
                    .or_insert(Value::Bool(true));
            } else if !trimmed.is_empty() {
                out.insert("type".to_string(), Value::String(trimmed.to_string()));
            }
        }
        Value::Array(types) => {
            let mut has_null = false;
            let mut non_null: Vec<String> = Vec::new();
            for item in types {
                let Some(raw) = item.as_str() else {
                    continue;
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.eq_ignore_ascii_case("null") {
                    has_null = true;
                } else if !non_null.iter().any(|existing| existing == trimmed) {
                    non_null.push(trimmed.to_string());
                }
            }

            if has_null {
                out.entry("nullable".to_string())
                    .or_insert(Value::Bool(true));
            }

            if non_null.len() == 1 {
                out.insert(
                    "type".to_string(),
                    Value::String(non_null.into_iter().next().unwrap_or_default()),
                );
            } else if non_null.len() > 1 && !source_map.contains_key("anyOf") {
                // Multi-type unions (e.g. `["string", "array"]`) map onto
                // `anyOf`, moving type-specific children (`items`, `properties`,
                // `required`) into the corresponding branch so sibling types stay
                // valid when flattened by downstream adapters.
                out.remove("items");
                out.remove("properties");
                out.remove("required");
                let branches: Vec<Value> = non_null
                    .into_iter()
                    .map(|ty| {
                        let mut branch = serde_json::Map::new();
                        branch.insert("type".to_string(), Value::String(ty.clone()));
                        if ty == "array"
                            && let Some(items) = source_map.get("items")
                        {
                            branch.insert("items".to_string(), gemini_compatible_schema(items));
                        }
                        if ty == "object" {
                            if let Some(props) = source_map.get("properties") {
                                branch.insert(
                                    "properties".to_string(),
                                    normalize_gemini_properties(props),
                                );
                            }
                            if let Some(req) = source_map.get("required") {
                                branch.insert("required".to_string(), req.clone());
                            }
                            prune_dangling_required(&mut branch);
                        }
                        Value::Object(branch)
                    })
                    .collect();
                out.insert("anyOf".to_string(), Value::Array(branches));
            }
        }
        _ => {}
    }
}

fn normalize_gemini_properties(value: &Value) -> Value {
    let Some(props_map) = value.as_object() else {
        return gemini_compatible_schema(value);
    };
    let mut normalized_props = serde_json::Map::new();
    for (prop_name, prop_schema) in props_map {
        normalized_props.insert(prop_name.clone(), gemini_compatible_schema(prop_schema));
    }
    Value::Object(normalized_props)
}

fn normalize_gemini_schema_enum(value: &Value, out: &mut serde_json::Map<String, Value>) {
    let Some(items) = value.as_array() else {
        out.insert("enum".to_string(), gemini_compatible_schema(value));
        return;
    };
    let mut filtered = Vec::with_capacity(items.len());
    for item in items {
        if item.is_null() {
            out.entry("nullable".to_string())
                .or_insert(Value::Bool(true));
        } else {
            filtered.push(gemini_compatible_schema(item));
        }
    }
    if !filtered.is_empty() {
        out.insert("enum".to_string(), Value::Array(filtered));
    }
}

/// Drop `required` entries that name a property the same object does not define.
///
/// Gemini validates this and rejects the whole request with HTTP 400
/// ("required fields ['label'] are not defined in the schema properties"), while
/// OpenAI-compatible providers accept it. Multi-action tools legitimately write
/// `anyOf` branches that only constrain a discriminator and require a property
/// declared in the parent schema, which is what tripped this (issue #655).
///
/// Objects without a `properties` map are left alone: there `required` cannot be
/// checked locally and Gemini does not reject it.
fn prune_dangling_required(out: &mut serde_json::Map<String, Value>) {
    let Some(Value::Object(properties)) = out.get("properties") else {
        return;
    };
    let defined: Vec<String> = properties.keys().cloned().collect();
    if let Some(Value::Array(required)) = out.get_mut("required") {
        required.retain(|name| match name.as_str() {
            Some(name) => defined.iter().any(|known| known == name),
            None => false,
        });
        if required.is_empty() {
            out.remove("required");
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GeminiTool {
    #[serde(rename = "functionDeclarations")]
    pub function_declarations: Vec<GeminiFunctionDeclaration>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeminiFunctionDeclaration {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiToolConfig {
    pub function_calling_config: GeminiFunctionCallingConfig,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiFunctionCallingConfig {
    pub mode: &'static str,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeAssistGenerateResponse {
    #[serde(default)]
    pub trace_id: Option<String>,
    #[serde(default)]
    pub response: Option<VertexGenerateContentResponse>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VertexGenerateContentResponse {
    #[serde(default)]
    pub candidates: Option<Vec<GeminiCandidate>>,
    #[serde(default)]
    pub prompt_feedback: Option<GeminiPromptFeedback>,
    #[serde(default)]
    pub usage_metadata: Option<GeminiUsageMetadata>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiCandidate {
    #[serde(default)]
    pub content: Option<GeminiContent>,
    #[serde(default)]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub finish_message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiPromptFeedback {
    #[serde(default)]
    pub block_reason: Option<String>,
    #[serde(default)]
    pub block_reason_message: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiUsageMetadata {
    #[serde(default)]
    pub prompt_token_count: Option<u64>,
    #[serde(default)]
    pub candidates_token_count: Option<u64>,
    #[serde(default)]
    pub cached_content_token_count: Option<u64>,
}

pub fn gemini_fallback_models(current_model: &str) -> Vec<&'static str> {
    FALLBACK_MODELS
        .iter()
        .copied()
        .filter(|candidate| !candidate.eq_ignore_ascii_case(current_model))
        .collect()
}

pub fn google_cloud_project_from_env() -> Option<String> {
    std::env::var("GOOGLE_CLOUD_PROJECT")
        .ok()
        .or_else(|| std::env::var("GOOGLE_CLOUD_PROJECT_ID").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn load_code_assist_request(
    project_id: Option<String>,
    metadata: ClientMetadata,
) -> LoadCodeAssistRequest {
    LoadCodeAssistRequest {
        cloudaicompanion_project: project_id,
        metadata,
        mode: None,
    }
}

pub fn merge_gemini_model_lists(models: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut preferred = Vec::new();

    for known in AVAILABLE_MODELS {
        if models.iter().any(|model| model == known) && seen.insert((*known).to_string()) {
            preferred.push((*known).to_string());
        }
    }

    let mut extras: Vec<String> = models
        .into_iter()
        .map(|model| model.trim().to_string())
        .filter(|model| is_gemini_model_id(model) && seen.insert(model.clone()))
        .collect();
    extras.sort();
    preferred.extend(extras);
    preferred
}

pub fn extract_gemini_model_ids(value: &Value) -> Vec<String> {
    let mut found = HashSet::new();
    collect_gemini_model_ids(value, &mut found);
    merge_gemini_model_lists(found.into_iter().collect())
}

fn collect_gemini_model_ids(value: &Value, found: &mut HashSet<String>) {
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if is_gemini_model_id(trimmed) {
                found.insert(trimmed.to_string());
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_gemini_model_ids(item, found);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_gemini_model_ids(item, found);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

pub fn is_gemini_model_id(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.starts_with("gemini-")
        && trimmed
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_'))
}

pub fn client_metadata(project_id: Option<String>) -> ClientMetadata {
    ClientMetadata {
        ide_type: "IDE_UNSPECIFIED",
        platform: "PLATFORM_UNSPECIFIED",
        plugin_type: "GEMINI",
        duet_project: project_id,
    }
}

pub fn validate_load_code_assist_response(res: &LoadCodeAssistResponse) -> Result<()> {
    if res.current_tier.is_none()
        && let Some(validation) = res.ineligible_tiers.as_ref().and_then(|tiers| {
            tiers.iter().find(|tier| {
                tier.reason_code.as_deref() == Some("VALIDATION_REQUIRED")
                    && tier.validation_url.is_some()
            })
        })
    {
        let description = validation
            .reason_message
            .clone()
            .unwrap_or_else(|| "Account validation required".to_string());
        let url = validation.validation_url.clone().unwrap_or_default();
        anyhow::bail!("{description}. Complete account validation: {url}");
    }
    Ok(())
}

pub fn ineligible_or_project_error(res: &LoadCodeAssistResponse) -> anyhow::Error {
    if let Some(reasons) = res
        .ineligible_tiers
        .as_ref()
        .filter(|tiers| !tiers.is_empty())
    {
        let joined = reasons
            .iter()
            .filter_map(|tier| tier.reason_message.as_deref())
            .collect::<Vec<_>>()
            .join(", ");
        return anyhow::anyhow!(joined);
    }

    anyhow::anyhow!(
        "This Google account requires setting GOOGLE_CLOUD_PROJECT or GOOGLE_CLOUD_PROJECT_ID. See Gemini Code Assist Workspace auth docs."
    )
}

pub fn choose_onboard_tier(res: &LoadCodeAssistResponse) -> GeminiUserTier {
    if let Some(default_tier) = res.allowed_tiers.as_ref().and_then(|tiers| {
        tiers
            .iter()
            .find(|tier| tier.is_default.unwrap_or(false))
            .cloned()
    }) {
        return default_tier;
    }

    GeminiUserTier {
        id: Some(USER_TIER_LEGACY.to_string()),
        name: Some(String::new()),
        is_default: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn build_tools_memoized_output_is_byte_identical_and_change_misses() {
        let tools = vec![ToolDefinition {
            name: "memo_probe_gemini".to_string(),
            description: "probe".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        }];
        let first = serde_json::to_string(&build_tools(&tools)).unwrap();
        for _ in 0..10 {
            assert_eq!(serde_json::to_string(&build_tools(&tools)).unwrap(), first);
        }
        // Backend rewrites of a returned toolset must not poison the cache.
        let mut mutated = build_tools(&tools).expect("tools present");
        mutated[0].function_declarations[0].name = "scribbled".to_string();
        assert_eq!(serde_json::to_string(&build_tools(&tools)).unwrap(), first);
        // A changed description rebuilds instead of serving the stale entry.
        let mut changed = tools.clone();
        changed[0].description = "probe v2".to_string();
        assert_ne!(
            serde_json::to_string(&build_tools(&changed)).unwrap(),
            first
        );
        assert!(build_tools(&[]).is_none());
    }

    #[test]
    fn build_tools_caps_overlong_description_and_schema_descriptions() {
        // N-7: the Gemini builder must apply the shared normalization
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
        let built = build_tools(&tools).expect("tools present");
        let serialized = serde_json::to_value(&built).unwrap();
        let declaration = &serialized[0]["functionDeclarations"][0];
        let description = declaration["description"].as_str().unwrap();
        assert!(
            description.chars().count()
                <= crate::alphacode_provider_core::DEFAULT_TOOL_DESCRIPTION_MAX_CHARS,
            "description must be capped, got {} chars",
            description.chars().count()
        );
        let nested = declaration["parameters"]["properties"]["path"]["description"]
            .as_str()
            .unwrap();
        assert!(
            nested.chars().count()
                <= crate::alphacode_provider_core::DEFAULT_TOOL_DESCRIPTION_MAX_CHARS,
            "schema descriptions must be capped too"
        );
    }

    #[test]
    fn fallback_models_skip_current_model() {
        assert_eq!(
            gemini_fallback_models("gemini-2.5-flash"),
            vec![
                "gemini-3.1-pro-preview",
                "gemini-3-pro-preview",
                "gemini-2.5-pro",
                "gemini-3-flash-preview",
                "gemini-2.0-flash",
            ]
        );
    }

    #[test]
    fn extract_gemini_model_ids_discovers_nested_models() {
        let response = json!({
            "routing": {
                "manual": {
                    "models": [
                        {"id": "gemini-3-pro-preview"},
                        {"name": "gemini-3.1-pro-preview"}
                    ]
                },
                "auto": ["gemini-3-flash-preview", "not-a-model"]
            }
        });

        assert_eq!(
            extract_gemini_model_ids(&response),
            vec![
                "gemini-3.1-pro-preview".to_string(),
                "gemini-3-pro-preview".to_string(),
                "gemini-3-flash-preview".to_string(),
            ]
        );
    }

    #[test]
    fn candidate_content_decodes_without_role() {
        // Antigravity/Cloud Code Gemini-3 responses occasionally omit `role` on
        // a candidate's `content` (and sometimes `parts` entirely). The whole
        // generateContent decode used to fail with "missing field `role`",
        // which aborted the turn; assert the response now decodes and the
        // function call survives.
        let raw = json!({
            "response": {
                "candidates": [{
                    "content": {
                        "parts": [{
                            "functionCall": {"name": "read", "args": {"file_path": "/tmp/x"}},
                            "thoughtSignature": "SIG_XYZ"
                        }]
                    },
                    "finishReason": "STOP"
                }]
            }
        })
        .to_string();

        let decoded: CodeAssistGenerateResponse =
            serde_json::from_str(&raw).expect("decode response with role-less content");
        let candidates = decoded.response.unwrap().candidates.unwrap();
        let part = &candidates[0].content.as_ref().unwrap().parts[0];
        assert_eq!(part.function_call.as_ref().unwrap().name, "read");
        assert_eq!(part.thought_signature.as_deref(), Some("SIG_XYZ"));
    }

    #[test]
    fn candidate_content_decodes_without_parts() {
        // A bare `content: {}` (no `role`, no `parts`) must not abort the decode.
        let raw = json!({
            "response": {
                "candidates": [{ "content": {}, "finishReason": "STOP" }]
            }
        })
        .to_string();

        let decoded: CodeAssistGenerateResponse =
            serde_json::from_str(&raw).expect("decode response with empty content");
        let content = decoded.response.unwrap().candidates.unwrap()[0]
            .content
            .clone()
            .unwrap();
        assert!(content.role.is_empty());
        assert!(content.parts.is_empty());
    }

    #[test]
    fn gemini_compatible_schema_normalizes_nullable_array_types() {
        let raw = json!({
            "type": "object",
            "required": ["command"],
            "properties": {
                "command": { "type": "string" },
                "timeout": { "type": ["integer", "null"], "description": "ms" },
                "notify": { "type": ["boolean", "null"] },
                "justification": { "type": ["string", "null"] },
                "only_null": { "type": ["null"] },
                "scalar_null": { "type": "null" }
            }
        });

        let normalized = gemini_compatible_schema(&raw);
        let props = &normalized["properties"];
        assert_eq!(props["timeout"]["type"], "integer");
        assert_eq!(props["timeout"]["nullable"], true);
        assert_eq!(props["timeout"]["description"], "ms");

        assert_eq!(props["notify"]["type"], "boolean");
        assert_eq!(props["notify"]["nullable"], true);

        assert_eq!(props["justification"]["type"], "string");
        assert_eq!(props["justification"]["nullable"], true);

        assert!(props["only_null"].get("type").is_none());
        assert_eq!(props["only_null"]["nullable"], true);

        assert!(props["scalar_null"].get("type").is_none());
        assert_eq!(props["scalar_null"]["nullable"], true);
    }

    #[test]
    fn gemini_compatible_schema_normalizes_multi_type_array_to_any_of() {
        let raw = json!({
            "type": "object",
            "properties": {
                "payload": {
                    "type": ["string", "array"],
                    "items": { "type": "string" },
                    "description": "String or array"
                }
            }
        });

        let normalized = gemini_compatible_schema(&raw);
        let payload = &normalized["properties"]["payload"];
        assert!(payload.get("type").is_none());
        assert!(payload.get("items").is_none());
        assert_eq!(payload["description"], "String or array");
        let branches = payload["anyOf"].as_array().expect("anyOf branches");
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0], json!({ "type": "string" }));
        assert_eq!(
            branches[1],
            json!({ "type": "array", "items": { "type": "string" } })
        );
    }

    #[test]
    fn gemini_compatible_schema_strips_unsupported_draft_keywords_and_null_enums() {
        let raw = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "additionalProperties": false,
            "patternProperties": { "^x-": { "type": "string" } },
            "unevaluatedProperties": false,
            "propertyNames": { "type": "string" },
            "if": { "required": ["a"] },
            "then": { "required": ["b"] },
            "else": { "required": ["c"] },
            "properties": {
                "count": {
                    "type": "integer",
                    "exclusiveMinimum": 0,
                    "exclusiveMaximum": 100,
                    "multipleOf": 2,
                    "examples": [2, 4],
                    "readOnly": true,
                    "writeOnly": false,
                    "deprecated": true
                },
                "cause": {
                    "type": ["string", "null"],
                    "enum": ["ok", "other", null]
                },
                "type": {
                    "type": "string",
                    "description": "Property literally named `type`"
                }
            }
        });

        let normalized = gemini_compatible_schema(&raw);
        for forbidden in [
            "$schema",
            "additionalProperties",
            "patternProperties",
            "unevaluatedProperties",
            "propertyNames",
            "if",
            "then",
            "else",
        ] {
            assert!(normalized.get(forbidden).is_none(), "kept {forbidden}");
        }

        let count = &normalized["properties"]["count"];
        for forbidden in [
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
            "examples",
            "readOnly",
            "writeOnly",
            "deprecated",
        ] {
            assert!(count.get(forbidden).is_none(), "kept {forbidden}");
        }
        assert_eq!(count["type"], "integer");

        let cause = &normalized["properties"]["cause"];
        assert_eq!(cause["type"], "string");
        assert_eq!(cause["nullable"], true);
        assert_eq!(cause["enum"], json!(["ok", "other"]));

        // A property named `type` inside `properties` must remain intact.
        assert_eq!(normalized["properties"]["type"]["type"], "string");
    }
}

#[cfg(test)]
mod wire_sanitize_tests {
    use super::*;
    use crate::alphacode_message_types::{ContentBlock, Message, Role};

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
    fn gemini_contents_and_system_strip_controls() {
        let built = build_contents(&dirty_history());
        assert_no_wire_controls(&serde_json::to_string(&built).unwrap());
        let system = build_system_instruction("sys\0tem").unwrap();
        assert_no_wire_controls(&serde_json::to_string(&system).unwrap());
    }
}
