use crate::alphacode_message_types::{
    ContentBlock, Message, Role, ToolDefinition, sanitize_tool_id,
};
use crate::alphacode_provider_core::anthropic_map_tool_name_for_oauth as map_tool_name_for_oauth;
use crate::alphacode_provider_core::tool_description::sanitize_tool_description;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Default Claude Code version used for OAuth billing attribution.
/// Updated to a recent known-good version; the runtime resolver may override it.
pub const CLAUDE_CODE_DEFAULT_VERSION: &str = "2.1.330";

/// Claude Code billing attribution text observed in the official CLI's system
/// prompt blocks. Prefer [`oauth_billing_header()`] for the runtime-resolved value.
pub const OAUTH_BILLING_HEADER: &str = "cc_version=2.1.330; cc_entrypoint=sdk-cli; cch=33f85;";

static RESOLVED_CLAUDE_CODE_VERSION: OnceLock<String> = OnceLock::new();
static CLAUDE_CODE_VERSION_RESOLVE_STARTED: std::sync::Once = std::sync::Once::new();

/// Returns the Claude Code version to advertise in OAuth billing headers.
///
/// Resolution order:
/// 1. `ALPHACODE_CLAUDE_CODE_VERSION` env override (useful for debugging/tests)
/// 2. Cached latest version resolved automatically from npm (best effort)
/// 3. Bundled default version
pub fn claude_code_version() -> String {
    if let Ok(value) = std::env::var("ALPHACODE_CLAUDE_CODE_VERSION") {
        let trimmed = value.trim();
        if is_valid_claude_code_version(trimmed) {
            return trimmed.to_string();
        }
    }

    start_claude_code_version_resolver();
    RESOLVED_CLAUDE_CODE_VERSION
        .get()
        .cloned()
        .unwrap_or_else(|| CLAUDE_CODE_DEFAULT_VERSION.to_string())
}

/// Builds the OAuth billing header using the resolved Claude Code version.
pub fn oauth_billing_header() -> String {
    format!(
        "cc_version={}; cc_entrypoint=sdk-cli; cch=33f85;",
        claude_code_version()
    )
}

fn is_valid_claude_code_version(value: &str) -> bool {
    let mut parts = value.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    [major, minor, patch]
        .iter()
        .all(|part| !part.is_empty() && part.len() <= 6 && part.chars().all(|c| c.is_ascii_digit()))
}

fn start_claude_code_version_resolver() {
    CLAUDE_CODE_VERSION_RESOLVE_STARTED.call_once(|| {
        // Best-effort background refresh; never block request formatting.
        std::thread::spawn(|| {
            if let Some(version) = resolve_latest_claude_code_version() {
                let _ = RESOLVED_CLAUDE_CODE_VERSION.set(version);
            }
        });
    });
}

fn resolve_latest_claude_code_version() -> Option<String> {
    // Public npm registry metadata for the official Claude Code package.
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .user_agent("alphacode-version-resolver")
        .build()
        .ok()?;
    let response = client
        .get("https://registry.npmjs.org/@anthropic-ai/claude-code/latest")
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: Value = response.json().ok()?;
    let version = body.get("version").and_then(Value::as_str)?.trim();
    if is_valid_claude_code_version(version) {
        Some(version.to_string())
    } else {
        None
    }
}

const CLAUDE_CODE_IDENTITY: &str = "You are a Claude agent, built on Anthropic's Claude Agent SDK.";

/// Minimal user turn appended when a formatted conversation would otherwise end
/// on an assistant message, which Anthropic rejects on non-prefill models.
pub(crate) const CONTINUATION_USER_TURN: &str = "Continue.";

/// Strip NUL/C0 wire controls from every text-bearing block. Signed
/// thinking is left byte-exact: altering it would invalidate the signature
/// Anthropic requires on replay, and a control byte there cannot be
/// repaired client-side anyway.
fn sanitize_api_messages(messages: &mut [ApiMessage]) {
    use crate::alphacode_provider_core::{sanitize_wire_string, sanitize_wire_value};
    for message in messages {
        for block in &mut message.content {
            match block {
                ApiContentBlock::Text { text, .. } => sanitize_wire_string(text),
                ApiContentBlock::ToolUse { input, .. } => sanitize_wire_value(input),
                ApiContentBlock::ToolResult { content, .. } => match content {
                    ToolResultContent::Text(text) => sanitize_wire_string(text),
                    ToolResultContent::Blocks(blocks) => {
                        for block in blocks {
                            if let ToolResultContentBlock::Text { text } = block {
                                sanitize_wire_string(text);
                            }
                        }
                    }
                },
                ApiContentBlock::Thinking { .. } | ApiContentBlock::Image { .. } => {}
            }
        }
    }
}

fn sanitize_api_tools(tools: &mut [ApiTool]) {
    use crate::alphacode_provider_core::{sanitize_wire_string, sanitize_wire_value};
    for tool in tools {
        sanitize_wire_string(&mut tool.description);
        sanitize_wire_value(&mut tool.input_schema);
    }
}

pub fn format_messages(messages: &[Message], is_oauth: bool) -> Vec<ApiMessage> {
    use std::collections::HashSet;

    // First pass: collect all tool_use IDs and tool_result IDs
    let mut tool_use_ids: HashSet<String> = HashSet::new();
    let mut tool_result_ids: HashSet<String> = HashSet::new();

    for msg in messages {
        for block in &msg.content {
            match block {
                ContentBlock::ToolUse { id, .. } => {
                    tool_use_ids.insert(id.clone());
                }
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    tool_result_ids.insert(tool_use_id.clone());
                }
                _ => {}
            }
        }
    }

    // Find dangling tool_uses (no matching tool_result)
    let dangling: HashSet<_> = tool_use_ids.difference(&tool_result_ids).cloned().collect();
    if !dangling.is_empty() {
        crate::alphacode_logging::info(&format!(
            "[anthropic] Repairing {} dangling tool_use(s) by injecting synthetic tool_results",
            dangling.len()
        ));
    }

    // Second pass: build messages, injecting synthetic tool_results after assistant messages
    // that have dangling tool_uses
    let mut result: Vec<ApiMessage> = Vec::new();

    for msg in messages {
        let role = match msg.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            // A role from a newer build has no wire equivalent here;
            // skip the message rather than fabricate a user/assistant turn.
            Role::Unknown => continue,
        };

        let content = format_content_blocks(&msg.content, is_oauth);

        if !content.is_empty() {
            result.push(ApiMessage {
                role: role.to_string(),
                content,
            });
        }

        // If this is an assistant message with dangling tool_uses, inject synthetic results
        if matches!(msg.role, Role::Assistant) {
            let mut synthetic_results: Vec<ApiContentBlock> = Vec::new();
            for block in &msg.content {
                if let ContentBlock::ToolUse { id, .. } = block
                    && dangling.contains(id)
                {
                    synthetic_results.push(ApiContentBlock::ToolResult {
                        tool_use_id: sanitize_tool_id(id),
                        content: ToolResultContent::Text(
                            "[Session interrupted before tool execution completed]".to_string(),
                        ),
                        is_error: true,
                    });
                }
            }
            if !synthetic_results.is_empty() {
                result.push(ApiMessage {
                    role: "user".to_string(),
                    content: synthetic_results,
                });
            }
        }
    }

    // Third pass: merge consecutive messages of the same role
    // Anthropic API requires strictly alternating user/assistant messages
    let pre_merge_count = result.len();
    let mut merged: Vec<ApiMessage> = Vec::new();
    for msg in result {
        if let Some(last) = merged.last_mut()
            && last.role == msg.role
        {
            last.content.extend(msg.content);
            continue;
        }
        merged.push(msg);
    }

    if merged.len() != pre_merge_count {
        crate::alphacode_logging::info(&format!(
            "[anthropic] Merged {} consecutive same-role messages",
            pre_merge_count - merged.len()
        ));
    }

    // Anthropic rejects a request whose final message is an assistant turn on
    // models that do not support assistant prefill ("This model does not support
    // assistant message prefill. The conversation must end with a user message.").
    // alphacode never intends to prefill, so a trailing assistant turn here is always
    // an upstream accident: the reload auto-resume path starts a turn with empty
    // user content and delivers its continuation as a system reminder, leaving the
    // transcript ending on the interrupted assistant turn. Repair the shape at the
    // last formatting step. See issue #600.
    if merged.last().is_some_and(|last| last.role == "assistant") {
        crate::alphacode_logging::warn(
            "[anthropic] Conversation ended with an assistant message; appending a \
             continuation user turn to avoid a model prefill rejection (400)",
        );
        merged.push(ApiMessage {
            role: "user".to_string(),
            content: vec![ApiContentBlock::Text {
                text: CONTINUATION_USER_TURN.to_string(),
                cache_control: None,
            }],
        });
    }

    // Validate: check each assistant message with tool_use has matching tool_result in next user message
    for (i, msg) in merged.iter().enumerate() {
        if msg.role == "assistant" {
            let tool_uses: Vec<&String> = msg
                .content
                .iter()
                .filter_map(|b| {
                    if let ApiContentBlock::ToolUse { id, .. } = b {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect();

            if !tool_uses.is_empty() {
                // Check next message
                if let Some(next) = merged.get(i + 1) {
                    if next.role != "user" {
                        crate::alphacode_logging::warn(&format!(
                            "[anthropic] Message {} has tool_use but next message is {} (should be user)",
                            i, next.role
                        ));
                    } else {
                        let tool_results: std::collections::HashSet<&String> = next
                            .content
                            .iter()
                            .filter_map(|b| {
                                if let ApiContentBlock::ToolResult { tool_use_id, .. } = b {
                                    Some(tool_use_id)
                                } else {
                                    None
                                }
                            })
                            .collect();

                        for tu_id in &tool_uses {
                            if !tool_results.contains(*tu_id) {
                                crate::alphacode_logging::warn(&format!(
                                    "[anthropic] Message {} has tool_use {} but no matching tool_result in message {}",
                                    i,
                                    tu_id,
                                    i + 1
                                ));
                            }
                        }
                    }
                } else {
                    crate::alphacode_logging::warn(&format!(
                        "[anthropic] Message {} has tool_use but no next message",
                        i
                    ));
                }
            }
        }
    }

    sanitize_api_messages(&mut merged);
    merged
}

/// Convert our ContentBlock to Anthropic API format
pub fn format_content_blocks(blocks: &[ContentBlock], is_oauth: bool) -> Vec<ApiContentBlock> {
    let mut result: Vec<ApiContentBlock> = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::Text { text, .. } => {
                // A text block that immediately follows an image-bearing tool_result is the
                // "[Attached image associated with the preceding tool result: ...]" label
                // emitted alongside image tool outputs. The Anthropic API requires every
                // tool_result for a parallel tool-call turn to be contiguous in the next user
                // message; a sibling text block wedged between tool_results makes the API
                // report later tool_use ids as missing their tool_result. Fold the label into
                // the tool_result's content blocks so the tool_results stay contiguous.
                if let Some(ApiContentBlock::ToolResult {
                    content: ToolResultContent::Blocks(blocks),
                    ..
                }) = result.last_mut()
                    && blocks
                        .iter()
                        .any(|b| matches!(b, ToolResultContentBlock::Image { .. }))
                {
                    blocks.push(ToolResultContentBlock::Text { text: text.clone() });
                } else {
                    result.push(ApiContentBlock::Text {
                        text: text.clone(),
                        cache_control: None,
                    });
                }
            }
            ContentBlock::AnthropicThinking {
                thinking,
                signature,
            } => {
                result.push(ApiContentBlock::Thinking {
                    thinking: thinking.clone(),
                    signature: signature.clone(),
                });
            }
            ContentBlock::ToolUse {
                id, name, input, ..
            } => {
                result.push(ApiContentBlock::ToolUse {
                    id: sanitize_tool_id(id),
                    name: if is_oauth {
                        map_tool_name_for_oauth(name)
                    } else {
                        name.clone()
                    },
                    input: if input.is_object() {
                        input.clone()
                    } else {
                        serde_json::json!({})
                    },
                    cache_control: None,
                });
            }
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => {
                result.push(ApiContentBlock::ToolResult {
                    tool_use_id: sanitize_tool_id(tool_use_id),
                    content: ToolResultContent::Text(content.clone()),
                    is_error: is_error.unwrap_or(false),
                });
            }
            ContentBlock::Image { media_type, data } => {
                let img_block = ToolResultContentBlock::Image {
                    source: ApiImageSource {
                        kind: "base64".to_string(),
                        media_type: media_type.clone(),
                        data: data.clone(),
                    },
                };
                if let Some(ApiContentBlock::ToolResult { content, .. }) = result.last_mut() {
                    match content {
                        ToolResultContent::Text(text) => {
                            let text_block = ToolResultContentBlock::Text {
                                text: std::mem::take(text),
                            };
                            *content = ToolResultContent::Blocks(vec![text_block, img_block]);
                        }
                        ToolResultContent::Blocks(blocks) => {
                            blocks.push(img_block);
                        }
                    }
                } else {
                    result.push(ApiContentBlock::Image {
                        source: ApiImageSource {
                            kind: "base64".to_string(),
                            media_type: media_type.clone(),
                            data: data.clone(),
                        },
                    });
                }
            }
            _ => {}
        }
    }
    result
}

/// Convert tool definitions to Anthropic API format
/// Adds cache_control to the last tool for prompt caching
/// Local tool names that are represented by the curated Claude-Code builtin
/// definitions in OAuth mode. These keep their hand-tuned schemas/descriptions
/// (which the Anthropic subscription endpoint expects) instead of the raw
/// registry definitions; every other tool is forwarded as-is (see #409).
const OAUTH_BUILTIN_LOCAL_TOOLS: &[&str] = &[
    "subagent",
    "bash",
    "edit",
    "glob",
    "grep",
    "read",
    "schedule",
    "skill_manage",
    "write",
];

/// Anthropic accepts JSON Schema combinators inside object properties, but
/// rejects `oneOf`, `anyOf`, and `allOf` at the input schema's top level. Keep
/// the common object shape and widen top-level variants into one object whose
/// properties cover every branch. Runtime tool deserialization remains the
/// authority for action-specific constraints.
fn anthropic_input_schema(schema: &Value) -> Value {
    let Value::Object(source) = schema else {
        return json!({"type": "object", "properties": {}});
    };

    let mut output = source.clone();
    let mut merged_properties = output
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut all_of_required = Vec::new();

    for keyword in ["oneOf", "anyOf", "allOf"] {
        let Some(branches) = output
            .remove(keyword)
            .and_then(|value| value.as_array().cloned())
        else {
            continue;
        };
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
    Value::Object(output)
}

/// Memoized wire toolsets: schema merging, description capping, and
/// the curated OAuth definitions otherwise rebuild for every tool on
/// every request iteration and retry, over a toolset that does not
/// change mid-session. Keyed by tool names/descriptions/schemas plus
/// every flag the build reads (`is_oauth`, `cache_ttl_1h`, the
/// description cap); any change rebuilds. Hits clone the stored
/// output, so callers own what they receive and the bytes match an
/// uncached build exactly.
static TOOLS_MEMO: crate::alphacode_provider_core::SchemaMemo<Vec<ApiTool>> =
    crate::alphacode_provider_core::SchemaMemo::new(8, 4 * 1024 * 1024);

pub fn format_tools(tools: &[ToolDefinition], is_oauth: bool, cache_ttl_1h: bool) -> Vec<ApiTool> {
    let mut fingerprint =
        crate::alphacode_provider_core::SchemaFingerprint::new("anthropic-format-tools-v1");
    fingerprint.write_bool(is_oauth);
    fingerprint.write_bool(cache_ttl_1h);
    fingerprint.write_usize(crate::alphacode_provider_core::tool_description_max_chars());
    fingerprint.write_tools(tools);
    TOOLS_MEMO.get_or_build(&fingerprint, || {
        format_tools_uncached(tools, is_oauth, cache_ttl_1h)
    })
}

fn format_tools_uncached(
    tools: &[ToolDefinition],
    is_oauth: bool,
    cache_ttl_1h: bool,
) -> Vec<ApiTool> {
    if is_oauth {
        // A curated builtin may only be advertised when at least one backing
        // local tool is actually registered. Otherwise the model calls e.g.
        // `Agent`/`Glob`, the reverse mapping resolves to `subagent`/`glob`,
        // and the registry lookup fails with "Unknown tool" (see #572).
        let has_backing = |candidates: &[&str]| {
            candidates
                .iter()
                .any(|candidate| tools.iter().any(|tool| tool.name == *candidate))
        };
        // Curated Claude-Code builtin tool definitions. These remain hand-tuned
        // because the Anthropic OAuth (subscription) endpoint expects the
        // builtin names with compatible schemas. Anything not represented here
        // is appended from the real registry below so OAuth users keep the full
        // toolset (websearch, webfetch, browser, codesearch, memory, ...).
        let curated: Vec<(&[&str], ApiTool)> = vec![
            (
                &["subagent"],
                ApiTool {
                    name: "Agent".to_string(),
                    description: "Launch a new agent to handle complex, multi-step tasks."
                        .to_string(),
                    input_schema: json!({"type":"object","properties":{"description":{"type":"string"},"prompt":{"type":"string"},"subagent_type":{"type":"string"},"run_in_background":{"type":"boolean"}},"required":["description","prompt"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["bash"],
                ApiTool {
                    name: "Bash".to_string(),
                    description: "Executes a given bash command and returns its output."
                        .to_string(),
                    input_schema: json!({"type":"object","properties":{"command":{"type":"string"},"timeout":{"type":"integer"},"run_in_background":{"type":"boolean"}},"required":["command"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["edit"],
                ApiTool {
                    name: "Edit".to_string(),
                    description: "Performs exact string replacements in files.".to_string(),
                    input_schema: json!({"type":"object","properties":{"file_path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean","default":false}},"required":["file_path","old_string","new_string"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["glob"],
                ApiTool {
                    name: "Glob".to_string(),
                    description: "Fast file pattern matching tool.".to_string(),
                    input_schema: json!({"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"}},"required":["pattern"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["grep"],
                ApiTool {
                    name: "Grep".to_string(),
                    description: "A powerful search tool built on ripgrep.".to_string(),
                    input_schema: json!({"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"},"glob":{"type":"string"},"output_mode":{"type":"string","enum":["content","files_with_matches","count"]},"-B":{"type":"number"},"-A":{"type":"number"},"-C":{"type":"number"},"context":{"type":"number"},"-n":{"type":"boolean"},"-i":{"type":"boolean"},"type":{"type":"string"},"head_limit":{"type":"number"},"offset":{"type":"number"},"multiline":{"type":"boolean"}},"required":["pattern"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["read"],
                ApiTool {
                    name: "Read".to_string(),
                    description: "Reads a file from the local filesystem.".to_string(),
                    input_schema: json!({"type":"object","properties":{"file_path":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","exclusiveMinimum":0},"pages":{"type":"string"}},"required":["file_path"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["schedule"],
                ApiTool {
                    name: "ScheduleWakeup".to_string(),
                    description: "Schedule when to resume work in /loop dynamic mode.".to_string(),
                    input_schema: json!({"type":"object","properties":{"delaySeconds":{"type":"number"},"reason":{"type":"string"},"prompt":{"type":"string"}},"required":["delaySeconds","reason","prompt"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["skill_manage"],
                ApiTool {
                    name: "Skill".to_string(),
                    description: "Execute a skill within the main conversation".to_string(),
                    input_schema: json!({"type":"object","properties":{"skill":{"type":"string"},"args":{"type":"string"}},"required":["skill"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
            (
                &["write"],
                ApiTool {
                    name: "Write".to_string(),
                    description: "Writes a file to the local filesystem.".to_string(),
                    input_schema: json!({"type":"object","properties":{"file_path":{"type":"string"},"content":{"type":"string"}},"required":["file_path","content"],"additionalProperties":false}),
                    cache_control: None,
                },
            ),
        ];
        let mut out: Vec<ApiTool> = curated
            .into_iter()
            .filter(|(backing, _)| has_backing(backing))
            .map(|(_, tool)| tool)
            .collect();

        // Forward every other registered tool, remapping its name to the
        // OAuth-accepted form. This restores websearch/webfetch/browser/
        // codesearch/memory/swarm/multiedit/open/etc. for subscription users,
        // matching the documented "remap names, keep the full toolset" behavior
        // and the (deprecated) Claude CLI transport.
        for tool in tools {
            if OAUTH_BUILTIN_LOCAL_TOOLS.contains(&tool.name.as_str()) {
                continue;
            }
            out.push(ApiTool {
                name: map_tool_name_for_oauth(&tool.name),
                // Cap over-long descriptions exactly like the OpenAI path:
                // every retained character is re-sent on EVERY request, so a
                // 16 KB outlier (e.g. swarm) silently taxes each call. Strings
                // already under the cap are unchanged. Retry logic untouched.
                description: sanitize_tool_description(&tool.description),
                input_schema: anthropic_input_schema(&tool.input_schema),
                cache_control: None,
            });
        }

        // Move the prompt-cache breakpoint to the final tool in the list.
        if let Some(last) = out.last_mut() {
            last.cache_control = Some(CacheControlParam::ephemeral(cache_ttl_1h));
        }

        sanitize_api_tools(&mut out);
        return out;
    }

    let len = tools.len();
    let mut built: Vec<ApiTool> = tools
        .iter()
        .enumerate()
        .map(|(i, tool)| ApiTool {
            name: tool.name.clone(),
            // Same 1024-char safety net as OpenAI: shrinks per-request tokens
            // without dropping anything already short. Retry logic untouched.
            description: sanitize_tool_description(&tool.description),
            input_schema: anthropic_input_schema(&tool.input_schema),
            cache_control: if i == len - 1 {
                Some(CacheControlParam::ephemeral(cache_ttl_1h))
            } else {
                None
            },
        })
        .collect();
    sanitize_api_tools(&mut built);
    built
}

#[derive(Serialize, Clone)]
pub struct ApiRequest {
    pub model: String,
    pub max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<ApiSystem>,
    pub messages: SharedApiMessages,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ApiTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ApiMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ApiThinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_config: Option<ApiOutputConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub stream: bool,
}

/// Reference-counted formatted messages let transport retries clone the
/// request without deep-copying every transcript string and tool result.
#[derive(Clone)]
pub struct SharedApiMessages(Arc<Vec<ApiMessage>>);

impl SharedApiMessages {
    pub fn new(messages: Vec<ApiMessage>) -> Self {
        Self(Arc::new(messages))
    }
}

impl Serialize for SharedApiMessages {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.0.serialize(serializer)
    }
}

#[derive(Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApiThinking {
    Adaptive {
        #[serde(skip_serializing_if = "Option::is_none")]
        display: Option<&'static str>,
    },
    Enabled {
        budget_tokens: u32,
    },
}

#[derive(Serialize, Clone)]
pub struct ApiOutputConfig {
    pub effort: String,
}

#[derive(Serialize, Clone)]
pub struct ApiMetadata {
    pub user_id: String,
}

#[derive(Serialize, Clone)]
#[serde(untagged)]
pub enum ApiSystem {
    Blocks(Vec<ApiSystemBlock>),
}

/// Cache control for prompt caching
#[derive(Serialize, Clone)]
pub struct CacheControlParam {
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl: Option<&'static str>,
}

impl CacheControlParam {
    fn ephemeral(cache_ttl_1h: bool) -> Self {
        if cache_ttl_1h {
            Self::ephemeral_1h()
        } else {
            Self {
                kind: "ephemeral",
                ttl: None,
            }
        }
    }

    fn ephemeral_1h() -> Self {
        Self {
            kind: "ephemeral",
            ttl: Some("1h"),
        }
    }
}

#[derive(Serialize, Clone)]
pub struct ApiSystemBlock {
    #[serde(rename = "type")]
    pub block_type: &'static str,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControlParam>,
}

pub fn build_system_param(system: &str, is_oauth: bool, cache_ttl_1h: bool) -> Option<ApiSystem> {
    build_system_param_split(system, "", is_oauth, cache_ttl_1h)
}

/// Build the system param from the static part (plus OAuth
/// identity blocks), with cache control on the static block.
///
/// `dynamic_part` is retained for callers that still hand over a
/// split, but production assembly passes it empty: dynamic
/// context is spliced into the messages after the history prefix
/// (see the runtime's `complete_split`), because a volatile
/// system block ahead of the conversation invalidates every
/// message-cache breakpoint behind it. Passing a non-empty
/// dynamic part here reintroduces that prefix break.
pub fn build_system_param_split(
    static_part: &str,
    dynamic_part: &str,
    is_oauth: bool,
    cache_ttl_1h: bool,
) -> Option<ApiSystem> {
    let static_clean = crate::alphacode_provider_core::sanitize_wire_text(static_part);
    let dynamic_clean = crate::alphacode_provider_core::sanitize_wire_text(dynamic_part);
    let static_part: &str = &static_clean;
    let dynamic_part: &str = &dynamic_clean;
    if is_oauth {
        let mut blocks = Vec::new();
        blocks.push(ApiSystemBlock {
            block_type: "text",
            text: format!("x-anthropic-billing-header: {}", oauth_billing_header()),
            cache_control: None,
        });
        blocks.push(ApiSystemBlock {
            block_type: "text",
            text: CLAUDE_CODE_IDENTITY.to_string(),
            cache_control: None,
        });
        // Static content - CACHED (instruction files, base prompt, skills)
        if !static_part.is_empty() {
            blocks.push(ApiSystemBlock {
                block_type: "text",
                text: static_part.to_string(),
                cache_control: Some(CacheControlParam::ephemeral(cache_ttl_1h)),
            });
        }
        // Dynamic content - NOT cached (date, git status, memory)
        if !dynamic_part.is_empty() {
            blocks.push(ApiSystemBlock {
                block_type: "text",
                text: dynamic_part.to_string(),
                cache_control: None,
            });
        }
        return Some(ApiSystem::Blocks(blocks));
    }

    // Non-OAuth: use block format with cache control for static part only
    let has_static = !static_part.is_empty();
    let has_dynamic = !dynamic_part.is_empty();

    if !has_static && !has_dynamic {
        None
    } else {
        let mut blocks = Vec::new();
        if has_static {
            blocks.push(ApiSystemBlock {
                block_type: "text",
                text: static_part.to_string(),
                cache_control: Some(CacheControlParam::ephemeral(cache_ttl_1h)),
            });
        }
        if has_dynamic {
            blocks.push(ApiSystemBlock {
                block_type: "text",
                text: dynamic_part.to_string(),
                cache_control: None,
            });
        }
        Some(ApiSystem::Blocks(blocks))
    }
}

pub fn format_messages_with_identity(
    messages: Vec<ApiMessage>,
    _is_oauth: bool,
    cache_ttl_1h: bool,
) -> Vec<ApiMessage> {
    let mut out = messages;

    // Add cache breakpoints for both OAuth and non-OAuth paths
    add_message_cache_breakpoint(&mut out, cache_ttl_1h);

    out
}

/// Add cache_control to messages for conversation caching.
///
/// Strategy: sliding two-marker window
///   - Second-to-last assistant message → READ marker (re-uses cache snapshot from previous turn)
///   - Last assistant message           → WRITE marker (creates new snapshot for the next turn)
///
/// This ensures each turn N+1 reads from turn N's conversation cache, paying only
/// cache_read_input_tokens for the already-cached history instead of full input tokens.
///
/// Budget: system (1) + tools (1) + messages (up to 2) = 4 total, within Anthropic's limit.
pub fn add_message_cache_breakpoint(messages: &mut [ApiMessage], cache_ttl_1h: bool) {
    crate::alphacode_logging::info(&format!(
        "Conversation caching: {} messages to process",
        messages.len()
    ));

    if messages.len() < 3 {
        // Need at least: user + assistant + user to be worth caching
        crate::alphacode_logging::info("Conversation caching: too few messages, skipping");
        return;
    }

    // Collect indices of up to 2 most recent assistant messages (newest first)
    let mut assistant_indices: Vec<usize> = Vec::with_capacity(2);
    for (i, msg) in messages.iter().enumerate().rev() {
        if msg.role == "assistant" {
            assistant_indices.push(i);
            if assistant_indices.len() == 2 {
                break;
            }
        }
    }

    if assistant_indices.is_empty() {
        crate::alphacode_logging::info("Conversation caching: no assistant message found");
        return;
    }

    // Place cache_control on both (newest = WRITE for next turn, older = READ from prev turn)
    let total = assistant_indices.len();
    for (slot, &idx) in assistant_indices.iter().enumerate() {
        let label = if slot == 0 {
            "WRITE (newest)"
        } else {
            "READ (prev-turn)"
        };
        let mut added = false;
        if let Some(msg) = messages.get_mut(idx) {
            for block in msg.content.iter_mut().rev() {
                match block {
                    ApiContentBlock::Text { cache_control, .. }
                    | ApiContentBlock::ToolUse { cache_control, .. } => {
                        *cache_control = Some(CacheControlParam::ephemeral(cache_ttl_1h));
                        added = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if added {
            crate::alphacode_logging::info(&format!(
                "Conversation caching: breakpoint {}/{} at message {} [{}]",
                slot + 1,
                total,
                idx,
                label
            ));
        } else {
            crate::alphacode_logging::info(&format!(
                "Conversation caching: no cacheable block in assistant message {} [{}]",
                idx, label
            ));
        }
    }
}

#[derive(Serialize, Clone)]
pub struct ApiMessage {
    pub role: String,
    pub content: Vec<ApiContentBlock>,
}

#[derive(Serialize, Clone)]
#[serde(tag = "type")]
pub enum ApiContentBlock {
    #[serde(rename = "text")]
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControlParam>,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControlParam>,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: ToolResultContent,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
    #[serde(rename = "thinking")]
    Thinking { thinking: String, signature: String },
    #[serde(rename = "image")]
    Image { source: ApiImageSource },
}

#[derive(Serialize, Clone)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Blocks(Vec<ToolResultContentBlock>),
}

#[derive(Serialize, Clone)]
#[serde(tag = "type")]
pub enum ToolResultContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image { source: ApiImageSource },
}

#[derive(Serialize, Clone)]
pub struct ApiImageSource {
    #[serde(rename = "type")]
    pub kind: String,
    pub media_type: String,
    pub data: String,
}

#[derive(Serialize, Clone)]
pub struct ApiTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControlParam>,
}

#[cfg(test)]
mod cache_prefix_invariant_tests {
    //! Deterministic proof that injecting a trailing memory message can never move
    //! the Anthropic prefix-cache breakpoints off the stable assistant prefix.
    //!
    //! Anthropic caching is strict-prefix: a `cache_control` breakpoint caches every
    //! token up to and including the block it sits on. `add_message_cache_breakpoint`
    //! always anchors the two breakpoints on the two most recent *assistant* messages.
    //! Memory is injected by the agent as a trailing *user* message (see
    //! `turn_loops.rs` / `turn_streaming_mpsc.rs`). Therefore the breakpoint anchors,
    //! and every token they cache, are identical with or without the memory suffix.
    //! These tests pin that invariant so a refactor cannot silently break the cache.

    use super::*;
    use crate::alphacode_message_types::{ContentBlock, Message, Role};

    fn text_msg(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    /// A realistic warm conversation: user/assistant turns ending on a user message.
    fn base_conversation() -> Vec<Message> {
        vec![
            text_msg(Role::User, "Q1"),
            text_msg(Role::Assistant, "A1"),
            text_msg(Role::User, "Q2"),
            text_msg(Role::Assistant, "A2"),
            text_msg(Role::User, "Q3"),
        ]
    }

    /// Returns the indices of ApiMessages that carry a cache_control breakpoint,
    /// paired with the role of that message.
    fn breakpoint_anchors(messages: &[ApiMessage]) -> Vec<(usize, String)> {
        messages
            .iter()
            .enumerate()
            .filter_map(|(i, msg)| {
                let has_bp = msg.content.iter().any(|block| {
                    matches!(
                        block,
                        ApiContentBlock::Text {
                            cache_control: Some(_),
                            ..
                        } | ApiContentBlock::ToolUse {
                            cache_control: Some(_),
                            ..
                        }
                    )
                });
                has_bp.then(|| (i, msg.role.clone()))
            })
            .collect()
    }

    /// Serialize only the prefix up to and including the last breakpoint. This is the
    /// exact span Anthropic caches; if it is byte-identical across two requests, the
    /// cache is guaranteed to be reused.
    fn cached_prefix_json(messages: &[ApiMessage]) -> String {
        let last_bp = breakpoint_anchors(messages)
            .last()
            .map(|(idx, _)| *idx)
            .expect("expected at least one cache breakpoint");
        serde_json::to_string(&messages[..=last_bp]).expect("serialize cached prefix")
    }

    fn formatted_with_breakpoints(messages: &[Message]) -> Vec<ApiMessage> {
        let mut api = format_messages(messages, false);
        add_message_cache_breakpoint(&mut api, false);
        api
    }

    #[test]
    fn breakpoints_anchor_on_assistant_messages_only() {
        let api = formatted_with_breakpoints(&base_conversation());
        let anchors = breakpoint_anchors(&api);
        assert!(!anchors.is_empty(), "expected breakpoints to be placed");
        for (idx, role) in &anchors {
            assert_eq!(
                role, "assistant",
                "breakpoint at message {idx} must be on an assistant message, got {role}"
            );
        }
    }

    #[test]
    fn trailing_memory_message_does_not_move_breakpoints() {
        let base = base_conversation();
        let mut with_memory = base.clone();
        with_memory.push(text_msg(
            Role::User,
            "<memory>relevant recall injected for this turn</memory>",
        ));

        let base_api = formatted_with_breakpoints(&base);
        let mem_api = formatted_with_breakpoints(&with_memory);

        let base_anchors = breakpoint_anchors(&base_api);
        let mem_anchors = breakpoint_anchors(&mem_api);

        assert_eq!(
            base_anchors, mem_anchors,
            "memory suffix moved the cache breakpoints: {base_anchors:?} -> {mem_anchors:?}"
        );
    }

    #[test]
    fn cached_prefix_is_byte_identical_with_and_without_memory() {
        let base = base_conversation();
        let mut with_memory = base.clone();
        with_memory.push(text_msg(
            Role::User,
            "<memory>turn-specific recall</memory>",
        ));

        let base_prefix = cached_prefix_json(&formatted_with_breakpoints(&base));
        let mem_prefix = cached_prefix_json(&formatted_with_breakpoints(&with_memory));

        assert_eq!(
            base_prefix, mem_prefix,
            "the cached prefix span differs once memory is appended; cache would be invalidated"
        );
    }

    #[test]
    fn different_memory_each_turn_keeps_identical_cached_prefix() {
        // The memory content changes every turn. Because it is a trailing user message
        // placed *after* the newest assistant breakpoint, the cached prefix must remain
        // identical regardless of what memory is injected.
        let base = base_conversation();
        let cached = cached_prefix_json(&formatted_with_breakpoints(&base));

        for memory in [
            "<memory>recall A</memory>",
            "<memory>completely different recall B with more text</memory>",
            "",
        ] {
            let mut msgs = base.clone();
            if !memory.is_empty() {
                msgs.push(text_msg(Role::User, memory));
            }
            let candidate = cached_prefix_json(&formatted_with_breakpoints(&msgs));
            assert_eq!(
                cached, candidate,
                "memory variant {memory:?} changed the cached prefix span"
            );
        }
    }

    #[test]
    fn dynamic_context_splices_after_history_not_into_system() {
        // The runtime's complete_split shape: system carries the
        // static part only, and the volatile dynamic part is
        // spliced after the latest fresh user turn. Two requests
        // differing only in dynamic content must therefore share
        // a byte-identical system + history prefix (through the
        // last assistant breakpoint), with the dynamic text
        // delivered after it — a dynamic system block used to sit
        // ahead of the whole conversation and bust that prefix.
        let base = base_conversation();
        let system_json = |dynamic: &str| {
            let _ = dynamic;
            serde_json::to_string(&build_system_param_split("STATIC", "", false, false)).unwrap()
        };
        let wire = |dynamic: &str| {
            let spliced = crate::alphacode_message_types::messages_with_dynamic_system_context_cow(
                &base, dynamic,
            );
            formatted_with_breakpoints(&spliced)
        };

        let first = wire("# System Reminder\n\nevidence: 4 exchanges");
        let second = wire("# System Reminder\n\nevidence: 17 exchanges, 9 leads");
        assert_eq!(system_json("a"), system_json("b"));
        assert!(!system_json("evidence: 4 exchanges").contains("evidence"));
        assert_eq!(cached_prefix_json(&first), cached_prefix_json(&second));

        // Dynamic text is present, after the history, merged into
        // the trailing user turn (roles still alternate).
        let roles: Vec<&str> = first.iter().map(|msg| msg.role.as_str()).collect();
        assert_eq!(roles, ["user", "assistant", "user", "assistant", "user"]);
        let tail = serde_json::to_string(first.last().unwrap()).unwrap();
        assert!(tail.contains("Q3"), "{tail}");
        assert!(tail.contains("evidence: 4 exchanges"), "{tail}");
        assert!(
            tail.find("Q3") < tail.find("evidence: 4 exchanges"),
            "{tail}"
        );
    }

    fn tool_def(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: format!("{name} description"),
            input_schema: json!({"type":"object","properties":{}}),
        }
    }

    #[test]
    fn format_tools_memoized_output_is_byte_identical_and_flags_miss() {
        // Include a builtin so OAuth remaps names; custom-only OAuth output is
        // intentionally identical because OAuth forwards unknown tools unchanged.
        let tools = vec![tool_def("bash"), tool_def("memo_probe_anthropic")];
        let first = serde_json::to_string(&format_tools(&tools, false, false)).unwrap();
        for _ in 0..10 {
            assert_eq!(
                serde_json::to_string(&format_tools(&tools, false, false)).unwrap(),
                first
            );
        }
        // Mutating a returned toolset must not poison the cached copy.
        let mut mutated = format_tools(&tools, false, false);
        mutated[0].name = "scribbled".to_string();
        assert_eq!(
            serde_json::to_string(&format_tools(&tools, false, false)).unwrap(),
            first
        );
        // Flag changes are part of the key: cache-ttl and OAuth variants
        // must not be served the plain entry (or each other's).
        let ttl = serde_json::to_string(&format_tools(&tools, false, true)).unwrap();
        assert_ne!(ttl, first);
        let oauth = serde_json::to_string(&format_tools(&tools, true, false)).unwrap();
        assert_ne!(oauth, first);
        assert_eq!(
            serde_json::to_string(&format_tools(&tools, true, false)).unwrap(),
            oauth
        );
        // A changed schema rebuilds instead of serving the stale entry.
        let mut changed = tools.clone();
        changed[0].input_schema = json!({"type":"object","properties":{"path":{"type":"string"}}});
        assert_ne!(
            serde_json::to_string(&format_tools(&changed, false, false)).unwrap(),
            first
        );
    }

    #[test]
    fn format_tools_removes_top_level_combinators_for_anthropic_api() {
        let tool = ToolDefinition {
            name: "custom".to_string(),
            description: "schema compatibility regression".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string"},
                    "nested_union": {
                        "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]
                    }
                },
                "required": ["action"],
                "oneOf": [
                    {"type": "object", "properties": {"label": {"type": "string"}}},
                    {"type": "object", "properties": {"task_id": {"type": "string"}}}
                ],
                "allOf": [
                    {"type": "object", "properties": {"intent": {"type": "string"}}, "required": ["intent"]}
                ]
            }),
        };

        let formatted = format_tools(&[tool], false, false);
        let schema = &formatted[0].input_schema;
        for keyword in ["oneOf", "anyOf", "allOf"] {
            assert!(
                schema.get(keyword).is_none(),
                "Anthropic rejects top-level {keyword}: {schema}"
            );
        }
        for property in ["action", "nested_union", "label", "task_id", "intent"] {
            assert!(
                schema["properties"].get(property).is_some(),
                "missing merged property {property}: {schema}"
            );
        }
        assert!(
            schema["properties"]["nested_union"].get("anyOf").is_some(),
            "nested combinators remain supported and should not be flattened"
        );
        // Flattening `allOf` merges the branch's `required` list into the
        // parent, so `intent` is required here because the fixture's `allOf`
        // branch declares it required — not because the formatter adds it.
        // Removing top-level combinators must not lose that constraint.
        assert_eq!(schema["required"], json!(["action", "intent"]));
    }

    #[test]
    fn format_tools_caps_overlong_descriptions_to_save_tokens() {
        use crate::alphacode_provider_core::tool_description::DEFAULT_TOOL_DESCRIPTION_MAX_CHARS;
        let _env = crate::storage::lock_test_env();

        // A 16 KB outlier (e.g. an inlined swarm prompt) must not be re-sent
        // in full on every request. Short descriptions are unaffected.
        let long = "x".repeat(16 * 1024);
        let tool = ToolDefinition {
            name: "custom".to_string(),
            description: long.clone(),
            input_schema: json!({"type": "object", "properties": {}}),
        };
        let short = ToolDefinition {
            name: "short".to_string(),
            description: "Read a file.".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
        };

        let formatted = format_tools(&[tool, short], false, false);
        assert!(
            formatted[0].description.chars().count() <= DEFAULT_TOOL_DESCRIPTION_MAX_CHARS,
            "over-long description must be capped, got {} chars",
            formatted[0].description.chars().count()
        );
        assert!(
            formatted[0].description.chars().count() < long.chars().count(),
            "capped description must be shorter than the original"
        );
        assert_eq!(formatted[1].description, "Read a file.");

        // OAuth forwarded path applies the same cap.
        let formatted = format_tools(
            &[ToolDefinition {
                name: "custom".to_string(),
                description: long,
                input_schema: json!({"type": "object", "properties": {}}),
            }],
            true,
            false,
        );
        let forwarded = formatted
            .iter()
            .find(|t| t.name == map_tool_name_for_oauth("custom"))
            .expect("forwarded custom tool present");
        assert!(forwarded.description.chars().count() <= DEFAULT_TOOL_DESCRIPTION_MAX_CHARS);
    }

    #[test]
    fn oauth_format_tools_keeps_full_custom_toolset() {
        // Registry includes builtins (remapped) plus extra tools that must survive.
        let registry = vec![
            tool_def("bash"),
            tool_def("read"),
            tool_def("write"),
            tool_def("edit"),
            tool_def("glob"),
            tool_def("grep"),
            tool_def("subagent"),
            tool_def("websearch"),
            tool_def("webfetch"),
            tool_def("browser"),
            tool_def("codesearch"),
            tool_def("memory"),
        ];

        let formatted = format_tools(&registry, true, false);
        let names: Vec<&str> = formatted.iter().map(|t| t.name.as_str()).collect();

        // Curated builtins are present under their OAuth names.
        for builtin in ["Bash", "Read", "Agent", "Write", "Edit", "Glob", "Grep"] {
            assert!(
                names.contains(&builtin),
                "missing builtin {builtin} in {names:?}"
            );
        }
        // The previously-dropped custom tools are now forwarded.
        for custom in ["websearch", "webfetch", "browser", "codesearch", "memory"] {
            assert!(
                names.contains(&custom),
                "custom tool {custom} was dropped on OAuth; got {names:?}"
            );
        }
        // No duplicate Agent/Bash/Read from the registry remap.
        assert_eq!(names.iter().filter(|n| **n == "Agent").count(), 1);
        assert_eq!(names.iter().filter(|n| **n == "Bash").count(), 1);
        assert_eq!(names.iter().filter(|n| **n == "Read").count(), 1);
    }

    #[test]
    fn oauth_format_tools_drops_builtins_missing_from_registry() {
        // subagent and glob no longer exist in the registry, so the curated
        // Agent/Glob builtins must not be advertised (see #572).
        let registry = vec![
            tool_def("bash"),
            tool_def("read"),
            tool_def("write"),
            tool_def("edit"),
            tool_def("alphagrep"),
        ];
        let formatted = format_tools(&registry, true, false);
        let names: Vec<&str> = formatted.iter().map(|t| t.name.as_str()).collect();

        for ghost in ["Agent", "Glob", "Grep", "ScheduleWakeup", "Skill"] {
            assert!(
                !names.contains(&ghost),
                "advertised ghost builtin {ghost} without a backing registry tool: {names:?}"
            );
        }
        for present in ["Bash", "Read", "Write", "Edit", "alphagrep"] {
            assert!(names.contains(&present), "missing {present} in {names:?}");
        }
    }

    #[test]
    fn oauth_format_tools_places_single_cache_breakpoint_on_last_tool() {
        let registry = vec![tool_def("bash"), tool_def("websearch")];
        let formatted = format_tools(&registry, true, false);
        let with_cache: Vec<&str> = formatted
            .iter()
            .filter(|t| t.cache_control.is_some())
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(with_cache.len(), 1, "expected exactly one cache breakpoint");
        assert_eq!(
            formatted.last().map(|t| t.name.as_str()),
            with_cache.first().copied(),
            "cache breakpoint must be on the final tool"
        );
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
    fn anthropic_messages_and_system_strip_controls() {
        let built = format_messages(&dirty_history(), false);
        assert_no_wire_controls(&serde_json::to_string(&built).unwrap());
        let system = build_system_param("sys\0tem", false, false).unwrap();
        assert_no_wire_controls(&serde_json::to_string(&system).unwrap());
    }
}
