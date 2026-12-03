use super::*;

fn extract_line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>()
}

fn without_whitespace(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn leading_spaces(text: &str) -> usize {
    text.chars().take_while(|c| *c == ' ').count()
}

/// Serializes the tests that depend on the ambient terminal glyph capability.
///
/// `prefer_width_stable_system_glyphs` reads `TERM_PROGRAM`/`TERM` at render
/// time, so a test that *writes* those variables and the tests that *read* the
/// result have to exclude each other. This deliberately uses the crate-wide
/// test-env lock rather than a lock local to this module: a module-local mutex
/// only excludes the kitty test from itself, and left every other test in the
/// binary free to observe the mutated `TERM` mid-run - which is exactly how
/// `render_system_message_uses_scheduled_task_card` came to assert the kitty
/// title in a full parallel suite while passing in isolation.
fn system_glyph_env_lock() -> crate::alphacode_base::storage::TestEnvGuard {
    crate::alphacode_base::storage::lock_test_env()
}

fn gmail_draft_message(content: &str, input: serde_json::Value) -> DisplayMessage {
    DisplayMessage {
        role: "tool".to_string(),
        content: content.to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_gmail_draft".to_string(),
            name: "gmail".to_string(),
            input,
            intent: None,
            thought_signature: None,
        }),
    }
}

fn discovery_message(content: &str, input: serde_json::Value) -> DisplayMessage {
    DisplayMessage {
        role: "tool".to_string(),
        content: content.to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_discovery".to_string(),
            name: "discover_tools".to_string(),
            input,
            intent: None,
            thought_signature: None,
        }),
    }
}

#[path = "tests/system_notices.rs"]
mod system_notices;

#[path = "tests/activity_cards.rs"]
mod activity_cards;

#[path = "tests/todo_cards.rs"]
mod todo_cards;

#[path = "tests/tool_output.rs"]
mod tool_output;

#[path = "tests/assistant_content.rs"]
mod assistant_content;

#[path = "tests/discovery_cards.rs"]
mod discovery_cards;
