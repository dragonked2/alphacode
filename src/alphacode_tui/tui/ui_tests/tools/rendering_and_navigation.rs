//! Rendering and navigation regression scenarios.
use super::*;

#[test]
fn test_render_tool_message_batch_flat_subcall_params_include_read_details() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] read ---\nok\n\n--- [2] read ---\nok\n\nCompleted: 2 succeeded, 0 failed"
            .to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_1".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {"tool": "read", "file_path": "src/session.rs", "offset": 0, "limit": 420},
                    {"tool": "read", "file_path": "src/main.rs", "offset": 2320, "limit": 220}
                ]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 3, "rendered={rendered:?}");
    assert!(
        rendered[0].contains("✓  batch 2 calls"),
        "rendered={rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("✓ read src/session.rs:0-420")),
        "missing first read subtool in {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("✓ read src/main.rs:2320-2540")),
        "missing second read subtool in {rendered:?}"
    );
}

#[test]
fn interrupted_batch_marks_only_confirmed_successes() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Error: Batch interrupted. 1 of 3 calls started. Check effects before retrying.\n[1] read succeeded\n[2] read skipped".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "stopped".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({"tool_calls": [
                {"tool":"read", "file_path":"first.rs"},
                {"tool":"read", "file_path":"second.rs"},
                {"tool":"read", "file_path":"third.rs"}
            ]}),
            intent: None,
            thought_signature: None,
        }),
    };
    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();
    assert!(
        rendered[0].contains("Interrupted, 1 skipped"),
        "{rendered:?}"
    );
    for (path, icon) in [
        ("first.rs", '\u{2713}'),
        ("second.rs", '\u{2013}'),
        ("third.rs", '?'),
    ] {
        assert!(
            rendered
                .iter()
                .any(|row| row.contains(path) && row.contains(icon)),
            "{rendered:?}"
        );
    }
}

#[test]
fn test_render_tool_message_batch_subcalls_show_individual_token_badges() {
    let msg = DisplayMessage {
            role: "tool".to_string(),
            content:
                "--- [1] read ---\n1234\n\n--- [2] grep ---\n12345678\n\nCompleted: 2 succeeded, 0 failed"
                    .to_string(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: Some(ToolCall {
                id: "call_batch_tokens".to_string(),
                name: "batch".to_string(),
                input: serde_json::json!({
                    "tool_calls": [
                        {"tool": "read", "file_path": "src/session.rs", "offset": 0, "limit": 1},
                        {"tool": "grep", "pattern": "TODO", "path": "src"}
                    ]
                }),
                intent: None, thought_signature: None, }),
        };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 3, "rendered={rendered:?}");
    assert!(
        rendered[0].contains("✓  batch 2 calls"),
        "rendered={rendered:?}"
    );
    assert!(
        rendered[1].contains("read src/session.rs:0-1") && rendered[1].contains("1 tok"),
        "rendered={rendered:?}"
    );
    assert!(
        rendered[2].contains("grep 'TODO' in src") && rendered[2].contains("2 tok"),
        "rendered={rendered:?}"
    );
}

#[test]
fn test_render_tool_message_batch_first_subcall_token_badge_with_timing_prefix() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "[tool timing: start=2026-05-14T14:10:08.525Z finish=2026-05-14T14:10:08.598Z duration=73ms] --- [1] bash ---\n12345678\n\n--- [2] bash ---\n12345678\n\nCompleted: 2 succeeded, 0 failed"
            .to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_tokens_timing_prefix".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {"tool": "bash", "command": "echo first"},
                    {"tool": "bash", "command": "echo second"}
                ]
            }),
            intent: None, thought_signature: None, }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 3, "rendered={rendered:?}");
    assert!(
        rendered[1].contains("bash $ echo first") && rendered[1].contains("2 tok"),
        "first subcall should keep its token badge despite timing prefix: {rendered:?}"
    );
    assert!(
        rendered[2].contains("bash $ echo second") && rendered[2].contains("2 tok"),
        "rendered={rendered:?}"
    );
}

#[test]
fn test_render_tool_message_batch_last_subcall_keeps_token_badge_without_trailing_newline() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] read ---\n1234\n\n--- [2] grep ---".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_tokens_no_newline".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {"tool": "read", "file_path": "src/session.rs", "offset": 0, "limit": 1},
                    {"tool": "grep", "pattern": "TODO", "path": "src"}
                ]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 3, "rendered={rendered:?}");
    assert!(
        rendered[1].contains("read src/session.rs:0-1") && rendered[1].contains("1 tok"),
        "rendered={rendered:?}"
    );
    assert!(
        rendered[2].contains("grep 'TODO' in src") && rendered[2].contains("0 tok"),
        "rendered={rendered:?}"
    );
}

#[test]
fn test_render_tool_message_batch_partial_failure_shows_all_subcalls() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] read ---
ok

--- [2] alphagrep ---
Error: missing field `mode`

--- [3] grep ---
ok

Completed: 2 succeeded, 1 failed"
            .to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_partial".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {"tool": "read", "file_path": "src/lib.rs"},
                    {"tool": "alphagrep"},
                    {"tool": "grep", "pattern": "TODO", "path": "src"}
                ]
            }),
            intent: Some("Inspect schemas".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(
        rendered[0].contains("⚠  batch · 2/3 succeeded"),
        "rendered={rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("✗ alphagrep · invalid input: missing mode")),
        "failed subcall should be attributed to alphagrep: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("✓ read src/lib.rs")),
        "successful read subcall should still be visible: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("✓ grep 'TODO' in src")),
        "successful grep subcall should still be visible: {rendered:?}"
    );
}

#[test]
fn test_render_tool_message_batch_all_failed_marks_all_children_failed() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] alphagrep ---\nError: missing field `mode`\n\n--- [2] alphagrep ---\nError: missing field `mode`\n\n--- [3] alphagrep ---\nError: missing field `mode`\n\nCompleted: 0 succeeded, 3 failed"
            .to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_all_failed".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {"tool": "alphagrep"},
                    {"tool": "alphagrep"},
                    {"tool": "alphagrep"}
                ]
            }),
            intent: None, thought_signature: None, }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(
        rendered[0].contains("✖  batch · 3/3 failed"),
        "rendered={rendered:?}"
    );
    let failed_children = rendered
        .iter()
        .filter(|line| line.contains("✗ alphagrep · invalid input: missing mode"))
        .count();
    assert_eq!(failed_children, 3, "rendered={rendered:?}");
    assert!(
        !rendered
            .iter()
            .any(|line| line.contains("✓ alphagrep") || line.contains("alphagrep missing mode")),
        "rendered={rendered:?}"
    );
}

#[test]
fn test_render_tool_message_batch_includes_start_end_read_details() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] read ---\nok\n\nCompleted: 1 succeeded, 0 failed".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_range".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {"tool": "read", "file_path": "src/tool/read.rs", "start_line": 10, "end_line": 20}
                ]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 2, "rendered={rendered:?}");
    assert!(
        rendered[0].contains("✓  batch 1 call"),
        "rendered={rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("✓ read src/tool/read.rs:10-20")),
        "missing read subtool in {rendered:?}"
    );
}

#[test]
fn test_render_batch_subcall_line_keeps_full_bash_summary_when_row_fits() {
    let tool = ToolCall {
        id: "batch-1-bash".to_string(),
        name: "bash".to_string(),
        input: serde_json::json!({
            "command": "cargo test --package alphacode --lib tui::ui::tests::render_tool_message_batch_rows_do_not_soft_wrap_on_narrow_width -- --nocapture"
        }),
        intent: None,
        thought_signature: None,
    };

    let mut lines = Vec::new();
    tools_ui::push_batch_subcall_lines(
        &mut lines,
        &tool,
        "✓",
        rgb(100, 180, 100),
        32,
        Some(160),
        None,
    );
    let rendered = extract_line_text(&lines[0]);

    assert!(
        rendered.contains("bash $ cargo test --package alphacode"),
        "rendered={rendered:?}"
    );
    assert!(rendered.contains("-- --nocapture"), "rendered={rendered:?}");
    assert!(!rendered.contains('…'), "rendered={rendered:?}");
}

/// By default (tool_call_details off) a subcall row with an intent shows only
/// the intent, not the dimmed technical summary.
#[test]
fn test_render_batch_subcall_line_hides_technical_detail_by_default() {
    let tool = ToolCall {
        id: "batch-1-read".to_string(),
        name: "read".to_string(),
        input: serde_json::json!({"file_path": "src/tui/ui_messages.rs"}),
        intent: Some("Inspect completed batch rendering".to_string()),
        thought_signature: None,
    };

    let mut lines = Vec::new();
    tools_ui::push_batch_subcall_lines(
        &mut lines,
        &tool,
        "✓",
        rgb(100, 180, 100),
        50,
        Some(120),
        None,
    );
    let rendered = extract_line_text(&lines[0]);

    assert!(
        rendered.contains("read · Inspect completed batch rendering"),
        "rendered={rendered:?}"
    );
    assert!(
        !rendered.contains("ui_messages.rs"),
        "technical detail should be hidden by default: {rendered:?}"
    );
}

#[test]
fn test_render_batch_subcall_line_shows_first_subcall_token_badge() {
    let tool = ToolCall {
        id: "alphagrep-default-mode".to_string(),
        name: "alphagrep".to_string(),
        input: serde_json::json!({
            "query": "pending_soft_interrupt",
            "path": "src/tui"
        }),
        intent: None,
        thought_signature: None,
    };

    let mut lines = Vec::new();
    tools_ui::push_batch_subcall_lines(
        &mut lines,
        &tool,
        "✓",
        rgb(100, 180, 100),
        50,
        Some(120),
        Some("query: pending_soft_interrupt\nmatches: 1 in 1 files\n"),
    );
    let rendered = extract_line_text(&lines[0]);

    assert!(
        rendered.contains("alphagrep grep 'pending_soft_interrupt'"),
        "rendered={rendered:?}"
    );
    assert!(rendered.contains("tok"), "rendered={rendered:?}");
}

#[test]
fn test_render_tool_message_batch_rows_do_not_soft_wrap_on_narrow_width() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] read ---\nok\n\nCompleted: 1 succeeded, 0 failed".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_batch_narrow".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {
                        "tool": "read",
                        "file_path": "src/tui/really/long/nested/location/ui_messages.rs",
                        "offset": 120,
                        "limit": 40
                    }
                ]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 32, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 2, "rendered={rendered:?}");
    assert!(
        rendered.iter().all(|line| line.width() <= 31),
        "rendered={rendered:?}"
    );
    assert!(rendered[1].contains('…'), "rendered={rendered:?}");
    assert!(rendered[1].contains("tok"), "rendered={rendered:?}");
}

#[test]
fn test_render_tool_message_keeps_token_badge_when_intent_is_truncated() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "ok".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_long_intent".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "cargo test --package alphacode --lib tui::ui::tests::very_long_test_name -- --nocapture"
            }),
            intent: Some(
                "Inspect and validate the extremely long wrapping behavior for tool rows"
                    .to_string(),
            ),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 48, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(!rendered.is_empty(), "rendered={rendered:?}");
    assert!(rendered[0].width() <= 47, "rendered={rendered:?}");
    assert!(rendered[0].contains('…'), "rendered={rendered:?}");
    assert!(rendered[0].contains("tok"), "rendered={rendered:?}");
}

/// With an intent present, the bash command preview must never spill onto a
/// second `$ ...` line. It renders inline when it fits and is dropped when it
/// does not.
#[test]
fn test_render_tool_message_with_intent_never_adds_second_command_line() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "ok".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_intent_no_wrap".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "set -euo pipefail; python -c 'import modal' && echo ready"
            }),
            intent: Some("Launch exactly one paid Opus canary".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 60, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(!rendered.is_empty(), "rendered={rendered:?}");
    // The row itself stays single-line. A successful call may add one short
    // result preview beneath it, but never a second `$ ...` command line.
    assert!(
        rendered.len() <= 2,
        "intent rows must stay single-line apart from the result preview: {rendered:?}"
    );
    assert!(
        rendered[1..]
            .iter()
            .all(|line| !line.trim_start().starts_with('$')),
        "rendered={rendered:?}"
    );
}

#[test]
fn test_render_tool_message_shows_skill_name_inline() {
    // The skill target must appear on the plain tool row itself, not only on
    // the dimmed detail line: `skill_manage (tui_design)`.
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "## Skill: tui_design\n\nLoaded instructions".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_skill".to_string(),
            name: "skill_manage".to_string(),
            input: serde_json::json!({ "action": "load", "name": "tui_design" }),
            intent: Some("Load TUI design guidance".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();
    let row = rendered.first().cloned().unwrap_or_default();
    assert!(
        row.contains("skill_manage"),
        "tool row should name the tool: {rendered:?}"
    );
    assert!(
        row.contains("(tui_design)"),
        "tool row should show the skill name inline: {rendered:?}"
    );
    assert!(
        row.contains("loaded"),
        "successful skill load should state its outcome: {rendered:?}"
    );
}

#[test]
fn test_render_tool_message_preserves_exact_long_skill_name_on_narrow_rows() {
    let name = "terminal-ui-accessibility-and-error-recovery";
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "loaded".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_skill_long".to_string(),
            name: "skill_manage".to_string(),
            input: serde_json::json!({ "action": "load", "name": name }),
            intent: Some("Load the selected skill".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 32, crate::config::DiffDisplayMode::Off);
    assert!(lines.iter().all(|line| line.width() <= 32));
    // Joining wrapped rows must remove layout indentation, not insert it into
    // the logical identifier whose exact spelling this assertion protects.
    let text = lines
        .iter()
        .map(extract_line_text)
        .map(|line| line.trim_start().to_string())
        .collect::<Vec<_>>()
        .join("");
    assert!(text.contains(name), "exact skill name was lost: {text:?}");
}

#[test]
fn browser_failure_copy_badge_keeps_the_suggested_action_visible() {
    let _lock = viewport_snapshot_test_lock();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
    let state = TestState {
        display_messages: vec![DisplayMessage::tool(
            concat!(
                "Error: [browser] Error: Unsupported browser action: 'get_page_content'. ",
                "Did you mean 'get_content'?",
            ),
            ToolCall {
                id: "browser-copy".to_string(),
                name: "browser".to_string(),
                input: serde_json::json!({"action": "get_page_content"}),
                intent: None,
                thought_signature: None,
            },
        )],
        messages_version: 1,
        suppress_info_widgets: true,
        ..Default::default()
    };
    let width = 74;
    let height = 24;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| draw(frame, &state)).unwrap();
    let buffer = terminal.backend().buffer();
    let text = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("✖  browser"), "{text}");
    assert!(
        text.contains(&format!("{}+⇧+S", copy_badge_alt_label())),
        "{text}"
    );
    assert!(text.contains("use 'get_content'"), "{text}");
}

#[test]
fn test_render_tool_message_keeps_bash_command_visible_when_row_is_narrow() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "2\n".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_narrow_bash".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "grep -rn \"unwrap()\" src/ --include=\"*.rs\" | wc -l"
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 18, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(
        rendered.iter().any(|line| line.contains("bash")),
        "rendered={rendered:?}"
    );
    assert!(
        rendered.iter().any(|line| line.contains('$')),
        "narrow bash tool rows should include a command preview: {rendered:?}"
    );
}
