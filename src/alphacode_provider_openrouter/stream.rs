use crate::alphacode_message_types::StreamEvent;
use anyhow::Result;
use bytes::Bytes;
use futures::Stream;
use serde_json::Value;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::Instant;

use crate::alphacode_provider_openrouter::{PinSource, ProviderPin};

/// Pop the next complete SSE event off the front of `buffer`.
///
/// Accepts both `\n\n` and `\r\n\r\n` event delimiters. Only handling `\n\n`
/// meant CRLF streams accumulated many events into one blob (see #565).
/// Advance a cursor instead of moving the remaining network chunk per event.
/// A chunk containing N events is consumed without quadratic suffix copies.
fn take_sse_event(buffer: &mut String, start: &mut usize, scan: &mut usize) -> Option<String> {
    let (end, next) = crate::alphacode_core::util::sse_frame_end(buffer, *start, scan)?;
    let event = buffer[*start..end].to_string();
    *start = next;
    *scan = *start;
    if *start == buffer.len() {
        buffer.clear();
        *start = 0;
        *scan = 0;
    }
    Some(event)
}

/// Extract visible text from OpenAI-compatible content. Most gateways emit a
/// string, but some return the standard array-of-content-parts shape; ignoring
/// that shape kept their tool calls while silently dropping assistant prose.
fn take_text_from_content(content: &mut Value) -> Option<String> {
    match content {
        Value::String(text) if !text.is_empty() => Some(std::mem::take(text)),
        Value::Array(parts) => {
            let mut text = String::new();
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str);
                if kind.is_some_and(|kind| !matches!(kind, "text" | "output_text")) {
                    continue;
                }
                if let Some(Value::String(part_text)) = part.get_mut("text") {
                    text.push_str(part_text);
                }
            }
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    }
}

pub struct OpenRouterStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    buffer: String,
    buffer_start: usize,
    buffer_scan: usize,
    /// Carries incomplete multi-byte UTF-8 sequences across chunk boundaries
    /// so split CJK characters are not dropped (#609).
    utf8: crate::alphacode_core::util::Utf8StreamDecoder,
    /// A JSON object the upstream proxy split across two SSE events, held back
    /// so it can be joined with the next event's payload (#609).
    partial_json: Option<String>,
    pending: VecDeque<StreamEvent>,
    tool_call_accumulators: std::collections::BTreeMap<u64, ToolCallAccumulator>,
    /// Track if we've emitted the provider info (only emit once)
    provider_emitted: bool,
    model: String,
    provider_pin: Arc<Mutex<Option<ProviderPin>>>,
    finish_reason: Option<String>,
    /// A tool call was dropped because the stream ended truncated
    /// (finish_reason=length/max_tokens) or overflowed the argument cap.
    /// `queue_message_end` surfaces this as an error instead of a clean
    /// MessageEnd so partial arguments are never executed.
    dropped_truncated_tool_call: bool,
    message_end_emitted: bool,
    /// Malformed frames dropped so far on this stream. Past
    /// `MAX_MALFORMED_SSE_EVENTS` the stream errors instead of spinning
    /// forever consuming garbage (the caller's idle timeout can never
    /// fire while `poll_next` keeps finding frames to drop).
    malformed_events: usize,
}

#[derive(Default)]
struct ToolCallAccumulator {
    id: String,
    name: String,
    arguments: String,
    thought_signature: Option<String>,
}

impl OpenRouterStream {
    pub fn new(
        stream: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
        model: String,
        provider_pin: Arc<Mutex<Option<ProviderPin>>>,
    ) -> Self {
        Self {
            inner: Box::pin(stream),
            buffer: String::new(),
            buffer_start: 0,
            buffer_scan: 0,
            utf8: crate::alphacode_core::util::Utf8StreamDecoder::new(),
            partial_json: None,
            pending: VecDeque::new(),
            tool_call_accumulators: std::collections::BTreeMap::new(),
            provider_emitted: false,
            model,
            provider_pin,
            finish_reason: None,
            dropped_truncated_tool_call: false,
            message_end_emitted: false,
            malformed_events: 0,
        }
    }

    fn queue_message_end(&mut self) {
        if self.message_end_emitted {
            return;
        }

        if self.partial_json.take().is_some() {
            self.tool_call_accumulators.clear();
            self.message_end_emitted = true;
            self.pending.push_back(StreamEvent::Error {
                message: "OpenRouter sent [DONE] with an incomplete SSE payload".into(),
                retry_after_secs: None,
            });
            return;
        }

        self.flush_tool_call_accumulators();
        self.message_end_emitted = true;
        if self.dropped_truncated_tool_call {
            self.pending.push_back(StreamEvent::Error {
                message: "OpenRouter stream ended truncated (length limit or argument cap)                           with an incomplete tool call; the partial tool call was dropped,                           not executed"
                    .into(),
                retry_after_secs: None,
            });
            return;
        }
        self.pending.push_back(StreamEvent::MessageEnd {
            stop_reason: self.finish_reason.take(),
        });
    }

    fn observe_provider(&mut self, provider: &str) {
        let mut pin = self
            .provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = pin.as_ref() {
            if existing.source == PinSource::Explicit && existing.model == self.model {
                return;
            }
            if existing.source == PinSource::Observed
                && existing.model == self.model
                && existing.provider == provider
            {
                return;
            }
        }

        *pin = Some(ProviderPin {
            model: self.model.clone(),
            provider: provider.to_string(),
            source: PinSource::Observed,
            allow_fallbacks: true,
            last_cache_read: None,
        });
    }

    fn refresh_cache_pin(&mut self, provider: &str) {
        let mut pin = self
            .provider_pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = pin.as_mut()
            && existing.model == self.model
            && existing.provider == provider
        {
            existing.last_cache_read = Some(Instant::now());
        }
    }

    fn push_completed_tool_call(&mut self, tc: ToolCallAccumulator) {
        if tc.id.trim().is_empty() {
            crate::alphacode_logging::warn(&format!(
                "OpenRouter SSE dropped incomplete tool call for model {}: missing id (name={} args_len={})",
                self.model,
                tc.name,
                tc.arguments.len()
            ));
            return;
        }

        if tc.name.trim().is_empty() {
            crate::alphacode_logging::warn(&format!(
                "OpenRouter SSE dropped incomplete tool call for model {}: missing name (id={} args_len={})",
                self.model,
                tc.id,
                tc.arguments.len()
            ));
            return;
        }

        self.pending.push_back(StreamEvent::ToolUseStart {
            id: tc.id,
            name: tc.name,
        });
        self.pending
            .push_back(StreamEvent::ToolInputDelta(tc.arguments));
        self.pending.push_back(StreamEvent::ToolUseEnd);
        // Both agent loops attach this event to the most recently completed call.
        if let Some(signature) = tc.thought_signature {
            self.pending
                .push_back(StreamEvent::ToolUseSignature(signature));
        }
    }

    fn flush_tool_call_accumulators(&mut self) {
        let calls = std::mem::take(&mut self.tool_call_accumulators);
        // finish_reason=length/max_tokens means generation was cut off:
        // any accumulated tool call is truncated JSON. Emitting it lets
        // downstream salvage execute partial arguments — drop it and let
        // queue_message_end surface the truncation as an error.
        let truncated = matches!(
            self.finish_reason.as_deref(),
            Some("length" | "max_tokens" | "max_output_tokens")
        );
        if truncated && !calls.is_empty() {
            crate::alphacode_logging::warn(&format!(
                "OpenRouter SSE dropped {} truncated tool call(s) on finish_reason={:?} for model {}",
                calls.len(),
                self.finish_reason,
                self.model
            ));
            self.dropped_truncated_tool_call = true;
            return;
        }
        for (_index, tc) in calls {
            self.push_completed_tool_call(tc);
        }
    }

    fn signature_call_index(&self, id: Option<&str>, name: Option<&str>) -> Option<u64> {
        let id = id.map(str::trim).filter(|s| !s.is_empty());
        let mut matches = self
            .tool_call_accumulators
            .iter()
            .filter(|(_, call)| id.is_none_or(|id| id == call.id));
        if let Some((&index, _)) = matches.next() {
            return matches.next().is_none().then_some(index);
        }
        // A new named call can start in its own unindexed frame.
        if id.is_some() && name.is_some_and(|s| !s.trim().is_empty()) {
            return self
                .tool_call_accumulators
                .last_key_value()?
                .0
                .checked_add(1);
        }
        None
    }

    fn fail_tool_signature(&mut self, message: &str) {
        self.tool_call_accumulators.clear();
        self.message_end_emitted = true;
        self.pending.push_back(StreamEvent::Error {
            message: message.into(),
            retry_after_secs: None,
        });
    }

    fn apply_tool_call_delta(
        &mut self,
        index: u64,
        id: Option<&str>,
        name: Option<&str>,
        arguments: Option<&str>,
        thought_signature: Option<&str>,
    ) {
        let incoming_id = id.map(str::trim).filter(|value| !value.is_empty());

        if self
            .tool_call_accumulators
            .get(&index)
            .is_some_and(|existing| {
                incoming_id.is_some_and(|incoming_id| {
                    !existing.id.is_empty() && existing.id != incoming_id
                })
            })
            && let Some(previous) = self.tool_call_accumulators.remove(&index)
        {
            self.push_completed_tool_call(previous);
        }

        let tc = self.tool_call_accumulators.entry(index).or_default();

        // Signatures are opaque values, not incremental argument fragments.
        if let Some(signature) = thought_signature.filter(|s| !s.is_empty()) {
            if tc
                .thought_signature
                .as_deref()
                .is_some_and(|s| s != signature)
            {
                self.fail_tool_signature("Conflicting thought signatures for one tool call");
                return;
            }
            tc.thought_signature
                .get_or_insert_with(|| signature.to_owned());
        }

        if tc.id.is_empty()
            && let Some(incoming_id) = incoming_id
        {
            tc.id = incoming_id.to_string();
        }

        if tc.name.trim().is_empty()
            && let Some(incoming_name) = name.map(str::trim).filter(|value| !value.is_empty())
        {
            tc.name = incoming_name.to_string();
        }

        if let Some(args) = arguments
            && let Err(message) =
                crate::alphacode_provider_core::push_capped_tool_argument(&mut tc.arguments, args)
        {
            crate::alphacode_logging::warn(&format!(
                "OpenRouter SSE {message} (model {})",
                self.model
            ));
            self.dropped_truncated_tool_call = true;
            self.tool_call_accumulators.remove(&index);
        }
    }

    fn parse_next_event(&mut self) -> Option<StreamEvent> {
        if let Some(event) = self.pending.pop_front() {
            return Some(event);
        }
        if self.message_end_emitted {
            return None;
        }

        // Bound the frames one call consumes without yielding: a flood of
        // heartbeat/comment or otherwise non-yielding frames must return
        // liveness to the caller instead of spinning inside `poll_next`,
        // where the caller's idle timeout can never fire.
        let mut frames_without_event = 0usize;
        loop {
            if frames_without_event >= 128 {
                return Some(StreamEvent::ConnectionPhase {
                    phase: crate::alphacode_message_types::ConnectionPhase::Streaming,
                });
            }
            let Some(event_str) = take_sse_event(
                &mut self.buffer,
                &mut self.buffer_start,
                &mut self.buffer_scan,
            ) else {
                break;
            };
            frames_without_event += 1;
            // Collect every `data:` line in the event. Keeping only the last one
            // silently dropped content whenever multiple events landed in a
            // single parsed chunk (see #565).
            let mut first_data = None;
            let mut requeued = String::new();
            let mut saw_done = false;
            for line in event_str.lines() {
                if let Some(d) =
                    crate::alphacode_core::util::sse_data_line(line.trim_end_matches('\r'))
                {
                    if d.trim() == "[DONE]" {
                        saw_done = true;
                    } else if first_data.is_none() {
                        first_data = Some(d);
                    } else {
                        requeued.push_str("data: ");
                        requeued.push_str(d);
                        requeued.push_str("\n\n");
                    }
                }
            }

            let Some(first_data) = first_data else {
                if saw_done {
                    self.queue_message_end();
                    return self.pending.pop_front();
                }
                continue;
            };

            // Each `data:` line is its own JSON payload here. Push the extras
            // back onto the front of the buffer as standalone events so none of
            // them is dropped, then handle the first one now.
            if saw_done {
                requeued.push_str("data: [DONE]\n\n");
            }
            if !requeued.is_empty() {
                self.buffer.insert_str(self.buffer_start, &requeued);
                self.buffer_scan = self.buffer_start;
            }
            // Re-join a JSON object the proxy split across two SSE events.
            let joined;
            let data: &str = if let Some(mut partial) = self.partial_json.take() {
                partial.push_str(first_data);
                joined = partial;
                &joined
            } else {
                first_data
            };

            let mut parsed: Value = match serde_json::from_str(data) {
                Ok(v) => v,
                Err(error) => {
                    // Some proxies drop the `\n\n` event separator or split an
                    // object across two events, so a whole chunk of deltas was
                    // being discarded here (#609). Try to recover the individual
                    // objects before giving up.
                    if let Some(split) = crate::alphacode_core::util::split_concatenated_json(data)
                    {
                        let mut requeued = String::new();
                        for object in &split.objects {
                            requeued.push_str("data: ");
                            requeued.push_str(object);
                            requeued.push_str("\n\n");
                        }
                        if let Some(partial) = &split.trailing_partial {
                            if partial.len()
                                > crate::alphacode_provider_core::MAX_SSE_INCOMPLETE_BUFFER_BYTES
                            {
                                self.message_end_emitted = true;
                                self.tool_call_accumulators.clear();
                                return Some(StreamEvent::Error {
                                    message: "OpenRouter split-JSON payload exceeded the                                               incomplete-buffer safety cap"
                                        .into(),
                                    retry_after_secs: None,
                                });
                            }
                            // Hold the truncated object back and prepend it to the
                            // next event's payload rather than dropping it.
                            self.partial_json = Some(partial.clone());
                        }
                        if !requeued.is_empty() {
                            self.buffer.insert_str(self.buffer_start, &requeued);
                            self.buffer_scan = self.buffer_start;
                            continue;
                        }
                        if split.trailing_partial.is_some() {
                            continue;
                        }
                    }
                    self.malformed_events += 1;
                    crate::alphacode_logging::warn(&format!(
                        "OpenRouter SSE JSON parse failed at line {}, column {}",
                        error.line(),
                        error.column()
                    ));
                    if self.malformed_events
                        > crate::alphacode_provider_core::MAX_MALFORMED_SSE_EVENTS
                    {
                        self.message_end_emitted = true;
                        self.tool_call_accumulators.clear();
                        return Some(StreamEvent::Error {
                            message: format!(
                                "Stream exceeded the malformed SSE event limit ({} > {})",
                                self.malformed_events,
                                crate::alphacode_provider_core::MAX_MALFORMED_SSE_EVENTS
                            ),
                            retry_after_secs: None,
                        });
                    }
                    continue;
                }
            };

            // Extract upstream provider info (only emit once)
            // OpenRouter returns "provider" field indicating which provider handled the request
            if !self.provider_emitted
                && let Some(provider) = parsed.get("provider").and_then(|p| p.as_str())
            {
                self.provider_emitted = true;
                self.observe_provider(provider);
                self.pending.push_back(StreamEvent::UpstreamProvider {
                    provider: provider.to_string(),
                });
            }

            // Check for error
            if let Some(error) = parsed.get("error") {
                let message = error
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("OpenRouter error")
                    .to_string();
                return Some(StreamEvent::Error {
                    message,
                    retry_after_secs: None,
                });
            }

            // Parse choices
            if let Some(choices) = parsed.get_mut("choices").and_then(Value::as_array_mut) {
                for choice in choices {
                    let delta = if choice.get("delta").is_some() {
                        choice.get_mut("delta")
                    } else {
                        choice.get_mut("message")
                    };
                    if let Some(delta) = delta {
                        let reasoning = if delta.get("reasoning_content").is_some() {
                            delta.get_mut("reasoning_content")
                        } else {
                            delta.get_mut("reasoning")
                        };
                        if let Some(Value::String(reasoning_content)) = reasoning
                            && !reasoning_content.is_empty()
                        {
                            // A delta is incremental, even when it repeats the previous
                            // token or starts with the same prefix. Prefix deduplication
                            // silently deleted valid model output.
                            self.pending
                                .push_back(StreamEvent::ThinkingDelta(std::mem::take(
                                    reasoning_content,
                                )));
                        }

                        // Text content
                        if let Some(content) =
                            delta.get_mut("content").and_then(take_text_from_content)
                        {
                            self.pending.push_back(StreamEvent::TextDelta(content));
                        }

                        // Tool calls
                        if let Some(tool_calls) = delta.get("tool_calls").and_then(|t| t.as_array())
                        {
                            let continuing = !self.tool_call_accumulators.is_empty();
                            for (position, tc) in tool_calls.iter().enumerate() {
                                let id = tc.get("id").and_then(Value::as_str);
                                let function = tc.get("function");
                                let name =
                                    function.and_then(|f| f.get("name")).and_then(Value::as_str);
                                let signature = tc
                                    .pointer("/extra_content/google/thought_signature")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty());
                                // A later delta may contain only a subset of the original calls.
                                let index = if let Some(index) =
                                    tc.get("index").and_then(Value::as_u64)
                                {
                                    index
                                } else if continuing && signature.is_some() {
                                    let Some(index) = self.signature_call_index(id, name) else {
                                        self.fail_tool_signature(
                                            "Cannot identify tool call for thought signature",
                                        );
                                        return self.pending.pop_front();
                                    };
                                    index
                                } else {
                                    position as u64
                                };
                                self.apply_tool_call_delta(
                                    index,
                                    id,
                                    name,
                                    function
                                        .and_then(|f| f.get("arguments"))
                                        .and_then(|a| a.as_str()),
                                    signature,
                                );
                                if self.message_end_emitted {
                                    return self.pending.pop_front();
                                }
                            }
                        }
                    }

                    // Check for finish reason
                    if let Some(finish_reason) =
                        choice.get("finish_reason").and_then(|f| f.as_str())
                    {
                        let finish_reason = finish_reason.trim();
                        if !finish_reason.is_empty() {
                            self.finish_reason = Some(finish_reason.to_string());
                        }
                        // Emit any pending tool calls.
                        self.flush_tool_call_accumulators();

                        // Don't emit MessageEnd here - wait for [DONE]
                    }
                }
            }

            // Extract usage if present
            if let Some(usage) = parsed.get("usage") {
                let input_tokens = usage.get("prompt_tokens").and_then(|t| t.as_u64());
                let output_tokens = usage.get("completion_tokens").and_then(|t| t.as_u64());

                // OpenRouter returns cached tokens in various formats depending on provider:
                // - "cached_tokens" (OpenRouter's unified field)
                // - "prompt_tokens_details.cached_tokens" (OpenAI-style)
                // - "cache_read_input_tokens" (Anthropic-style, passed through)
                let cache_read_input_tokens = usage
                    .get("cached_tokens")
                    .and_then(|t| t.as_u64())
                    .or_else(|| {
                        usage
                            .get("prompt_tokens_details")
                            .and_then(|d| d.get("cached_tokens"))
                            .and_then(|t| t.as_u64())
                    })
                    .or_else(|| {
                        usage
                            .get("cache_read_input_tokens")
                            .and_then(|t| t.as_u64())
                    });

                // Cache creation tokens (Anthropic-style, passed through for some providers)
                let cache_creation_input_tokens = usage
                    .get("cache_creation_input_tokens")
                    .and_then(|t| t.as_u64());

                // Refresh cache pin when we see cache activity
                if (cache_read_input_tokens.is_some() || cache_creation_input_tokens.is_some())
                    && let Some(provider) = parsed.get("provider").and_then(|p| p.as_str())
                {
                    self.refresh_cache_pin(provider);
                }

                if input_tokens.is_some()
                    || output_tokens.is_some()
                    || cache_read_input_tokens.is_some()
                {
                    self.pending.push_back(StreamEvent::TokenUsage {
                        input_tokens,
                        output_tokens,
                        cache_read_input_tokens,
                        cache_creation_input_tokens,
                    });
                }
            }

            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
        }

        None
    }
}

impl Stream for OpenRouterStream {
    type Item = Result<StreamEvent>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if self.message_end_emitted {
                return Poll::Ready(self.pending.pop_front().map(Ok));
            }
            if let Some(event) = self.parse_next_event() {
                return Poll::Ready(Some(Ok(event)));
            }

            match self.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => {
                    let stream = self.as_mut().get_mut();
                    // Compact once per refill, rather than once per SSE event.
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
                    // Flush any bytes held back mid-character, then force-close a
                    // buffer that never received a trailing blank line (#609).
                    let tail = self.utf8.flush();
                    if !tail.is_empty() {
                        self.buffer.push_str(&tail);
                    }
                    if !self.buffer[self.buffer_start..].trim().is_empty()
                        && !self.buffer.ends_with("\n\n")
                    {
                        self.buffer.push_str("\n\n");
                        if let Some(event) = self.parse_next_event() {
                            return Poll::Ready(Some(Ok(event)));
                        }
                    }
                    // EOF is not a completion signal. A disconnected provider
                    // must not turn partial text or tool arguments into success.
                    // Some compatible servers omit [DONE] but send a finish reason.
                    if !self.message_end_emitted
                        && (self.finish_reason.is_none() || self.partial_json.is_some())
                    {
                        self.message_end_emitted = true;
                        self.tool_call_accumulators.clear();
                        return Poll::Ready(Some(Err(anyhow::anyhow!(
                            "Unexpected EOF: model stream ended before a completion marker"
                        ))));
                    }
                    // Stream ended - emit any completed tool call
                    self.flush_tool_call_accumulators();
                    if let Some(event) = self.pending.pop_front() {
                        return Poll::Ready(Some(Ok(event)));
                    }
                    if self.dropped_truncated_tool_call && !self.message_end_emitted {
                        self.message_end_emitted = true;
                        return Poll::Ready(Some(Ok(StreamEvent::Error {
                            message: "OpenRouter stream ended truncated with an incomplete                                       tool call; the partial tool call was dropped, not executed"
                                .into(),
                            retry_after_secs: None,
                        })));
                    }
                    if !self.message_end_emitted {
                        self.message_end_emitted = true;
                        return Poll::Ready(Some(Ok(StreamEvent::MessageEnd {
                            stop_reason: self.finish_reason.take(),
                        })));
                    }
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
    use futures::StreamExt;

    #[tokio::test]
    async fn disconnected_stream_does_not_complete_or_execute_partial_tools() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"bash\",\"arguments\":\"{\"}}]}}]}\n\n"
        );
        let mut stream = OpenRouterStream::new(
            futures::stream::iter([Ok(Bytes::from_static(body.as_bytes()))]),
            "test-model".into(),
            Arc::new(Mutex::new(None)),
        );
        assert!(matches!(
            stream.next().await,
            Some(Ok(StreamEvent::TextDelta(_)))
        ));
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(error.to_string().contains("Unexpected EOF"));
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn delimiter_free_stream_past_the_cap_errors_out() {
        // Audit W-01: bytes arrive but no SSE frame delimiter ever does,
        // so nothing is ever consumed from the reassembly buffer.
        let payload =
            vec![b'x'; crate::alphacode_provider_core::MAX_SSE_INCOMPLETE_BUFFER_BYTES + 1];
        let mut stream = OpenRouterStream::new(
            futures::stream::iter([Ok(Bytes::from(payload))]),
            "test-model".into(),
            Arc::new(Mutex::new(None)),
        );
        let err = stream
            .next()
            .await
            .expect("the stream must yield an item")
            .expect_err("a delimiter-free payload past the cap must fail the stream");
        assert!(
            err.to_string().contains("incomplete-event"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn finish_reason_without_done_is_a_valid_completion() {
        let body =
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}";
        let mut stream = OpenRouterStream::new(
            futures::stream::iter([Ok(Bytes::from_static(body.as_bytes()))]),
            "test-model".into(),
            Arc::new(Mutex::new(None)),
        );
        assert!(matches!(
            stream.next().await,
            Some(Ok(StreamEvent::TextDelta(_)))
        ));
        assert!(
            matches!(stream.next().await, Some(Ok(StreamEvent::MessageEnd { stop_reason })) if stop_reason.as_deref() == Some("stop"))
        );
        assert!(stream.next().await.is_none());
    }

    fn drain_text(stream: &mut OpenRouterStream) -> String {
        let mut text = String::new();
        while let Some(event) = stream.parse_next_event() {
            match event {
                StreamEvent::TextDelta(delta) => text.push_str(&delta),
                StreamEvent::MessageEnd { .. } => break,
                _ => {}
            }
        }
        text
    }

    fn test_stream() -> OpenRouterStream {
        OpenRouterStream::new(
            futures::stream::empty(),
            "test-model".to_string(),
            Arc::new(std::sync::Mutex::new(None)),
        )
    }

    #[test]
    fn done_cannot_complete_a_partial_sse_payload() {
        let mut stream = test_stream();
        stream.buffer = "data: {\"choices\":[\n\ndata: [DONE]\n\n".into();
        assert!(matches!(
            stream.parse_next_event(),
            Some(StreamEvent::Error { message, .. }) if message.contains("incomplete")
        ));
        assert!(stream.parse_next_event().is_none());
    }

    #[tokio::test]
    async fn done_closes_the_stream_even_if_transport_stays_open() {
        use futures::FutureExt;

        let bytes = futures::stream::iter([Ok(Bytes::from_static(b"data: [DONE]\n\n"))]);
        let mut stream = OpenRouterStream::new(
            bytes.chain(futures::stream::pending()),
            "test-model".into(),
            Arc::new(Mutex::new(None)),
        );
        assert!(matches!(
            stream.next().await,
            Some(Ok(StreamEvent::MessageEnd { .. }))
        ));
        assert!(matches!(stream.next().now_or_never(), Some(None)));
    }

    #[test]
    fn malformed_frame_flood_errors_past_the_cap() {
        let mut stream = test_stream();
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
    fn heartbeat_frame_flood_yields_liveness_instead_of_spinning() {
        let mut stream = test_stream();
        stream.buffer = ": heartbeat\n\n".repeat(500);
        assert!(matches!(
            stream.parse_next_event(),
            Some(StreamEvent::ConnectionPhase { .. })
        ));
    }

    #[test]
    fn fragmented_sse_retains_only_a_delimiter_overlap() {
        for separator in ["\n\n", "\r\n\r\n"] {
            let expected = format!("data: {}", "\u{754c}".repeat(10_000));
            let mut buffer = String::new();
            let mut start = 0;
            let mut scan = 0;
            // Char boundaries deliberately leave the scan index inside UTF-8.
            for chunk in expected.chars() {
                buffer.push(chunk);
                assert!(take_sse_event(&mut buffer, &mut start, &mut scan).is_none());
                assert!(buffer.len().saturating_sub(scan) <= 3);
            }
            for (index, byte) in separator.chars().enumerate() {
                buffer.push(byte);
                let event = take_sse_event(&mut buffer, &mut start, &mut scan);
                if index + 1 == separator.len() {
                    assert_eq!(event.as_deref(), Some(expected.as_str()));
                } else {
                    assert!(event.is_none());
                }
            }
            assert_eq!((start, scan), (0, 0));
        }
    }

    #[test]
    fn batched_sse_events_advance_without_moving_the_remaining_chunk() {
        let mut buffer = "data: first\n\ndata: second\n\npartial".to_string();
        let original = buffer.clone();
        let mut start = 0;
        let mut scan = 0;
        assert_eq!(
            take_sse_event(&mut buffer, &mut start, &mut scan).as_deref(),
            Some("data: first")
        );
        assert_eq!(buffer, original);
        assert_eq!(
            take_sse_event(&mut buffer, &mut start, &mut scan).as_deref(),
            Some("data: second")
        );
        assert_eq!(&buffer[start..], "partial");
        assert!(take_sse_event(&mut buffer, &mut start, &mut scan).is_none());
    }

    #[test]
    fn repeated_reasoning_deltas_are_preserved() {
        let mut stream = OpenRouterStream::new(
            futures::stream::empty(),
            "test".into(),
            Arc::new(Mutex::new(None)),
        );
        stream.buffer = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"a\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"a\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"abc\"}}]}\n\n"
        )
        .into();
        for expected in ["a", "a", "abc"] {
            assert!(
                matches!(stream.parse_next_event(), Some(StreamEvent::ThinkingDelta(text)) if text == expected)
            );
        }
    }

    #[test]
    fn take_sse_event_splits_crlf_delimited_events() {
        let mut buffer = "data: a\r\n\r\ndata: b\r\n\r\n".to_string();
        let mut start = 0;
        let mut scan = 0;
        assert_eq!(
            take_sse_event(&mut buffer, &mut start, &mut scan).as_deref(),
            Some("data: a")
        );
        assert_eq!(
            take_sse_event(&mut buffer, &mut start, &mut scan).as_deref(),
            Some("data: b")
        );
        assert_eq!(take_sse_event(&mut buffer, &mut start, &mut scan), None);
    }

    #[test]
    fn parse_next_event_keeps_all_content_across_crlf_batched_events() {
        let mut stream = test_stream();
        stream.buffer = [
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}",
            "data: {\"choices\":[{\"delta\":{\"content\":\"!\"}}]}",
            "data: [DONE]",
            "",
        ]
        .join("\r\n\r\n");

        assert_eq!(drain_text(&mut stream), "hello world!");
    }

    #[test]
    fn parse_next_event_keeps_all_data_lines_within_one_event() {
        // Several data: lines inside one \n\n-delimited block must all be kept.
        let mut stream = test_stream();
        stream.buffer = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"foo\"}}]}\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"bar\"}}]}\n",
            "data: [DONE]\n\n"
        )
        .to_string();

        assert_eq!(drain_text(&mut stream), "foobar");
    }

    /// Issue #609: proxies that drop the event separator, split an object across
    /// two events, or split a multi-byte character across TCP chunks must not
    /// cause silent data loss.
    #[test]
    fn concatenated_json_in_one_event_keeps_both_deltas() {
        let mut stream = test_stream();
        stream.buffer = concat!(
            r#"data: {"choices":[{"delta":{"content":"hello"}}]}"#,
            r#"{"choices":[{"delta":{"content":" world"}}]}"#,
            "\n\ndata: [DONE]\n\n"
        )
        .to_string();

        assert_eq!(drain_text(&mut stream), "hello world");
    }

    #[test]
    fn concatenated_json_with_embedded_data_prefix_keeps_both_deltas() {
        let mut stream = test_stream();
        stream.buffer = concat!(
            r#"data: {"choices":[{"delta":{"content":"hello"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":" world"}}]}"#,
            "\n\ndata: [DONE]\n\n"
        )
        .to_string();

        assert_eq!(drain_text(&mut stream), "hello world");
    }

    #[test]
    fn object_split_across_two_events_is_rejoined() {
        let mut stream = test_stream();
        stream.buffer = concat!(
            r#"data: {"choices":[{"delta":{"content":"Hello "#,
            "\n\n",
            r#"data: world"}}]}"#,
            "\n\ndata: [DONE]\n\n"
        )
        .to_string();

        assert_eq!(drain_text(&mut stream), "Hello world");
    }

    #[test]
    fn tool_call_arguments_split_across_events_are_not_truncated() {
        // The reported symptom was `arguments must be a JSON object, got null`.
        let mut stream = test_stream();
        stream.buffer = concat!(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"write","arguments":"{\"path\":\"a.txt\""#,
            "\n\n",
            r#"data: ,\"content\":\"hi\"}"}}]}}]}"#,
            "\n\ndata: [DONE]\n\n"
        )
        .to_string();

        let mut args = String::new();
        while let Some(event) = stream.parse_next_event() {
            if let StreamEvent::ToolInputDelta(delta) = event {
                args.push_str(&delta);
            }
        }
        let parsed: Value =
            serde_json::from_str(&args).expect("tool arguments should be complete JSON");
        assert_eq!(parsed["path"], "a.txt");
        assert_eq!(parsed["content"], "hi");
    }

    #[test]
    fn multibyte_chars_split_across_tcp_chunks_survive_poll_next() {
        // Drive real bytes through poll_next, splitting mid-character.
        // 3-byte CJK content (escaped so this file stays plain ASCII) so the split
        // can land in the middle of a character.
        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"\u{8bfb}\u{53d6}\u{6587}\u{4ef6}\"}}]}\n\ndata: [DONE]\n\n";
        let bytes = payload.as_bytes();
        // Split at every offset to sweep the chunk-boundary state space.
        for split in 0..bytes.len() {
            let chunks: Vec<Result<Bytes, reqwest::Error>> = vec![
                Ok(Bytes::copy_from_slice(&bytes[..split])),
                Ok(Bytes::copy_from_slice(&bytes[split..])),
            ];
            let mut stream = OpenRouterStream::new(
                futures::stream::iter(chunks),
                "test-model".to_string(),
                Arc::new(std::sync::Mutex::new(None)),
            );
            let text = futures::executor::block_on(async {
                let mut text = String::new();
                while let Some(Ok(event)) = stream.next().await {
                    if let StreamEvent::TextDelta(delta) = event {
                        text.push_str(&delta);
                    }
                }
                text
            });
            assert_eq!(
                text, "\u{8bfb}\u{53d6}\u{6587}\u{4ef6}",
                "lost content at split offset {split}"
            );
        }
    }

    #[test]
    fn stream_ending_without_a_blank_line_still_flushes_the_last_event() {
        let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"tail\"}}]}";
        let chunks: Vec<Result<Bytes, reqwest::Error>> =
            vec![Ok(Bytes::copy_from_slice(payload.as_bytes()))];
        let mut stream = OpenRouterStream::new(
            futures::stream::iter(chunks),
            "test-model".to_string(),
            Arc::new(std::sync::Mutex::new(None)),
        );
        let text = futures::executor::block_on(async {
            let mut text = String::new();
            while let Some(Ok(event)) = stream.next().await {
                if let StreamEvent::TextDelta(delta) = event {
                    text.push_str(&delta);
                }
            }
            text
        });
        assert_eq!(text, "tail");
    }

    #[test]
    fn parse_next_event_ignores_malformed_json_chunks() {
        let provider_pin = Arc::new(std::sync::Mutex::new(None));
        let mut stream = OpenRouterStream::new(
            futures::stream::empty(),
            "test-model".to_string(),
            provider_pin,
        );
        stream.buffer = "data: {not-json}

"
        .to_string();

        let event = stream.parse_next_event();

        assert!(event.is_none());
        assert!(stream.pending.is_empty());
        assert!(stream.tool_call_accumulators.is_empty());
    }

    #[test]
    fn parse_next_event_accepts_reasoning_delta_alias() {
        let provider_pin = Arc::new(std::sync::Mutex::new(None));
        let mut stream = OpenRouterStream::new(
            futures::stream::empty(),
            "test-model".to_string(),
            provider_pin,
        );
        stream.buffer =
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"thinking\"}}]}\n\n".to_string();

        let event = stream.parse_next_event();

        assert!(matches!(event, Some(StreamEvent::ThinkingDelta(text)) if text == "thinking"));
    }

    #[test]
    fn parse_next_event_propagates_finish_reason_to_message_end() {
        let provider_pin = Arc::new(std::sync::Mutex::new(None));
        let mut stream = OpenRouterStream::new(
            futures::stream::empty(),
            "test-model".to_string(),
            provider_pin,
        );
        stream.buffer =
            "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n".to_string();

        let event = stream.parse_next_event();

        assert!(matches!(
            event,
            Some(StreamEvent::MessageEnd { stop_reason: Some(reason) }) if reason == "length"
        ));
    }

    #[test]
    fn stream_eof_emits_message_end_with_finish_reason_without_done() {
        let provider_pin = Arc::new(std::sync::Mutex::new(None));
        let bytes = Bytes::from_static(
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"max_tokens\"}]}\n\n",
        );
        let mut stream = OpenRouterStream::new(
            futures::stream::once(async move { Ok(bytes) }),
            "test-model".to_string(),
            provider_pin,
        );

        let event = futures::executor::block_on(stream.next());

        assert!(matches!(
            event,
            Some(Ok(StreamEvent::MessageEnd { stop_reason: Some(reason) })) if reason == "max_tokens"
        ));
        assert!(futures::executor::block_on(stream.next()).is_none());
    }

    #[test]
    fn complete_message_keeps_signatures_on_their_own_calls() {
        let mut stream = test_stream();
        let frame = serde_json::json!({"choices": [{
            "message": {"tool_calls": [
                {"id":"a","function":{"name":"read","arguments":"{}"},
                 "extra_content":{"google":{"thought_signature":"sig-A+/="}}},
                {"id":"b","function":{"name":"read","arguments":"{}"}},
                {"id":"c","function":{"name":"read","arguments":"{}"},
                 "extra_content":{"google":{"thought_signature":"sig-C"}}}
            ]},
            "finish_reason":"tool_calls"
        }]});
        stream.buffer = format!("data: {frame}\n\ndata: [DONE]\n\n");
        let events: Vec<_> = std::iter::from_fn(|| stream.parse_next_event()).collect();
        use StreamEvent::*;
        assert!(matches!(events.as_slice(), [
            ToolUseStart { id: a, .. }, ToolInputDelta(_), ToolUseEnd, ToolUseSignature(first),
            ToolUseStart { id: b, .. }, ToolInputDelta(_), ToolUseEnd,
            ToolUseStart { id: c, .. }, ToolInputDelta(_), ToolUseEnd, ToolUseSignature(last),
            MessageEnd { .. }
        ] if a == "a" && b == "b" && c == "c" && first == "sig-A+/=" && last == "sig-C"));
    }

    #[tokio::test]
    async fn fragmented_parallel_calls_keep_late_and_repeated_signatures_by_index() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[",
            r#"{"index":0,"id":"a","function":{"name":"read","arguments":"{"}},"#,
            r#"{"index":1,"id":"b","function":{"name":"read","arguments":"{}"},"extra_content":{"google":{"thought_signature":"B"}}}"#,
            "]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[",
            r#"{"index":1,"extra_content":{"google":{"thought_signature":"B"}}},"#,
            r#"{"index":0,"function":{"arguments":"}"},"extra_content":{"google":{"thought_signature":"A+/="}}}"#,
            "]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n"
        );
        let chunks = body
            .as_bytes()
            .chunks(7)
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)));
        let mut stream = OpenRouterStream::new(
            futures::stream::iter(chunks),
            "test-model".into(),
            Arc::new(Mutex::new(None)),
        );
        for (expected_id, expected_signature) in [("a", "A+/="), ("b", "B")] {
            assert!(
                matches!(stream.next().await, Some(Ok(StreamEvent::ToolUseStart { id, .. })) if id == expected_id)
            );
            assert!(
                matches!(stream.next().await, Some(Ok(StreamEvent::ToolInputDelta(args))) if args == "{}")
            );
            assert!(matches!(
                stream.next().await,
                Some(Ok(StreamEvent::ToolUseEnd))
            ));
            assert!(
                matches!(stream.next().await, Some(Ok(StreamEvent::ToolUseSignature(sig))) if sig == expected_signature)
            );
        }
        assert!(matches!(
            stream.next().await,
            Some(Ok(StreamEvent::MessageEnd { .. }))
        ));
        assert!(stream.next().await.is_none());
    }

    #[test]
    fn sparse_signature_delta_uses_the_call_id_or_rejects_ambiguity() {
        use StreamEvent::*;
        for id in [None, Some("unknown"), Some("b")] {
            let mut stream = test_stream();
            for (index, call) in [(0, "a"), (1, "b")] {
                stream.apply_tool_call_delta(index, Some(call), Some("read"), Some("{}"), None);
            }
            let mut delta = serde_json::json!({
                "extra_content": {"google": {"thought_signature": "B"}}
            });
            if let Some(id) = id {
                delta["id"] = id.into();
            }
            let frame = serde_json::json!({"choices": [{
                "delta": {"tool_calls": [delta]}, "finish_reason": "tool_calls"
            }]});
            stream.buffer = format!("data: {frame}\n\ndata: [DONE]\n\n");
            let events: Vec<_> = std::iter::from_fn(|| stream.parse_next_event()).collect();
            if id != Some("b") {
                assert!(matches!(events.as_slice(), [Error { .. }]));
            } else {
                assert!(matches!(events.as_slice(), [
                    ToolUseStart { id: a, .. }, ToolInputDelta(_), ToolUseEnd,
                    ToolUseStart { id: b, .. }, ToolInputDelta(_), ToolUseEnd,
                    ToolUseSignature(sig), MessageEnd { .. }
                ] if a == "a" && b == "b" && sig == "B"));
            }
        }
    }

    #[test]
    fn unindexed_signature_requires_a_unique_call_or_a_new_named_call() {
        let mut stream = test_stream();
        stream.apply_tool_call_delta(4, Some("a"), Some("read"), Some("{}"), None);
        assert_eq!(stream.signature_call_index(None, None), Some(4));
        assert_eq!(
            stream.signature_call_index(Some("b"), Some("read")),
            Some(5)
        );
        stream.apply_tool_call_delta(5, Some("a"), Some("read"), Some("{}"), None);
        assert_eq!(stream.signature_call_index(Some("a"), None), None);
    }

    #[test]
    fn conflicting_signatures_stop_the_stream_without_emitting_the_call() {
        let mut stream = test_stream();
        stream.apply_tool_call_delta(0, Some("a"), Some("read"), Some("{}"), Some("A"));
        stream.apply_tool_call_delta(0, None, None, None, Some("B"));
        assert!(matches!(
            stream.parse_next_event(),
            Some(StreamEvent::Error { .. })
        ));
        assert!(stream.parse_next_event().is_none());
    }

    #[test]
    fn parse_next_event_coalesces_repeated_tool_call_id_chunks() {
        let provider_pin = Arc::new(std::sync::Mutex::new(None));
        let mut stream =
            OpenRouterStream::new(futures::stream::empty(), "glm-5".to_string(), provider_pin);

        let chunk1 = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "bash", "arguments": ""}
                    }]
                }
            }]
        });
        let chunk2 = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "function": {"arguments": "{\"command\""}
                    }]
                }
            }]
        });
        let chunk3 = serde_json::json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_1",
                        "function": {"arguments": ":\"echo ok\"}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        stream.buffer =
            format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: {chunk3}\n\ndata: [DONE]\n\n");

        let mut events = Vec::new();
        for _ in 0..8 {
            if let Some(event) = stream.parse_next_event() {
                events.push(event);
            } else {
                break;
            }
        }

        assert_eq!(events.len(), 4, "events: {events:?}");
        assert!(matches!(
            &events[0],
            StreamEvent::ToolUseStart { id, name } if id == "call_1" && name == "bash"
        ));
        assert!(matches!(
            &events[1],
            StreamEvent::ToolInputDelta(args) if args == "{\"command\":\"echo ok\"}"
        ));
        assert!(matches!(events[2], StreamEvent::ToolUseEnd));
        assert!(matches!(
            &events[3],
            StreamEvent::MessageEnd { stop_reason } if stop_reason.as_deref() == Some("tool_calls")
        ));
        assert!(stream.tool_call_accumulators.is_empty());
    }

    #[test]
    fn llamacpp_streaming_shape_parses_content_usage_and_done() {
        // Minimal llama.cpp `stream=true` shape: content deltas, a stop reason,
        // usage with prompt/completion tokens, then [DONE].
        let mut stream = test_stream();
        stream.buffer = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"},\"index\":0}],\"created\":0,\"model\":\"alpha\"}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"index\":0}],\"created\":0,\"model\":\"alpha\"}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\",\"index\":0}],\"created\":0,\"model\":\"alpha\",\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3}}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();

        let mut text = String::new();
        let mut saw_usage = false;
        let mut stop = None;
        while let Some(event) = stream.parse_next_event() {
            match event {
                StreamEvent::TextDelta(d) => text.push_str(&d),
                StreamEvent::TokenUsage {
                    input_tokens,
                    output_tokens,
                    ..
                } => {
                    saw_usage = true;
                    assert_eq!(input_tokens, Some(10));
                    assert_eq!(output_tokens, Some(3));
                }
                StreamEvent::MessageEnd { stop_reason } => {
                    stop = stop_reason;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(text, "Hello world");
        assert!(saw_usage);
        assert_eq!(stop.as_deref(), Some("stop"));
    }

    #[test]
    fn llamacpp_non_streaming_message_shape_parses_as_delta() {
        // llama.cpp `stream=false` returns `choices[0].message`; the parser
        // accepts `message` as an alias for `delta` so non-streaming payloads
        // routed through the same parser still yield text.
        let mut stream = test_stream();
        stream.buffer =
            "data: {\"choices\":[{\"message\":{\"content\":\"hi there\"}}]}\n\ndata: [DONE]\n\n"
                .to_string();
        assert_eq!(drain_text(&mut stream), "hi there");
    }

    #[test]
    fn openai_content_parts_preserve_assistant_text_alongside_tool_calls() {
        let mut stream = test_stream();
        stream.buffer = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":[{\"type\":\"text\",\"text\":\"Plan: inspect files.\"},{\"type\":\"image\",\"image_url\":{\"url\":\"ignored\"}},{\"type\":\"output_text\",\"text\":\" Next: verify.\"}],\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"todo\",\"arguments\":\"{}\"}}]}}]}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();

        let mut text = String::new();
        let mut saw_tool = false;
        while let Some(event) = stream.parse_next_event() {
            match event {
                StreamEvent::TextDelta(delta) => text.push_str(&delta),
                StreamEvent::ToolUseStart { name, .. } => saw_tool = name == "todo",
                _ => {}
            }
        }
        assert_eq!(text, "Plan: inspect files. Next: verify.");
        assert!(saw_tool);
    }

    #[test]
    fn llamacpp_empty_and_malformed_chunks_do_not_break_stream() {
        let mut stream = test_stream();
        stream.buffer = concat!(
            "data: \n\n",
            ": keep-alive\n\n",
            "data: {not-json}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();
        assert_eq!(drain_text(&mut stream), "ok");
    }

    #[test]
    fn length_finish_drops_partial_tool_call_and_errors() {
        let mut stream = test_stream();
        stream.buffer = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"write\",\"arguments\":\"{\\\"path\\\":\\\"x\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();
        let mut saw_tool = false;
        let mut saw_error = false;
        while let Some(event) = stream.parse_next_event() {
            match event {
                StreamEvent::ToolUseStart { .. } => saw_tool = true,
                StreamEvent::Error { .. } => saw_error = true,
                _ => {}
            }
        }
        assert!(!saw_tool, "truncated tool call must never be emitted");
        assert!(saw_error, "truncation must surface as an error");
    }

    #[test]
    fn tool_argument_cap_drops_call_and_errors() {
        let mut stream = test_stream();
        let huge = "x".repeat(crate::alphacode_provider_core::MAX_STREAM_TOOL_ARGUMENT_BYTES + 1);
        stream.apply_tool_call_delta(0, Some("call_1"), Some("write"), Some(&huge), None);
        assert!(stream.tool_call_accumulators.is_empty());
        assert!(stream.dropped_truncated_tool_call);
    }
}
