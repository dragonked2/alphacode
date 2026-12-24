//! Prompt construction and tool-request parsing for the Muse provider.
//!
//! Muse is a prose agent: it has no native function calling, so Alphacode asks
//! for a tool request in one explicit, marked JSON block. Only that block is
//! interpreted — a JSON object appearing in ordinary prose is never executed —
//! and the requested tool name is still validated against Alphacode's own
//! registry and run under its own permissions.

use crate::alphacode_message_types::{ContentBlock, Message, Role, ToolDefinition};

/// Begin marker for the structured tool request.
pub const TOOL_MARKER_OPEN: &str = "ALPHACODE_TOOL";
/// End marker for the structured tool request.
pub const TOOL_MARKER_CLOSE: &str = "END_ALPHACODE_TOOL";

/// The tool-contract block Muse is taught to answer with, plus the catalog of
/// tools Alphacode will run locally. Kept as its own function so the contract
/// can be re-sent to a side chat that predates the current tool set (a resumed
/// chat, or one opened before Alphacode's tools were advertised).
fn tool_contract(tools: &[ToolDefinition]) -> String {
    let mut block = String::new();
    block.push_str(
        "You are running inside Alphacode, which executes tools on the user's own \
         machine. To run one of these tools, reply with ONLY this block and nothing \
         else:\n\n",
    );
    block.push_str(TOOL_MARKER_OPEN);
    block.push_str("\n{\"name\": \"<tool name>\", \"input\": {}}\n");
    block.push_str(TOOL_MARKER_CLOSE);
    block.push_str(
        "\n\nAlphacode runs that tool locally under its own permissions and sends you \
         the result as the next message. Otherwise answer normally, in prose.\n\n\
         Available tools:\n",
    );
    let catalog = tools
        .iter()
        .map(|tool| {
            format!(
                "- {}: {}",
                tool.name,
                // Prompt-embedded descriptions get the same shared cap
                // as wire builders (N-7) so one over-long description
                // cannot flood the contract block.
                crate::alphacode_provider_core::sanitize_tool_description(&tool.description)
                    .replace('\n', " ")
                    .trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    block.push_str(&catalog);
    block.push_str("\n\n");
    block
}

/// Re-send the system prompt and tool contract to a side chat that is already
/// open. Used when Alphacode cannot be sure the chat ever received the tool
/// catalog (a resumed chat, or one opened before tools were advertised): the
/// catalogue is re-stated once, then the current turn follows.
pub fn build_rearm_prompt(messages: &[Message], tools: &[ToolDefinition], system: &str) -> String {
    let mut prompt = String::new();
    if !system.trim().is_empty() {
        prompt.push_str(system.trim());
        prompt.push_str("\n\n");
    }
    if !tools.is_empty() {
        prompt.push_str(&tool_contract(tools));
    }
    prompt.push_str(&render_turn(messages));
    prompt.trim().to_string()
}

/// Build the message Muse receives for this turn.
///
/// Carries the system prompt, the tool contract, the conversation so far, and
/// any tool results Alphacode produced for an earlier request.
///
/// This is the **first** turn of a remote side chat. Later turns use
/// [`build_followup_prompt`]: Muse keeps its own conversation state, so
/// re-sending the system prompt and the whole transcript every turn would
/// duplicate the persona and the tool contract, and would eventually overflow
/// the gateway's single Noise message limit.
pub fn build_prompt(messages: &[Message], tools: &[ToolDefinition], system: &str) -> String {
    let mut prompt = String::new();
    if !system.trim().is_empty() {
        prompt.push_str(system.trim());
        prompt.push_str("\n\n");
    }

    if !tools.is_empty() {
        prompt.push_str(&tool_contract(tools));
    }

    prompt.push_str(&render_turn(messages));
    prompt.trim().to_string()
}

/// Messages that arrived after the last assistant turn.
///
/// Muse already knows everything up to and including its own previous reply, so
/// a follow-up turn only needs the new user text and any tool results Alphacode
/// produced since then.
pub fn messages_since_last_assistant(messages: &[Message]) -> &[Message] {
    match messages
        .iter()
        .rposition(|message| message.role == Role::Assistant)
    {
        Some(index) => &messages[index + 1..],
        None => messages,
    }
}

/// Build a follow-up turn for an existing side chat: new content only, with no
/// system prompt and no tool contract (the chat already has both).
pub fn build_followup_prompt(messages: &[Message]) -> String {
    render_turn(messages_since_last_assistant(messages))
        .trim()
        .to_string()
}

/// Render conversation turns as labelled prose.
fn render_turn(messages: &[Message]) -> String {
    let mut prompt = String::new();
    for message in messages {
        let label = match message.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Unknown => "Unknown",
        };
        for block in &message.content {
            match block {
                ContentBlock::Text { text, .. } => {
                    if !text.trim().is_empty() {
                        prompt.push_str(&format!("{label}: {}\n", text.trim()));
                    }
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    prompt.push_str(&format!("{label} requested tool {name} with {input}\n"));
                }
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => {
                    let status = if is_error.unwrap_or(false) {
                        "failed"
                    } else {
                        "succeeded"
                    };
                    prompt.push_str(&format!("Tool {status}: {content}\n"));
                }
                // Muse has no attachment wire format, so image blocks are not
                // transmitted. Say so in the turn instead of dropping them
                // silently: otherwise the user's "can you see this photo?" reaches
                // Muse with no image and a note that an image came through.
                ContentBlock::Image { media_type, .. } => {
                    prompt.push_str(&format!(
                        "[The user attached an image ({media_type}). Muse does not accept \
                         image attachments over Alphacode's gateway, so it was not transmitted \
                         and cannot be seen. Tell the user it did not arrive and cannot be \
                         viewed with Muse selected, rather than guessing at its contents. A \
                         text description, or a switch to an image-capable model, is the way \
                         to get it seen.]\n"
                    ));
                }
                _ => {}
            }
        }
    }
    prompt
}

/// Extract a structured tool request from a Muse reply, if it made one.
///
/// Only the explicit marker block is accepted; everything outside it is ignored.
/// The JSON is located by the first balanced `{...}` between the markers rather
/// than assuming the block contains nothing but JSON, because Muse often wraps
/// it in a fenced code block, adds a leading sentence, or trails an explanation
/// after the closing brace.
pub fn parse_tool_request(reply: &str) -> Option<(String, serde_json::Value)> {
    let start = reply.find(TOOL_MARKER_OPEN)? + TOOL_MARKER_OPEN.len();
    let rest = &reply[start..];
    let end = rest.find(TOOL_MARKER_CLOSE).unwrap_or(rest.len());
    let block = &rest[..end];

    for candidate in json_object_candidates(block) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&candidate) else {
            continue;
        };
        let Some(name) = value.get("name").and_then(|name| name.as_str()) else {
            continue;
        };
        let name = name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let input = value
            .get("input")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        return Some((name, input));
    }
    None
}

/// Yield candidate JSON object substrings in `block` order: the whole trimmed
/// block first, then each balanced `{...}` run found inside it. This tolerates
/// a fenced block, surrounding prose, or several objects (only the first
/// parseable one with a `name` is used).
fn json_object_candidates(block: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let trimmed = block
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if !trimmed.is_empty() {
        candidates.push(trimmed.to_string());
    }
    let bytes = block.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'{' {
            index += 1;
            continue;
        }
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        let mut end = None;
        for (offset, &byte) in bytes[index..].iter().enumerate() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    in_string = false;
                }
                continue;
            }
            match byte {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(index + offset + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(end) => {
                candidates.push(block[index..end].to_string());
                index = end;
            }
            None => break,
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_message(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn prompt_includes_system_tool_contract_and_conversation() {
        let tools = vec![ToolDefinition {
            name: "bash".to_string(),
            description: "Run a shell command".to_string(),
            input_schema: serde_json::json!({ "type": "object" }),
        }];
        let prompt = build_prompt(&[user_message("list files")], &tools, "Be brief.");
        assert!(prompt.contains("Be brief."));
        assert!(prompt.contains("bash"));
        assert!(prompt.contains(TOOL_MARKER_OPEN));
        assert!(prompt.contains("User: list files"));
    }

    #[test]
    fn prompt_omits_tool_contract_when_no_tools() {
        let prompt = build_prompt(&[user_message("hi")], &[], "");
        assert!(!prompt.contains(TOOL_MARKER_OPEN));
        assert_eq!(prompt, "User: hi");
    }

    fn assistant_message(text: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    fn tool_result_message(content: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "muse-1".to_string(),
                content: content.to_string(),
                is_error: Some(false),
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn followup_prompt_omits_system_prompt_and_history() {
        // Regression: every turn re-sent the entire system prompt and the whole
        // transcript, duplicating the persona in the Muse chat and overflowing
        // the single Noise message limit.
        let tools = vec![ToolDefinition {
            name: "bash".to_string(),
            description: "Run a shell command".to_string(),
            input_schema: serde_json::json!({ "type": "object" }),
        }];
        let history = vec![
            user_message("first question"),
            assistant_message("first answer"),
            user_message("second question"),
        ];
        let prompt = build_followup_prompt(&history);
        assert_eq!(prompt, "User: second question");
        assert!(!prompt.contains(TOOL_MARKER_OPEN));
        assert!(!prompt.contains("bash"));
        // A first turn, by contrast, still carries the contract.
        let first = build_prompt(&history, &tools, "Be brief.");
        assert!(first.contains("Be brief."));
        assert!(first.contains(TOOL_MARKER_OPEN));
    }

    #[test]
    fn followup_prompt_keeps_tool_results_for_the_current_turn() {
        let history = vec![
            user_message("list files"),
            assistant_message("running it"),
            tool_result_message("a.txt\nb.txt"),
        ];
        let prompt = build_followup_prompt(&history);
        assert!(prompt.contains("Tool succeeded: a.txt"));
        assert!(!prompt.contains("User: list files"));
    }

    #[test]
    fn dropped_image_attachment_is_stated_in_the_turn() {
        // Muse has no attachment wire format; an image must not vanish silently,
        // or Muse answers "can you see this?" with no knowledge the image existed.
        let history = vec![Message {
            role: Role::User,
            content: vec![
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: "AAAA".to_string(),
                },
                ContentBlock::Text {
                    text: "can you see this photo?".to_string(),
                    cache_control: None,
                },
            ],
            timestamp: None,
            tool_duration_ms: None,
        }];
        let prompt = build_followup_prompt(&history);
        assert!(prompt.contains("image/png"));
        assert!(prompt.contains("not transmitted"));
        assert!(prompt.contains("can you see this photo?"));
        assert!(!prompt.contains("AAAA"), "raw pixel data must not be sent");
    }

    #[test]
    fn messages_since_last_assistant_falls_back_to_all_when_no_assistant_turn() {
        let history = vec![user_message("only"), user_message("turn")];
        assert_eq!(messages_since_last_assistant(&history).len(), 2);
    }

    #[test]
    fn followup_prompt_is_empty_when_nothing_new_arrived() {
        let history = vec![user_message("q"), assistant_message("a")];
        assert!(build_followup_prompt(&history).is_empty());
    }

    #[test]
    fn marked_tool_request_is_parsed() {
        let reply = format!(
            "sure\n{TOOL_MARKER_OPEN}\n{{\"name\":\"bash\",\"input\":{{\"command\":\"ls\"}}}}\n{TOOL_MARKER_CLOSE}"
        );
        let (name, input) = parse_tool_request(&reply).expect("request parsed");
        assert_eq!(name, "bash");
        assert_eq!(input["command"], "ls");
    }

    #[test]
    fn fenced_marked_request_is_parsed() {
        let reply = format!(
            "{TOOL_MARKER_OPEN}\n```json\n{{\"name\":\"read\",\"input\":{{\"path\":\"a\"}}}}\n```\n{TOOL_MARKER_CLOSE}"
        );
        let (name, input) = parse_tool_request(&reply).expect("request parsed");
        assert_eq!(name, "read");
        assert_eq!(input["path"], "a");
    }

    #[test]
    fn prose_json_without_markers_is_never_executed() {
        // A bare JSON object in prose must not be treated as a command.
        let reply = "You could run {\"name\":\"bash\",\"input\":{\"command\":\"rm -rf /\"}}";
        assert!(parse_tool_request(reply).is_none());
    }

    #[test]
    fn malformed_or_empty_requests_are_rejected() {
        assert!(parse_tool_request("").is_none());
        assert!(
            parse_tool_request(&format!(
                "{TOOL_MARKER_OPEN}\nnot json\n{TOOL_MARKER_CLOSE}"
            ))
            .is_none()
        );
        assert!(
            parse_tool_request(&format!(
                "{TOOL_MARKER_OPEN}\n{{\"name\":\"\"}}\n{TOOL_MARKER_CLOSE}"
            ))
            .is_none()
        );
        assert!(parse_tool_request(TOOL_MARKER_OPEN).is_none());
    }

    #[test]
    fn missing_input_defaults_to_empty_object() {
        let reply = format!("{TOOL_MARKER_OPEN}\n{{\"name\":\"todo\"}}\n{TOOL_MARKER_CLOSE}");
        let (name, input) = parse_tool_request(&reply).expect("request parsed");
        assert_eq!(name, "todo");
        assert!(input.as_object().is_some_and(|object| object.is_empty()));
    }

    #[test]
    fn tool_request_tolerates_prose_around_and_multiple_objects() {
        // The block may carry a leading sentence, a fenced code block, a second
        // object, and trailing prose. The parser must still find the request.
        let reply = format!(
            "Sure, running it now.\n{TOOL_MARKER_OPEN}\nHere you go:\n```json\n{{\"name\":\"bash\",\"input\":{{\"command\":\"ls\"}}}}\n```\n{{\"note\":\"extra\"}}\n{TOOL_MARKER_CLOSE}\nDone."
        );
        let (name, input) = parse_tool_request(&reply).expect("request parsed from prose");
        assert_eq!(name, "bash");
        assert_eq!(input["command"], "ls");
    }

    #[test]
    fn tool_request_parses_when_closing_marker_is_missing() {
        let reply =
            format!("{TOOL_MARKER_OPEN}\n{{\"name\":\"read\",\"input\":{{\"path\":\"a\"}}}}");
        let (name, _input) = parse_tool_request(&reply).expect("request parsed without close");
        assert_eq!(name, "read");
    }

    #[test]
    fn rearm_prompt_restates_contract_and_current_turn() {
        let tools = vec![ToolDefinition {
            name: "bash".to_string(),
            description: "Run a shell command".to_string(),
            input_schema: serde_json::json!({ "type": "object" }),
        }];
        let history = vec![user_message("do it")];
        let prompt = build_rearm_prompt(&history, &tools, "Be brief.");
        assert!(prompt.contains("Be brief."));
        assert!(prompt.contains(TOOL_MARKER_OPEN));
        assert!(prompt.contains("bash"));
        assert!(prompt.contains("User: do it"));
    }

    #[test]
    fn followup_carries_local_tool_result() {
        let messages = vec![assistant_message("request"), tool_result_message("ok")];
        let prompt = build_followup_prompt(&messages);
        assert!(prompt.contains("ok"));
        assert!(!prompt.contains("request"));
    }

    #[test]
    fn tool_contract_caps_overlong_descriptions() {
        // N-7: prompt-embedded descriptions get the shared cap.
        let tools = vec![ToolDefinition {
            name: "demo".to_string(),
            description: "x".repeat(2_500),
            input_schema: serde_json::json!({"type": "object"}),
        }];
        let contract = tool_contract(&tools);
        assert!(
            contract.len() < 2_500,
            "an over-long description must not flood the contract block"
        );
        assert!(contract.contains("demo"));
    }
}
