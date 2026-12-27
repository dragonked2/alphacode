//! Shared wire-text sanitization for every provider request path.
//!
//! Tool output is the most likely source of NUL and other C0 control bytes
//! (binary file reads, subprocess output). Once such a byte lands in session
//! history it replays on every later turn, and strict providers reject the
//! whole request with a 400 that wedges the session permanently. The 1.1.52
//! fix stripped NULs from two providers' user text only; this module is the
//! single funnel every provider conversion path applies so user, assistant,
//! reasoning, tool-result, tool-argument, and system text are all covered.
//!
//! Stripped: U+0000..=U+001F except tab, newline, and carriage return, plus
//! U+007F (DEL). Everything else — including escaped sequences such as the
//! six characters `\u0000` inside stringified JSON tool arguments — is left
//! byte-identical.

use std::borrow::Cow;

/// True for characters that must never reach a provider wire payload.
#[inline]
pub fn is_wire_control_char(c: char) -> bool {
    (c.is_control() && !matches!(c, '\t' | '\n' | '\r')) || c == '\u{7f}'
}

/// Strip wire control characters, borrowing when the text is already clean
/// (the overwhelmingly common case, so this is allocation-free per turn).
pub fn sanitize_wire_text(text: &str) -> Cow<'_, str> {
    if !text.chars().any(is_wire_control_char) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.chars().filter(|c| !is_wire_control_char(*c)).collect())
}

/// In-place variant for owned strings already built for the wire.
pub fn sanitize_wire_string(text: &mut String) {
    if text.chars().any(is_wire_control_char) {
        text.retain(|c| !is_wire_control_char(c));
    }
}

/// Recursively sanitize every string (values and object keys) in a JSON
/// wire payload. Non-string scalars are untouched; base64 image data
/// contains no control characters and passes through unchanged.
pub fn sanitize_wire_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => sanitize_wire_string(text),
        serde_json::Value::Array(items) => {
            for item in items {
                sanitize_wire_value(item);
            }
        }
        serde_json::Value::Object(map) => {
            // Keys are almost always clean field names; only rebuild the map
            // when a key actually carries a control character.
            if map.keys().any(|k| k.chars().any(is_wire_control_char)) {
                let old = std::mem::take(map);
                for (mut key, mut val) in old {
                    sanitize_wire_string(&mut key);
                    sanitize_wire_value(&mut val);
                    map.insert(key, val);
                }
            } else {
                for val in map.values_mut() {
                    sanitize_wire_value(val);
                }
            }
        }
        _ => {}
    }
}

/// Sanitize a slice of wire JSON values (a converted message list).
pub fn sanitize_wire_values(values: &mut [serde_json::Value]) {
    for value in values {
        sanitize_wire_value(value);
    }
}

/// Per-tool-call cap on streamed argument accumulation. A complete-event
/// flood otherwise grows RAM without bound: the SSE incomplete-buffer cap
/// only bounds a single unfinished frame, not thousands of complete
/// argument deltas. Real tool arguments (even a full file write) are far
/// below this.
pub const MAX_STREAM_TOOL_ARGUMENT_BYTES: usize = 4 * 1024 * 1024;

/// Append a streamed tool-argument delta under
/// [`MAX_STREAM_TOOL_ARGUMENT_BYTES`]. On overflow nothing is appended and
/// the caller must surface a stream error and drop the tool call — a
/// truncated argument string must never be executed as if complete.
pub fn push_capped_tool_argument(buffer: &mut String, delta: &str) -> Result<(), String> {
    if buffer.len().saturating_add(delta.len()) > MAX_STREAM_TOOL_ARGUMENT_BYTES {
        return Err(format!(
            "streamed tool arguments exceeded the {MAX_STREAM_TOOL_ARGUMENT_BYTES}-byte safety cap; dropping the tool call"
        ));
    }
    buffer.push_str(delta);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clean_text_borrows_unchanged() {
        let text = "hello\tworld\nline\r\nunicode: héllo → ✓";
        assert!(matches!(sanitize_wire_text(text), Cow::Borrowed(_)));
        assert_eq!(sanitize_wire_text(text), text);
    }

    #[test]
    fn strips_nul_and_c0_but_keeps_whitespace_controls() {
        assert_eq!(
            sanitize_wire_text("a\0b\u{1}c\u{8}d\u{b}e\u{c}f\u{1b}g\u{7f}h\ti\nj\rk"),
            "abcdefgh\ti\nj\rk"
        );
    }

    #[test]
    fn escaped_sequences_in_stringified_json_survive() {
        // Tool arguments travel as a JSON string; the literal escape text
        // must not be mangled, only actual control bytes are removed.
        let args = r#"{"path":"a\0b"}"#;
        assert_eq!(sanitize_wire_text(args), args);
        assert_eq!(
            sanitize_wire_text("{\"path\":\"a\0b\"}"),
            "{\"path\":\"ab\"}"
        );
    }

    #[test]
    fn value_walk_covers_nested_strings_and_keys() {
        let mut value = json!({
            "system": "sys\0tem",
            "messages": [
                {"role": "user", "content": "hi\u{2}"},
                {"role": "tool", "content": [{"type": "text", "text": "out\0put"}]},
                {"tool_calls": [{"function": {"arguments": "{\"x\":\"\u{1}\"}"}}]}
            ],
            "count": 3,
            "ok": true
        });
        sanitize_wire_value(&mut value);
        let serialized = value.to_string();
        assert!(!serialized.contains("\\u0000"), "{serialized}");
        assert_eq!(value["system"], "system");
        assert_eq!(value["messages"][1]["content"][0]["text"], "output");
        assert_eq!(value["count"], 3);

        let mut keyed = json!({"bad\0key": "v\0"});
        sanitize_wire_value(&mut keyed);
        assert_eq!(keyed["badkey"], "v");
    }
}
