use super::websocket_health::{
    contains_ascii_case_insensitive, is_structured_response_event, is_websocket_fallback_notice,
};
use crate::alphacode_message_types::{StreamEvent, sanitize_tool_id};
use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use bytes::Bytes;
use futures::Stream;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context as TaskContext, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

static FALLBACK_TOOL_CALL_COUNTER: AtomicU64 = AtomicU64::new(1);
static RECOVERED_TEXT_WRAPPED_TOOL_CALLS: AtomicU64 = AtomicU64::new(0);
static NORMALIZED_NULL_TOOL_ARGUMENTS: AtomicU64 = AtomicU64::new(0);

fn truncated_stream_payload_context(data: &str) -> String {
    // Avoid allocating a full `replace()` copy for the common case (no newline).
    let trimmed = data.trim();
    if trimmed.contains('\n') {
        crate::alphacode_core::util::truncate_str(&trimmed.replace("\n", "\\n"), 240).to_string()
    } else {
        crate::alphacode_core::util::truncate_str(trimmed, 240).to_string()
    }
}

fn extract_error_with_retry(
    response: &Option<Value>,
    top_level_error: &Option<Value>,
) -> (String, Option<u64>) {
    let error = response
        .as_ref()
        .and_then(|r| r.get("error"))
        .or(top_level_error.as_ref());

    let error = match error {
        Some(e) => e,
        None => {
            if let Some(resp) = response.as_ref()
                && let Some(msg) = resp
                    .get("status_message")
                    .or_else(|| resp.get("message"))
                    .and_then(|v| v.as_str())
            {
                return (msg.to_string(), None);
            }
            return (
                "OpenAI response stream error (no error details)".to_string(),
                None,
            );
        }
    };

    let message = error
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("OpenAI response stream error (unknown)")
        .to_string();
    let error_type = error.get("type").and_then(|v| v.as_str());
    let code = error.get("code").and_then(|v| v.as_str());

    let message_lower = message.to_lowercase();
    let message = match (error_type, code) {
        (Some(error_type), Some(code))
            if !message_lower.contains(&error_type.to_lowercase())
                && !message_lower.contains(&code.to_lowercase()) =>
        {
            format!("{} ({}): {}", error_type, code, message)
        }
        (Some(error_type), _) if !message_lower.contains(&error_type.to_lowercase()) => {
            format!("{}: {}", error_type, message)
        }
        (_, Some(code)) if !message_lower.contains(&code.to_lowercase()) => {
            format!("{}: {}", code, message)
        }
        _ => message,
    };

    let retry_after = error
        .get("retry_after")
        .and_then(|v| v.as_u64())
        .or_else(|| {
            response
                .as_ref()
                .and_then(|r| r.get("retry_after"))
                .and_then(|v| v.as_u64())
        });

    (message, retry_after)
}
pub fn parse_text_wrapped_tool_call(text: &str) -> Option<(String, String, String, String)> {
    let marker = "to=functions.";
    let marker_idx = text.find(marker)?;
    let after_marker = &text[marker_idx + marker.len()..];

    let mut tool_name_end = 0usize;
    for (idx, ch) in after_marker.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            tool_name_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if tool_name_end == 0 {
        return None;
    }

    let tool_name = after_marker[..tool_name_end].to_string();
    let remaining = &after_marker[tool_name_end..];
    // PERF: cap brace attempts — the old loop ran a full JSON deserializer at
    // *every* `{` position (O(n^2) on tool args with many braces). Most real
    // calls have the JSON at the first or last brace; trying a bounded window
    // from both ends preserves accuracy while bounding worst-case work.
    const MAX_BRACE_ATTEMPTS: usize = 8;
    let brace_positions: Vec<usize> = remaining
        .char_indices()
        .filter(|(_, ch)| *ch == '{')
        .map(|(idx, _)| idx)
        .collect();
    if brace_positions.is_empty() {
        return None;
    }
    // Build a small candidate set: first N + last N positions (deduped).
    let mut candidates: Vec<usize> =
        Vec::with_capacity(MAX_BRACE_ATTEMPTS.min(brace_positions.len()));
    for &pos in brace_positions.iter().take(MAX_BRACE_ATTEMPTS / 2) {
        candidates.push(pos);
    }
    for &pos in brace_positions.iter().rev().take(MAX_BRACE_ATTEMPTS / 2) {
        if !candidates.contains(&pos) {
            candidates.push(pos);
        }
    }
    // If the JSON is small, also ensure we didn't miss a middle position by
    // falling back to a full scan only for short payloads (<2KB).
    if brace_positions.len() <= MAX_BRACE_ATTEMPTS {
        candidates = brace_positions;
    }
    let mut fallback: Option<(String, String, String, String)> = None;
    for brace_idx in candidates {
        let slice = &remaining[brace_idx..];
        let mut stream = serde_json::Deserializer::from_str(slice).into_iter::<Value>();
        let parsed = match stream.next() {
            Some(Ok(value)) => value,
            Some(Err(_)) => continue,
            None => continue,
        };
        let consumed = stream.byte_offset();
        if !parsed.is_object() {
            continue;
        }

        let prefix = text[..marker_idx].trim_end().to_string();
        let suffix = remaining[brace_idx + consumed..].trim().to_string();
        let args = serde_json::to_string(&parsed).ok()?;
        if suffix.is_empty() {
            return Some((prefix, tool_name.clone(), args, suffix));
        }
        if fallback.is_none() {
            fallback = Some((prefix, tool_name.clone(), args, suffix));
        }
    }

    fallback
}

fn stream_text_or_recovered_tool_call(
    text: &str,
    pending: &mut VecDeque<StreamEvent>,
) -> Option<StreamEvent> {
    if text.is_empty() {
        return None;
    }

    if let Some((prefix, tool_name, arguments, suffix)) = parse_text_wrapped_tool_call(text) {
        let total = RECOVERED_TEXT_WRAPPED_TOOL_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
        crate::alphacode_logging::warn(&format!(
            "[openai] Recovered text-wrapped tool call for '{}' (total={})",
            tool_name, total
        ));
        let suffix = sanitize_recovered_tool_suffix(&suffix);
        if !prefix.is_empty() {
            pending.push_back(StreamEvent::TextDelta(prefix));
        }
        pending.push_back(StreamEvent::ToolUseStart {
            id: format!(
                "fallback_text_call_{}",
                FALLBACK_TOOL_CALL_COUNTER.fetch_add(1, Ordering::Relaxed)
            ),
            name: tool_name,
        });
        pending.push_back(StreamEvent::ToolInputDelta(arguments));
        pending.push_back(StreamEvent::ToolUseEnd);
        if !suffix.is_empty() {
            pending.push_back(StreamEvent::TextDelta(suffix));
        }
        return pending.pop_front();
    }

    Some(StreamEvent::TextDelta(text.to_string()))
}

/// Extract a `StreamEvent::Error` from a JSON payload that failed to parse as
/// a `ResponseSseEvent` — typically a provider/proxy error envelope without a
/// top-level `type` field (e.g. `{"error": {"message","type","code"}}` or
/// `{"error": "plain message"}`). Returns `None` when the payload carries no
/// recognizable error, so genuinely malformed chunks are still skipped.
fn error_event_from_unshaped_payload(data: &str) -> Option<StreamEvent> {
    let value: Value = serde_json::from_str(data.trim()).ok()?;
    let error = value.get("error")?;
    if let Some(message) = error.as_str() {
        if message.trim().is_empty() {
            return None;
        }
        return Some(StreamEvent::Error {
            message: message.to_string(),
            retry_after_secs: None,
        });
    }
    if let Some(obj) = error.as_object() {
        let message = obj
            .get("message")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("OpenAI response stream error (unknown)");
        // Enrich with type/code when present, mirroring extract_error_with_retry.
        let error_type = obj.get("type").and_then(|v| v.as_str());
        let code = obj.get("code").and_then(|v| v.as_str());
        let message_lower = message.to_lowercase();
        let message = match (error_type, code) {
            (Some(t), Some(c))
                if !message_lower.contains(&t.to_lowercase())
                    && !message_lower.contains(&c.to_lowercase()) =>
            {
                format!("{t} ({c}): {message}")
            }
            (Some(t), _) if !message_lower.contains(&t.to_lowercase()) => {
                format!("{t}: {message}")
            }
            (_, Some(c)) if !message_lower.contains(&c.to_lowercase()) => {
                format!("{c}: {message}")
            }
            _ => message.to_string(),
        };
        let retry_after_secs = obj
            .get("retry_after")
            .and_then(|v| v.as_u64())
            .or_else(|| value.get("retry_after").and_then(|v| v.as_u64()));
        // Avoid surfacing empty/placeholder errors as fatal stream errors.
        if message.trim().is_empty() {
            return None;
        }
        return Some(StreamEvent::Error {
            message,
            retry_after_secs,
        });
    }
    None
}

fn sanitize_recovered_tool_suffix(suffix: &str) -> String {
    let trimmed = suffix.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let normalized = trimmed.trim_start_matches('"');

    if normalized.starts_with(",\"item_id\"")
        || normalized.starts_with(",\"output_index\"")
        || normalized.starts_with(",\"sequence_number\"")
        || normalized.starts_with(",\"call_id\"")
        || normalized.starts_with(",\"type\":\"response.")
        || (normalized.starts_with(',')
            && normalized.contains("\"item_id\"")
            && (normalized.contains("\"output_index\"")
                || normalized.contains("\"sequence_number\"")))
    {
        return String::new();
    }

    suffix.to_string()
}

#[derive(Deserialize, Debug)]
struct ResponseSseEvent {
    #[serde(rename = "type")]
    kind: String,
    item: Option<Value>,
    delta: Option<String>,
    item_id: Option<String>,
    call_id: Option<String>,
    name: Option<String>,
    arguments: Option<String>,
    response: Option<Value>,
    error: Option<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct StreamingToolCallState {
    call_id: Option<String>,
    name: Option<String>,
    arguments: String,
}

fn normalize_openai_tool_arguments(raw_arguments: String) -> String {
    let trimmed = raw_arguments.trim();
    if trimmed.is_empty() || trimmed == "null" {
        let total = NORMALIZED_NULL_TOOL_ARGUMENTS.fetch_add(1, Ordering::Relaxed) + 1;
        crate::alphacode_logging::warn(&format!(
            "[openai] Normalized empty/null tool arguments to empty object (total={})",
            total
        ));
        "{}".to_string()
    } else {
        raw_arguments
    }
}

fn streaming_tool_item_id(item: &Value) -> Option<String> {
    item.get("id")
        .and_then(|v| v.as_str())
        .or_else(|| item.get("item_id").and_then(|v| v.as_str()))
        .map(|id| id.to_string())
}

fn stream_tool_call_from_state(
    item_id: Option<String>,
    mut state: StreamingToolCallState,
    pending: &mut VecDeque<StreamEvent>,
) -> Option<StreamEvent> {
    let tool_name = state.name.take().filter(|name| !name.is_empty())?;
    let raw_call_id = state
        .call_id
        .take()
        .filter(|id| !id.is_empty())
        .or(item_id)
        .unwrap_or_else(|| {
            format!(
                "fallback_text_call_{}",
                FALLBACK_TOOL_CALL_COUNTER.fetch_add(1, Ordering::Relaxed)
            )
        });
    let call_id = sanitize_tool_id(&raw_call_id);
    let arguments = normalize_openai_tool_arguments(if state.arguments.is_empty() {
        "{}".to_string()
    } else {
        state.arguments
    });

    pending.push_back(StreamEvent::ToolUseStart {
        id: call_id,
        name: tool_name,
    });
    pending.push_back(StreamEvent::ToolInputDelta(arguments));
    pending.push_back(StreamEvent::ToolUseEnd);
    pending.pop_front()
}

pub fn parse_openai_response_event(
    data: &str,
    saw_text_delta: &mut bool,
    streaming_tool_calls: &mut HashMap<String, StreamingToolCallState>,
    completed_tool_items: &mut HashSet<String>,
    pending: &mut VecDeque<StreamEvent>,
) -> Option<StreamEvent> {
    if data == "[DONE]" {
        return Some(StreamEvent::MessageEnd { stop_reason: None });
    }

    if is_websocket_fallback_notice(data) {
        crate::alphacode_logging::warn(&format!("OpenAI stream transport notice: {}", data.trim()));
        return None;
    }

    if contains_ascii_case_insensitive(data, "stream disconnected before completion")
        && !is_structured_response_event(data)
    {
        return Some(StreamEvent::Error {
            message: data.to_string(),
            retry_after_secs: None,
        });
    }

    let event: ResponseSseEvent = match serde_json::from_str(data) {
        Ok(parsed) => parsed,
        Err(error) => {
            // A provider/proxy error payload rarely matches the Responses SSE
            // shape (e.g. `{"error": {"message": ...}}` has no top-level
            // `type`). Dropping it here used to hang the turn forever waiting
            // for a completion that never comes. Surface it as an Error event
            // so the agent loop can retry/report instead of stalling.
            if let Some(err_event) = error_event_from_unshaped_payload(data) {
                return Some(err_event);
            }
            crate::alphacode_logging::warn(&format!(
                "OpenAI SSE JSON parse failed: {} payload={}",
                error,
                truncated_stream_payload_context(data)
            ));
            return None;
        }
    };

    match event.kind.as_str() {
        "response.output_text.delta" => {
            if let Some(delta) = event.delta {
                *saw_text_delta = true;
                return stream_text_or_recovered_tool_call(&delta, pending);
            }
        }
        "response.reasoning.delta" | "response.reasoning_summary_text.delta" => {
            if let Some(delta) = event.delta {
                return Some(StreamEvent::ThinkingDelta(delta));
            }
        }
        "response.reasoning.done" | "response.output_item.added" => {
            if let Some(item) = &event.item {
                if item.get("type").and_then(|v| v.as_str()) == Some("reasoning") {
                    return Some(StreamEvent::ThinkingStart);
                }
                if matches!(
                    item.get("type").and_then(|v| v.as_str()),
                    Some("function_call") | Some("custom_tool_call")
                ) && let Some(item_id) = streaming_tool_item_id(item)
                {
                    let state = streaming_tool_calls.entry(item_id.clone()).or_default();
                    state.call_id = item
                        .get("call_id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| state.call_id.clone());
                    state.name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .or_else(|| state.name.clone());
                    if let Some(arguments) = item
                        .get("arguments")
                        .and_then(|v| v.as_str())
                        .or_else(|| item.get("input").and_then(|v| v.as_str()))
                    {
                        state.arguments = arguments.to_string();
                    } else if let Some(input) = item.get("input")
                        && (input.is_object() || input.is_array())
                    {
                        state.arguments = input.to_string();
                    }
                }
            }
        }
        "response.function_call_arguments.delta" => {
            if let Some(item_id) = event.item_id {
                let state = streaming_tool_calls.entry(item_id.clone()).or_default();
                if let Some(call_id) = event.call_id {
                    state.call_id = Some(call_id);
                }
                if let Some(name) = event.name {
                    state.name = Some(name);
                }
                if let Some(delta) = event.delta
                    && let Err(message) = crate::alphacode_provider_core::push_capped_tool_argument(
                        &mut state.arguments,
                        &delta,
                    )
                {
                    streaming_tool_calls.remove(&item_id);
                    return Some(StreamEvent::Error {
                        message,
                        retry_after_secs: None,
                    });
                }
            }
        }
        "response.function_call_arguments.done" => {
            if let Some(item_id) = event.item_id {
                let mut state = streaming_tool_calls.remove(&item_id).unwrap_or_default();
                if let Some(call_id) = event.call_id {
                    state.call_id = Some(call_id);
                }
                if let Some(name) = event.name {
                    state.name = Some(name);
                }
                if let Some(arguments) = event.arguments {
                    state.arguments = arguments;
                }
                if let Some(tool_event) =
                    stream_tool_call_from_state(Some(item_id.clone()), state.clone(), pending)
                {
                    completed_tool_items.insert(item_id);
                    return Some(tool_event);
                }
                streaming_tool_calls.insert(item_id, state);
            }
        }
        "response.output_item.done" => {
            if let Some(item) = event.item {
                if let Some(item_id) = streaming_tool_item_id(&item)
                    && matches!(
                        item.get("type").and_then(|v| v.as_str()),
                        Some("function_call") | Some("custom_tool_call")
                    )
                {
                    streaming_tool_calls.remove(&item_id);
                    if completed_tool_items.remove(&item_id) {
                        return None;
                    }
                }
                if let Some(event) = handle_openai_output_item(item, saw_text_delta, pending) {
                    return Some(event);
                }
            }
        }
        "response.incomplete" => {
            // Incomplete (e.g. max_output_tokens) with tool calls still
            // accumulating: those arguments are truncated and must never
            // be executed as if complete.
            if !streaming_tool_calls.is_empty() {
                streaming_tool_calls.clear();
                return Some(StreamEvent::Error {
                    message: "OpenAI response incomplete with unfinished tool calls;                               the partial tool calls were dropped, not executed"
                        .into(),
                    retry_after_secs: None,
                });
            }
            let stop_reason = event
                .response
                .as_ref()
                .and_then(extract_stop_reason_from_response)
                .or_else(|| Some("incomplete".to_string()));
            if let Some(response) = event.response
                && let Some(usage_event) = extract_usage_from_response(&response)
            {
                pending.push_back(usage_event);
            }
            pending.push_back(StreamEvent::MessageEnd { stop_reason });
            return pending.pop_front();
        }
        "response.completed" => {
            if !streaming_tool_calls.is_empty() {
                return Some(StreamEvent::Error {
                    message: "OpenAI response completed with unfinished tool calls".into(),
                    retry_after_secs: None,
                });
            }
            let stop_reason = event
                .response
                .as_ref()
                .and_then(extract_stop_reason_from_response);
            if let Some(response) = event.response
                && let Some(usage_event) = extract_usage_from_response(&response)
            {
                pending.push_back(usage_event);
            }
            pending.push_back(StreamEvent::MessageEnd { stop_reason });
            return pending.pop_front();
        }
        "response.failed" | "response.error" | "error" => {
            crate::alphacode_logging::warn(&format!(
                "OpenAI stream error event (type={}): response={:?}, error={:?}",
                event.kind, event.response, event.error
            ));
            let (message, retry_after_secs) =
                extract_error_with_retry(&event.response, &event.error);
            return Some(StreamEvent::Error {
                message,
                retry_after_secs,
            });
        }
        _ => {}
    }

    None
}

fn extract_last_assistant_message_phase(response: &Value) -> Option<String> {
    let output = response.get("output")?.as_array()?;
    output.iter().rev().find_map(|item| {
        if item.get("type").and_then(|v| v.as_str()) != Some("message") {
            return None;
        }
        if item.get("role").and_then(|v| v.as_str()) != Some("assistant") {
            return None;
        }
        item.get("phase")
            .and_then(|v| v.as_str())
            .map(|phase| phase.to_string())
    })
}

fn extract_stop_reason_from_response(response: &Value) -> Option<String> {
    let status = response.get("status").and_then(|v| v.as_str());
    if status == Some("completed") {
        if extract_last_assistant_message_phase(response).as_deref() == Some("commentary") {
            return Some("commentary".to_string());
        }
        return None;
    }

    let incomplete_reason = response
        .get("incomplete_details")
        .and_then(|v| v.get("reason"))
        .and_then(|v| v.as_str());

    if let Some(reason) = incomplete_reason {
        return Some(reason.to_string());
    }

    status
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
}

pub fn handle_openai_output_item(
    item: Value,
    saw_text_delta: &mut bool,
    pending: &mut VecDeque<StreamEvent>,
) -> Option<StreamEvent> {
    let item_type = item.get("type")?.as_str()?;
    match item_type {
        "compaction" => {
            let encrypted_content = item
                .get("encrypted_content")
                .and_then(|v| v.as_str())
                .map(|value| value.to_string())?;
            return Some(StreamEvent::Compaction {
                trigger: "openai_native_auto".to_string(),
                pre_tokens: None,
                openai_encrypted_content: Some(encrypted_content),
            });
        }
        "function_call" | "custom_tool_call" => {
            let call_id = item
                .get("call_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let raw_arguments = item
                .get("arguments")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .or_else(|| {
                    item.get("input").and_then(|v| {
                        if v.is_object() || v.is_array() {
                            Some(v.to_string())
                        } else {
                            v.as_str().map(|s| s.to_string())
                        }
                    })
                })
                .unwrap_or_else(|| "{}".to_string());
            let arguments = normalize_openai_tool_arguments(raw_arguments);

            pending.push_back(StreamEvent::ToolUseStart {
                id: call_id.clone(),
                name,
            });
            pending.push_back(StreamEvent::ToolInputDelta(arguments));
            pending.push_back(StreamEvent::ToolUseEnd);
            return pending.pop_front();
        }
        "image_generation_call" => {
            if let Some(event) = handle_openai_image_generation_item(&item, pending) {
                return Some(event);
            }
        }
        "message" => {
            if *saw_text_delta {
                return None;
            }
            let mut text = String::new();
            if let Some(content) = item.get("content").and_then(|v| v.as_array()) {
                for entry in content {
                    let entry_type = entry.get("type").and_then(|v| v.as_str());
                    if matches!(entry_type, Some("output_text") | Some("text"))
                        && let Some(t) = entry.get("text").and_then(|v| v.as_str())
                    {
                        text.push_str(t);
                    }
                }
            }
            return stream_text_or_recovered_tool_call(&text, pending);
        }
        "reasoning" => {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let mut summary = Vec::new();
            if let Some(summary_arr) = item.get("summary").and_then(|v| v.as_array()) {
                for summary_item in summary_arr {
                    if summary_item.get("type").and_then(|v| v.as_str()) == Some("summary_text")
                        && let Some(text) = summary_item.get("text").and_then(|v| v.as_str())
                    {
                        summary.push(text.to_string());
                    }
                }
            }
            let encrypted_content = item
                .get("encrypted_content")
                .and_then(|v| v.as_str())
                .map(|value| value.to_string());
            let status = item
                .get("status")
                .and_then(|v| v.as_str())
                .map(|value| value.to_string());

            if !id.is_empty() && (encrypted_content.is_some() || !summary.is_empty()) {
                pending.push_back(StreamEvent::OpenAIReasoning {
                    id,
                    summary: summary.clone(),
                    encrypted_content,
                    status,
                });
            }

            if !summary.is_empty() {
                pending.push_back(StreamEvent::ThinkingStart);
                pending.push_back(StreamEvent::ThinkingDelta(summary.join("\n")));
                pending.push_back(StreamEvent::ThinkingEnd);
                return pending.pop_front();
            }
            return pending.pop_front();
        }
        _ => {}
    }

    None
}

fn handle_openai_image_generation_item(
    item: &Value,
    pending: &mut VecDeque<StreamEvent>,
) -> Option<StreamEvent> {
    let result_b64 = item.get("result")?.as_str()?;
    if result_b64.is_empty() {
        return None;
    }

    let image_bytes = match BASE64_STANDARD.decode(result_b64) {
        Ok(bytes) => bytes,
        Err(err) => {
            crate::alphacode_logging::warn(&format!(
                "OpenAI image_generation_call returned invalid base64: {}",
                err
            ));
            return Some(StreamEvent::TextDelta(
                "\n[Generated image received, but Alphacode could not decode it.]\n".to_string(),
            ));
        }
    };

    let output_format = item
        .get("output_format")
        .and_then(|v| v.as_str())
        .unwrap_or("png");
    let extension = match output_format {
        "jpeg" | "jpg" => "jpg",
        "webp" => "webp",
        _ => "png",
    };
    let item_id = item.get("id").and_then(|v| v.as_str()).unwrap_or("image");
    let safe_id: String = item_id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(80)
        .collect();
    let safe_id = if safe_id.is_empty() {
        "image".to_string()
    } else {
        safe_id
    };
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let dir = std::env::current_dir()
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(".alphacode")
        .join("generated-images");
    if let Err(err) = std::fs::create_dir_all(&dir) {
        crate::alphacode_logging::warn(&format!(
            "Failed to create OpenAI generated image directory: {}",
            err
        ));
        return Some(StreamEvent::TextDelta(format!(
            "\n[Generated image received ({} bytes), but Alphacode could not save it.]\n",
            image_bytes.len()
        )));
    }

    let filename = format!("{}-{}.{}", timestamp_ms, safe_id, extension);
    let path = dir.join(filename);
    if let Err(err) = std::fs::write(&path, image_bytes) {
        crate::alphacode_logging::warn(&format!("Failed to save OpenAI generated image: {}", err));
        return Some(StreamEvent::TextDelta(
            "\n[Generated image received, but Alphacode could not save it.]\n".to_string(),
        ));
    }

    let metadata_path = path.with_extension("json");
    let mut response_item = item.clone();
    if let Some(object) = response_item.as_object_mut() {
        object.remove("result");
    }
    let revised_prompt = item
        .get("revised_prompt")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let metadata = serde_json::json!({
        "schema_version": 1,
        "provider": "openai",
        "native_tool": "image_generation",
        "id": item_id,
        "status": item.get("status").and_then(|v| v.as_str()),
        "created_at_unix_ms": timestamp_ms,
        "image_path": path.display().to_string(),
        "output_format": output_format,
        "byte_count": std::fs::metadata(&path).map(|m| m.len()).unwrap_or_default(),
        "revised_prompt": revised_prompt,
        "response_item": response_item,
    });
    let metadata_path_string = match serde_json::to_vec_pretty(&metadata).ok().and_then(|bytes| {
        std::fs::write(&metadata_path, bytes)
            .ok()
            .map(|_| metadata_path.clone())
    }) {
        Some(path) => Some(path.display().to_string()),
        None => {
            crate::alphacode_logging::warn("Failed to save OpenAI generated image metadata");
            None
        }
    };

    let mut markdown = format!(
        "\n![Generated image]({})\n\nGenerated image saved to `{}`.",
        path.display(),
        path.display()
    );
    if let Some(metadata_path) = metadata_path_string.as_deref() {
        markdown.push_str(&format!("\nMetadata saved to `{}`.", metadata_path));
    }
    markdown.push('\n');

    pending.push_back(StreamEvent::TextDelta(markdown));

    Some(StreamEvent::GeneratedImage {
        id: item_id.to_string(),
        path: path.display().to_string(),
        metadata_path: metadata_path_string,
        output_format: output_format.to_string(),
        revised_prompt,
    })
}

pub struct OpenAIResponsesStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    buffer_start: usize,
    buffer_scan: usize,
    /// Carries incomplete multi-byte UTF-8 sequences across chunk boundaries
    /// so split CJK characters are not dropped (#609).
    utf8: crate::alphacode_core::util::Utf8StreamDecoder,
    pending: VecDeque<StreamEvent>,
    saw_text_delta: bool,
    streaming_tool_calls: HashMap<String, StreamingToolCallState>,
    completed_tool_items: HashSet<String>,
    /// Malformed frames dropped so far; past `MAX_MALFORMED_SSE_EVENTS`
    /// the stream errors instead of spinning on garbage inside
    /// `poll_next`, where the caller's idle timeout can never fire.
    malformed_events: usize,
    terminated: bool,
}

impl OpenAIResponsesStream {
    pub fn new(stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static) -> Self {
        Self {
            inner: Box::pin(stream),
            buffer: String::new(),
            buffer_start: 0,
            buffer_scan: 0,
            utf8: crate::alphacode_core::util::Utf8StreamDecoder::new(),
            pending: VecDeque::new(),
            saw_text_delta: false,
            streaming_tool_calls: HashMap::new(),
            completed_tool_items: HashSet::new(),
            malformed_events: 0,
            terminated: false,
        }
    }

    fn parse_next_event(&mut self) -> Option<StreamEvent> {
        if let Some(event) = self.pending.pop_front() {
            return Some(event);
        }
        if self.terminated {
            return None;
        }

        // Bound non-yielding frames per call (see the chat-style parser):
        // yield liveness rather than spin inside `poll_next`.
        let mut frames_without_event = 0usize;
        while let Some((end, next)) = crate::alphacode_core::util::sse_frame_end(
            &self.buffer,
            self.buffer_start,
            &mut self.buffer_scan,
        ) {
            frames_without_event += 1;
            if frames_without_event > 128 {
                return Some(StreamEvent::ConnectionPhase {
                    phase: crate::alphacode_message_types::ConnectionPhase::Streaming,
                });
            }
            let frame = &self.buffer[self.buffer_start..end];
            self.buffer_start = next;
            self.buffer_scan = next;
            let mut data_lines = frame
                .lines()
                .filter_map(crate::alphacode_core::util::sse_data_line);
            let Some(first) = data_lines.next() else {
                if frame.lines().any(|line| line.starts_with(':')) {
                    return Some(StreamEvent::ConnectionPhase {
                        phase: crate::alphacode_message_types::ConnectionPhase::Streaming,
                    });
                }
                continue;
            };

            let data_owned;
            let data: &str = if let Some(second) = data_lines.next() {
                let mut joined = String::with_capacity(first.len() + second.len() + 1);
                joined.push_str(first);
                joined.push('\n');
                joined.push_str(second);
                for line in data_lines {
                    joined.push('\n');
                    joined.push_str(line);
                }
                data_owned = joined;
                &data_owned
            } else {
                first
            };
            // Count frames that are not JSON at all as malformed (the
            // event parser drops them); valid-but-unhandled event types
            // are not malformed and are bounded by the frame bound above.
            if data.trim() != "[DONE]" && serde_json::from_str::<Value>(data).is_err() {
                self.malformed_events += 1;
                if self.malformed_events > crate::alphacode_provider_core::MAX_MALFORMED_SSE_EVENTS
                {
                    self.terminated = true;
                    return Some(StreamEvent::Error {
                        message: format!(
                            "Stream exceeded the malformed SSE event limit ({} > {})",
                            self.malformed_events,
                            crate::alphacode_provider_core::MAX_MALFORMED_SSE_EVENTS
                        ),
                        retry_after_secs: None,
                    });
                }
            }
            if let Some(event) = parse_openai_response_event(
                data,
                &mut self.saw_text_delta,
                &mut self.streaming_tool_calls,
                &mut self.completed_tool_items,
                &mut self.pending,
            ) {
                return Some(event);
            }
        }

        None
    }
}

fn extract_cached_input_tokens(usage: &Value) -> Option<u64> {
    usage
        .get("input_tokens_details")
        .or_else(|| usage.get("prompt_tokens_details"))
        .and_then(|details| details.get("cached_tokens"))
        .and_then(|v| v.as_u64())
}

fn extract_usage_from_response(response: &Value) -> Option<StreamEvent> {
    let usage = response.get("usage")?;
    let input_tokens = usage.get("input_tokens").and_then(|v| v.as_u64());
    let output_tokens = usage.get("output_tokens").and_then(|v| v.as_u64());
    let cache_read_input_tokens = extract_cached_input_tokens(usage);
    if input_tokens.is_some() || output_tokens.is_some() || cache_read_input_tokens.is_some() {
        Some(StreamEvent::TokenUsage {
            input_tokens,
            output_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens: None,
        })
    } else {
        None
    }
}

impl Stream for OpenAIResponsesStream {
    type Item = Result<StreamEvent>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Some(event) = self.parse_next_event() {
                return Poll::Ready(Some(Ok(event)));
            }

            match self.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => {
                    let stream = self.as_mut().get_mut();
                    let start = stream.buffer_start;
                    if start > 0 && start >= stream.buffer.len() / 2 {
                        stream.buffer.drain(..start);
                        stream.buffer_start = 0;
                        stream.buffer_scan -= start;
                    }
                    stream.utf8.decode_into(&bytes, &mut stream.buffer);
                    // Cap the incomplete-event remainder (audit W-01): a
                    // delimiter-free trickle would otherwise grow the
                    // buffer without bound, since `parse_next_event` only
                    // drains complete frames.
                    if let Err(err) =
                        crate::alphacode_provider_core::ensure_sse_incomplete_within_cap(
                            stream.buffer.len() - stream.buffer_start,
                        )
                    {
                        return Poll::Ready(Some(Err(err)));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    return Poll::Ready(Some(Err(
                        anyhow::Error::new(e).context("Provider stream read failed")
                    )));
                }
                Poll::Ready(None) => {
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    return Poll::Pending;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_text_wrapped_tool_call_rejects_non_object_json() {
        let text = "prefix to=functions.read [1,2,3]";
        let parsed = parse_text_wrapped_tool_call(text);
        assert!(parsed.is_none());
    }

    #[test]
    fn parse_openai_response_event_ignores_malformed_json_chunks() {
        let mut saw_text_delta = false;
        let mut streaming_tool_calls = HashMap::new();
        let mut completed_tool_items = HashSet::new();
        let mut pending = VecDeque::new();

        let event = parse_openai_response_event(
            "{not-json}",
            &mut saw_text_delta,
            &mut streaming_tool_calls,
            &mut completed_tool_items,
            &mut pending,
        );

        assert!(event.is_none());
        assert!(!saw_text_delta);
        assert!(streaming_tool_calls.is_empty());
        assert!(completed_tool_items.is_empty());
        assert!(pending.is_empty());
    }

    #[test]
    fn response_completed_emits_message_end_even_when_payload_mentions_fallback() {
        // Regression: when the model edits source that mentions the websocket
        // fallback phrase, that text rides along inside structured events. A
        // `response.completed` frame containing the phrase must still produce a
        // MessageEnd, otherwise the stream "ends before the completion marker".
        let mut saw_text_delta = false;
        let mut streaming_tool_calls = HashMap::new();
        let mut completed_tool_items = HashSet::new();
        let mut pending = VecDeque::new();

        let payload = serde_json::json!({
            "type": "response.completed",
            "response": {
                "status": "completed",
                "output": [{
                    "type": "message",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "falling back from websockets to https transport"
                    }]
                }]
            }
        })
        .to_string();

        let event = parse_openai_response_event(
            &payload,
            &mut saw_text_delta,
            &mut streaming_tool_calls,
            &mut completed_tool_items,
            &mut pending,
        );

        assert!(
            matches!(event, Some(StreamEvent::MessageEnd { .. })),
            "expected MessageEnd, got {event:?}"
        );
    }

    #[test]
    fn unshaped_error_envelope_surfaces_as_error_not_silence() {
        // Regression: provider/proxy error payloads without a top-level
        // `type` field used to fail ResponseSseEvent deserialization and get
        // dropped, hanging the turn forever waiting for a completion.
        for payload in [
            r#"{"error": {"message": "quota exceeded", "type": "rate_limit", "code": "insufficient_quota"}}"#,
            r#"{"error": "plain failure message"}"#,
        ] {
            let mut saw_text_delta = false;
            let mut streaming_tool_calls = HashMap::new();
            let mut completed_tool_items = HashSet::new();
            let mut pending = VecDeque::new();
            let event = parse_openai_response_event(
                payload,
                &mut saw_text_delta,
                &mut streaming_tool_calls,
                &mut completed_tool_items,
                &mut pending,
            );
            assert!(
                matches!(event, Some(StreamEvent::Error { .. })),
                "expected Error for {payload}, got {event:?}"
            );
        }
    }

    #[test]
    fn function_call_arguments_with_fallback_phrase_still_emit_tool_call() {
        let mut saw_text_delta = false;
        let mut streaming_tool_calls = HashMap::new();
        let mut completed_tool_items = HashSet::new();
        let mut pending = VecDeque::new();

        let payload = serde_json::json!({
            "type": "response.function_call_arguments.done",
            "item_id": "fc_1",
            "call_id": "call_1",
            "name": "bash",
            "arguments": "{\"command\":\"echo falling back from websockets to https transport\"}"
        })
        .to_string();

        let event = parse_openai_response_event(
            &payload,
            &mut saw_text_delta,
            &mut streaming_tool_calls,
            &mut completed_tool_items,
            &mut pending,
        );

        assert!(
            matches!(event, Some(StreamEvent::ToolUseStart { .. })),
            "expected ToolUseStart, got {event:?}"
        );
    }

    #[test]
    fn delimiter_free_stream_past_the_cap_errors_out() {
        // Audit W-01: bytes arrive but no SSE frame delimiter ever does,
        // so nothing is ever consumed from the reassembly buffer.
        use futures::StreamExt;
        let payload =
            vec![b'x'; crate::alphacode_provider_core::MAX_SSE_INCOMPLETE_BUFFER_BYTES + 1];
        let mut stream =
            OpenAIResponsesStream::new(futures::stream::iter([Ok(Bytes::from(payload))]));
        let err = futures::executor::block_on(stream.next())
            .expect("the stream must yield an item")
            .expect_err("a delimiter-free payload past the cap must fail the stream");
        assert!(
            err.to_string().contains("incomplete-event"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn malformed_frame_flood_errors_past_the_cap() {
        let mut stream = OpenAIResponsesStream::new(futures::stream::empty());
        stream.buffer = "data: {not-json}\n\n"
            .repeat(crate::alphacode_provider_core::MAX_MALFORMED_SSE_EVENTS + 5);
        let mut event = None;
        for _ in 0..10 {
            event = stream.parse_next_event();
            if event.is_some() {
                break;
            }
        }
        assert!(
            matches!(&event, Some(StreamEvent::Error { message, .. }) if message.contains("malformed SSE event limit")),
            "expected malformed-cap error, got {event:?}"
        );
        assert!(stream.parse_next_event().is_none());
    }

    #[test]
    fn plain_text_fallback_notice_is_still_dropped() {
        let mut saw_text_delta = false;
        let mut streaming_tool_calls = HashMap::new();
        let mut completed_tool_items = HashSet::new();
        let mut pending = VecDeque::new();

        let event = parse_openai_response_event(
            "falling back from websockets to https transport",
            &mut saw_text_delta,
            &mut streaming_tool_calls,
            &mut completed_tool_items,
            &mut pending,
        );

        assert!(event.is_none());
    }
}
