//! Context-window resolution for the Anthropic runtime.
//!
//! The default `Provider::context_window` uses the cache-free lookup, so a live
//! catalog limit for a Claude id that the static classifier does not know yet
//! never reached the TUI meter or the compaction budget and silently fell back
//! to 200K. Resolving through the cache-aware lookup fixes that (see #578).

/// Resolve the context window for `model` on the Anthropic route.
pub(crate) fn resolve(model: &str) -> usize {
    crate::alphacode_base::provider::context_limit_for_model_with_provider(model, Some("claude"))
        .unwrap_or(crate::alphacode_provider_core::DEFAULT_CONTEXT_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_message_types::StreamEvent;

    #[test]
    fn known_native_1m_model_resolves_to_one_million() {
        assert_eq!(resolve("claude-opus-5"), 1_000_000);
    }

    #[test]
    fn standard_model_keeps_two_hundred_k() {
        assert_eq!(resolve("claude-sonnet-4-5"), 200_000);
    }

    // Exercise the parent module's SSE framing and state machine.

    fn sse(event_type: &str, data: &str) -> super::super::SseEvent {
        super::super::SseEvent {
            event_type: event_type.to_string(),
            data: data.to_string(),
        }
    }

    #[test]
    fn sse_buffer_splits_on_the_blank_line_and_keeps_the_rest() {
        let mut buffer = super::super::SseBuffer::default();
        buffer.push("event: ping\ndata: {}").unwrap();
        assert!(buffer.next_event().is_none());
        // Complete the first frame and append another complete event.
        buffer
            .push("\n\nevent: message_stop\ndata: {}\n\n")
            .unwrap();
        let first = buffer.next_event().expect("first event");
        assert_eq!(first.event_type, "ping");
        assert_eq!(first.data, "{}");
        let second = buffer.next_event().expect("second event");
        assert_eq!(second.event_type, "message_stop");
        assert!(buffer.next_event().is_none());
        assert_eq!(buffer.consumed, buffer.text.len());
        // A partial event is retained until its terminating blank line arrives.
        buffer.push("event: ping\ndata: {}").unwrap();
        assert!(buffer.next_event().is_none());
        buffer.push("\n\n").unwrap();
        assert_eq!(
            buffer.next_event().expect("completed event").event_type,
            "ping"
        );
        assert!(buffer.next_event().is_none());
    }

    #[test]
    fn sse_text_flow_emits_deltas_and_a_message_end_with_stop_reason() {
        let mut state = super::super::SseStreamState::default();
        let events = super::super::process_sse_event(
            &sse(
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"text","text":""}}"#,
            ),
            &mut state,
            false,
        );
        assert!(events.is_empty(), "a text block start emits nothing");

        let events = super::super::process_sse_event(
            &sse(
                "content_block_delta",
                r#"{"index":0,"delta":{"type":"text_delta","text":"hello"}}"#,
            ),
            &mut state,
            false,
        );
        assert!(matches!(
            &events[0],
            StreamEvent::TextDelta(text) if text == "hello"
        ));

        let events = super::super::process_sse_event(
            &sse(
                "message_delta",
                r#"{"delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":9}}"#,
            ),
            &mut state,
            false,
        );
        assert!(events.is_empty());
        assert_eq!(state.output_tokens, Some(9));

        let events = super::super::process_sse_event(&sse("message_stop", "{}"), &mut state, false);
        assert!(matches!(
            &events[0],
            StreamEvent::MessageEnd { stop_reason } if stop_reason.as_deref() == Some("end_turn")
        ));
    }

    #[test]
    fn sse_tool_use_flow_accumulates_input_until_the_block_stops() {
        let mut state = super::super::SseStreamState::default();
        let events = super::super::process_sse_event(
            &sse(
                "content_block_start",
                r#"{"index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"read"}}"#,
            ),
            &mut state,
            false,
        );
        assert!(matches!(
            &events[0],
            StreamEvent::ToolUseStart { id, name } if id == "toolu_1" && name == "read"
        ));

        for partial in [r#"{"path":"#, r#""src/lib.rs"}"#] {
            let data = format!(
                r#"{{"index":1,"delta":{{"type":"input_json_delta","partial_json":{}}}}}"#,
                serde_json::to_string(partial).expect("json string")
            );
            let events = super::super::process_sse_event(
                &sse("content_block_delta", &data),
                &mut state,
                false,
            );
            assert!(matches!(&events[0], StreamEvent::ToolInputDelta(_)));
        }
        let accumulated = state
            .current_tool_use
            .as_ref()
            .expect("tool use still open")
            .input_json
            .clone();
        assert_eq!(accumulated, r#"{"path":"src/lib.rs"}"#);

        let events =
            super::super::process_sse_event(&sse("content_block_stop", "{}"), &mut state, false);
        assert!(matches!(events[0], StreamEvent::ToolUseEnd));
        assert!(state.current_tool_use.is_none());
    }

    #[test]
    fn sse_ping_surfaces_as_a_streaming_phase_and_error_as_an_error() {
        let mut state = super::super::SseStreamState::default();
        let events = super::super::process_sse_event(&sse("ping", "{}"), &mut state, false);
        assert!(matches!(
            &events[0],
            StreamEvent::ConnectionPhase {
                phase: crate::alphacode_message_types::ConnectionPhase::Streaming
            }
        ));
        let events = super::super::process_sse_event(
            &sse(
                "error",
                r#"{"type":"error","error":{"type":"overloaded_error"}}"#,
            ),
            &mut state,
            false,
        );
        assert!(matches!(&events[0], StreamEvent::Error { .. }));
        // Unknown event types are ignored, never fatal.
        let events =
            super::super::process_sse_event(&sse("some_future_event", "{}"), &mut state, false);
        assert!(events.is_empty());
    }

    #[test]
    fn sse_message_start_records_usage_and_unknown_blocks_stay_parseable() {
        let mut state = super::super::SseStreamState::default();
        let events = super::super::process_sse_event(
            &sse(
                "message_start",
                r#"{"message":{"model":"claude-sonnet-4-5","usage":{"input_tokens":100,"cache_read_input_tokens":40}}}"#,
            ),
            &mut state,
            false,
        );
        assert!(events.is_empty());
        assert_eq!(state.input_tokens, Some(100));
        assert_eq!(state.cache_read_input_tokens, Some(40));

        // A content_block_start type this build does not know deserializes
        // via the explicit catch-all instead of dropping the whole event.
        let events = super::super::process_sse_event(
            &sse(
                "content_block_start",
                r#"{"index":0,"content_block":{"type":"server_tool_use","id":"x","name":"web_search"}}"#,
            ),
            &mut state,
            false,
        );
        assert!(events.is_empty());
        assert!(state.current_tool_use.is_none());
    }

    #[test]
    fn beta_header_gains_interleaved_thinking_exactly_once() {
        let with = super::super::anthropic_beta_header_with_thinking("base-beta", true);
        assert_eq!(with, "base-beta,interleaved-thinking-2025-05-14");
        let again = super::super::anthropic_beta_header_with_thinking(&with, true);
        assert_eq!(again, with, "the flag is never duplicated");
        assert_eq!(
            super::super::anthropic_beta_header_with_thinking("base-beta", false),
            "base-beta"
        );
    }
}
