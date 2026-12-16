//! Tool output regression scenarios.
use super::*;

#[test]
fn browser_failure_keeps_recovery_hint_in_narrow_collapsed_output() {
    let msg = DisplayMessage {
        role: "tool".into(),
        content: "Error: Missing host permission for the tab\n\nHint: Check site permissions before retrying.".into(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "browser_permission".into(),
            name: "browser".into(),
            input: serde_json::json!({"action": "eval", "tab_id": 14}),
            intent: None,
            thought_signature: None,
        }),
    };
    let lines = render_tool_message(&msg, 48, crate::config::DiffDisplayMode::Off);
    let rendered = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("Next: Check site permissions"),
        "{rendered}"
    );
    let recovery = lines
        .iter()
        .map(extract_line_text)
        .skip_while(|line| !line.contains("Next:"))
        .map(|line| line.trim().to_string())
        .collect::<String>();
    assert!(recovery.contains("before retrying."), "{rendered}");
    assert!(lines.iter().all(|line| line.width() <= 48));
}

#[test]
fn noisy_encoded_previews_use_compact_rows_without_changing_raw_content() {
    let encoded = r"\nia,312,u,120".repeat(1000);
    let marker = "[Output truncated: kept first 18000 and last 12000 of 75677 chars (~11k tokens)]";
    let mut rows = Vec::new();
    super::super::tool_output::push_output_preview(
        &mut rows,
        [marker, encoded.as_str()].into_iter(),
        0,
        100,
        false,
    );
    let rendered = rows
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("Output shortened"));
    assert!(rendered.contains("Encoded output"));
    assert!(!rendered.contains("~11k tokens"));
    assert!(!rendered.contains(r"\nia,312"));
    assert!(rows.iter().all(|row| row.width() <= 100));
    assert!(encoded.starts_with(r"\nia,312,u,120"));
}

#[test]
fn render_tool_message_uses_scheduled_card() {
    // Reads the ambient `TERM_PROGRAM`/`TERM` glyph capability, so it has to
    // exclude the kitty test.
    let _glyph_env = system_glyph_env_lock();
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Scheduled task 'Follow up on the scheduler test' for in 1m (id: sched_abc123)\nWorking directory: /home/jeremy/alphacode\nRelevant files: src/tui/ui_messages.rs\nTarget: resume session session_test".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("scheduled: Follow up on the scheduler test".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_schedule_card".to_string(),
            name: "schedule".to_string(),
            input: serde_json::json!({
                "task": "Follow up on the scheduler test",
                "wake_in_minutes": 1,
                "target": "resume"
            }),
            intent: None, thought_signature: None, }),
    };

    let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Off);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(plain.contains(width_stable_system_title("⏰ scheduled", "scheduled")));
    assert!(plain.contains("Will run in 1m."));
    assert!(plain.contains("Follow up on the scheduler test"));
    assert!(plain.contains("session session_test"));
    assert!(plain.contains("sched_abc123"));
    assert!(!plain.contains("✓ schedule"));
}

#[test]
fn render_tool_message_prefers_subagent_title_with_model() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "done".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("Verify subagent model (general · gpt-5.4)".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_1".to_string(),
            name: "subagent".to_string(),
            input: serde_json::json!({
                "description": "Verify subagent model",
                "subagent_type": "general"
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: String = lines[0]
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();

    assert!(rendered.contains("subagent Verify subagent model (general · gpt-5.4)"));
}

#[test]
fn render_tool_message_shows_intent_and_technical_preview_on_one_line() {
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(true);
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "ok".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_intent".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "cargo test -p alphacode render_background_task --lib",
                "intent": "Verify compact progress card"
            }),
            intent: Some("Verify compact progress card".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered = extract_line_text(&lines[0]);
    let rendered_all = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(rendered.contains("bash · Verify compact progress card · $ cargo test"));
    // The command preview lives on the row itself, never on a second line, and
    // the only extra line allowed is the short result preview.
    assert_eq!(
        lines
            .iter()
            .map(extract_line_text)
            .filter(|line| line.contains("cargo test"))
            .count(),
        1,
        "the command preview must not be repeated on its own line: {rendered_all}"
    );
    assert!(
        lines
            .iter()
            .map(extract_line_text)
            .filter(|line| !line.contains("cargo test"))
            .all(|line| line.trim() == "ok" || line.trim().is_empty()),
        "only the short output preview may follow the row: {rendered_all}"
    );
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(false);
}

/// Default (tool_call_details off): a row with an intent renders only the
/// intent; the dimmed technical preview is dropped and no fallback command
/// line is added.
#[test]
fn render_tool_message_hides_technical_preview_by_default() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "ok".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_intent".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "cargo test -p alphacode render_background_task --lib",
                "intent": "Verify compact progress card"
            }),
            intent: Some("Verify compact progress card".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered = extract_line_text(&lines[0]);

    assert!(
        rendered.contains("bash · Verify compact progress card"),
        "rendered={rendered}"
    );
    assert!(
        !rendered.contains("cargo test"),
        "technical detail should be hidden by default: {rendered}"
    );
    // No `$ command` preview line is added when details are off; the only extra
    // line may be the short result preview for a successful call.
    assert!(
        lines
            .iter()
            .map(extract_line_text)
            .all(|line| !line.contains("cargo test")),
        "the command must not appear on a separate line: {}",
        lines
            .iter()
            .map(extract_line_text)
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Even with details off, a failed tool row keeps its error summary so
/// failures stay diagnosable.
#[test]
fn render_tool_message_keeps_error_summary_when_details_hidden() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Error: command not found: cargoo".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_intent_err".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "cargoo test",
                "intent": "Run the test suite"
            }),
            intent: Some("Run the test suite".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered = extract_line_text(&lines[0]);

    assert!(
        rendered.contains("error: command not found: cargoo"),
        "the failure reason should remain visible with details hidden: {rendered}"
    );

    for (reason, expected) in [
        (
            "no engagement scope is installed for this session, so access was denied",
            "No engagement scope for this session",
        ),
        (
            "authorize requires the operator-issued engagement token",
            "Operator authorization required",
        ),
    ] {
        let mut failure = msg.clone();
        failure.content = format!("Error: {reason}");
        let rows = render_tool_message(&failure, 64, crate::config::DiffDisplayMode::Off);
        let text = rows
            .iter()
            .map(|row| extract_line_text(row))
            .collect::<String>();
        assert!(text.contains(expected), "{text}");
    }
}

/// Collapsed mode (tool_call_details off, the default): a successful bash row
/// is just its summary card — the raw stdout body no longer floods the
/// transcript. Errors keep their own rendering path.
#[test]
fn render_tool_message_collapses_bash_output_body_by_default() {
    // 80 lines exceeds the 64-line inline cap so the "+N more lines"
    // remainder marker has something to hide when details are enabled.
    let body = (1..=80)
        .map(|i| format!("build log line {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: body,
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_bash_collapse".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "cargo build",
                "intent": "Build the workspace"
            }),
            intent: Some("Build the workspace".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let collapsed: Vec<String> = lines.iter().map(extract_line_text).collect();
    assert!(
        collapsed
            .iter()
            .any(|line| line.contains("Build the workspace")),
        "summary row should render: {collapsed:?}"
    );
    assert!(
        collapsed
            .iter()
            .all(|line| !line.contains("build log line")),
        "raw stdout must stay hidden while details are off: {collapsed:?}"
    );

    // With details on, the bounded inline body (and its remainder marker)
    // comes back.
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(true);
    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(false);
    let expanded: Vec<String> = lines.iter().map(extract_line_text).collect();
    assert!(
        expanded
            .iter()
            .any(|line| line.contains("build log line 01")),
        "details-on must render the bounded body: {expanded:?}"
    );
    assert!(
        expanded.iter().any(|line| line.contains("more lines")),
        "details-on must keep the explicit remainder marker: {expanded:?}"
    );
}

/// Collapsed mode: file reads (and glob/grep) stay one-line cards too; the
/// 24-line inline preview only returns when details are enabled.
#[test]
fn render_tool_message_collapses_read_preview_by_default() {
    let body = (1..=30)
        .map(|i| format!("fn source_line_{i:02}() {{}}"))
        .collect::<Vec<_>>()
        .join("\n");
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: body,
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_read_collapse".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "src/main.rs"}),
            intent: Some("Read the entrypoint".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let collapsed: Vec<String> = lines.iter().map(extract_line_text).collect();
    assert!(
        collapsed
            .iter()
            .any(|line| line.contains("Read the entrypoint")),
        "summary row should render: {collapsed:?}"
    );
    assert!(
        collapsed
            .iter()
            .all(|line| !line.contains("fn source_line_")),
        "file body must stay hidden while details are off: {collapsed:?}"
    );

    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(true);
    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(false);
    let expanded: Vec<String> = lines.iter().map(extract_line_text).collect();
    assert!(
        expanded
            .iter()
            .any(|line| line.contains("fn source_line_01")),
        "details-on must render the bounded preview: {expanded:?}"
    );
}

#[test]
fn render_tool_message_shows_token_badge() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "x".repeat(7_600),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_2".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "src/main.rs"}),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let badge_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content.contains("1.9k tok"))
        .expect("missing token badge");

    assert_eq!(badge_span.style.fg, Some(rgb(118, 118, 118)));
}

#[test]
fn render_tool_message_shows_gmail_draft_card() {
    let msg = gmail_draft_message(
        "Draft created successfully.\nDraft ID: draft_123\nTo: bob@example.com\nSubject: Project update",
        serde_json::json!({
            "action": "draft",
            "to": "bob@example.com",
            "subject": "Project update",
            "body": "Hi Bob,\n\nThe release is ready for review."
        }),
    );

    let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Off);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(plain.contains("Gmail draft created · draft_123"), "{plain}");
    assert!(
        !plain.contains('✉'),
        "draft card should not show an icon: {plain}"
    );
    assert!(plain.contains("To: bob@example.com"), "{plain}");
    assert!(plain.contains("Subject: Project update"), "{plain}");
    assert!(
        plain.contains("The release is ready for review."),
        "{plain}"
    );
    assert!(
        !plain.contains("\"body\""),
        "must not leak raw JSON: {plain}"
    );
}

#[test]
fn render_gmail_draft_card_marks_failures_and_empty_fields() {
    let msg = gmail_draft_message(
        "Error: Gmail draft creation failed",
        serde_json::json!({ "action": "draft", "body": "" }),
    );

    let lines = render_tool_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(plain.contains("Gmail draft failed"), "{plain}");
    assert!(plain.contains("(recipient missing)"), "{plain}");
    assert!(plain.contains("(no subject)"), "{plain}");
    assert!(plain.contains("(empty body)"), "{plain}");
}

#[test]
fn render_gmail_draft_card_wraps_attachments_and_shows_complete_long_body() {
    let body = (1..=30)
        .map(|index| format!("body line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let msg = gmail_draft_message(
        "Draft created successfully.\nDraft ID: draft_long",
        serde_json::json!({
            "action": "draft",
            "to": "a-very-long-recipient-address@example.com",
            "subject": "A subject that should wrap cleanly in a narrow transcript",
            "body": body,
            "attachments": [
                "/tmp/a-very-long-quarterly-report-filename.pdf",
                "/tmp/notes.txt"
            ]
        }),
    );

    let lines = render_tool_message(&msg, 48, crate::config::DiffDisplayMode::Off);
    let rendered = lines.iter().map(extract_line_text).collect::<Vec<_>>();
    let plain = rendered.join("\n");
    let compact = without_whitespace(&plain.replace('│', ""));

    assert!(
        compact.contains("To:a-very-long-recipient-address@example.com"),
        "{plain}"
    );
    assert!(
        compact.contains("Subject:Asubjectthatshouldwrapcleanlyinanarrowtranscript"),
        "{plain}"
    );
    assert!(
        compact
            .contains("Attachments:/tmp/a-very-long-quarterly-report-filename.pdf,/tmp/notes.txt"),
        "{plain}"
    );
    assert!(plain.contains("body line 18"), "{plain}");
    assert!(plain.contains("body line 19"), "{plain}");
    assert!(plain.contains("body line 30"), "{plain}");
    assert!(
        !plain.contains("more lines"),
        "body must not be truncated: {plain}"
    );
    assert!(
        lines.iter().all(|line| line.width() <= 47),
        "draft card exceeded row width: {rendered:?}"
    );
}

#[test]
fn render_gmail_draft_card_preserves_html_like_body_text() {
    let msg = gmail_draft_message(
        "Draft created successfully.\nDraft ID: draft_html",
        serde_json::json!({
            "action": "draft",
            "to": "web@example.com",
            "subject": "HTML-ish content",
            "body": "<p>Hello <strong>team</strong></p>"
        }),
    );

    let plain = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        plain.contains("<p>Hello <strong>team</strong></p>"),
        "{plain}"
    );
}

#[test]
fn render_batch_tool_message_shows_nested_gmail_draft_card() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] gmail ---\nDraft created successfully.\nDraft ID: nested_123\nTo: nested@example.com\nSubject: Nested\n\nCompleted: 1 succeeded, 0 failed".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_batch_gmail".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [{
                    "tool": "gmail",
                    "parameters": {
                        "action": "draft",
                        "to": "nested@example.com",
                        "subject": "Nested",
                        "body": "Created inside a batch"
                    }
                }]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Off);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        plain.contains("Gmail draft created · nested_123"),
        "{plain}"
    );
    assert!(plain.contains("Created inside a batch"), "{plain}");
}

#[test]
fn render_batch_tool_message_shows_flat_and_nested_subcall_intents() {
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(true);
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] read ---\nflat output\n\n--- [2] read ---\nnested output\n\nCompleted: 2 succeeded, 0 failed".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_batch_intents".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {
                        "tool": "read",
                        "intent": "Inspect flat batch input",
                        "file_path": "src/flat.rs"
                    },
                    {
                        "tool": "read",
                        "parameters": {
                            "intent": "Inspect nested batch input",
                            "file_path": "src/nested.rs"
                        }
                    }
                ]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let plain = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        plain.contains("read · Inspect flat batch input ·"),
        "{plain}"
    );
    assert!(
        plain.contains("read · Inspect nested batch input ·"),
        "{plain}"
    );
    assert!(plain.contains("flat.rs"), "{plain}");
    assert!(plain.contains("nested.rs"), "{plain}");
    crate::alphacode_tui::tui::ui::tools_ui::tests_tool_call_details_override::set(false);
}

#[test]
fn render_tool_message_colors_high_token_badge() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "x".repeat(48_000),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_3".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "src/main.rs"}),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let badge_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content.contains("12k tok"))
        .expect("missing token badge");

    assert_eq!(badge_span.style.fg, Some(rgb(224, 118, 118)));
}

#[test]
fn render_tool_message_shows_inline_diff_for_pascal_case_multiedit() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Edited demo.txt\n\nApplied:\n  ✓ Edit 1: replaced 1 occurrence\n\nTotal: 1 applied, 0 failed\n"
            .to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("demo.txt".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_multiedit_pascal".to_string(),
            name: "MultiEdit".to_string(),
            input: serde_json::json!({
                "file_path": "demo.txt",
                "edits": [
                    {"old_string": "old line\n", "new_string": "new line\n"}
                ]
            }),
            intent: None, thought_signature: None, }),
    };

    let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Inline);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(plain.contains("┌─ diff"), "plain={plain}");
    assert!(plain.contains("old line"), "plain={plain}");
    assert!(plain.contains("new line"), "plain={plain}");
}

#[test]
fn render_tool_message_shows_numbered_write_result_diff_after_input_compaction() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Created /tmp/head-to-head.html (2 lines):\n1+ <!doctype html>\n2+ <html lang=\"en\">\n..."
            .to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("/tmp/head-to-head.html".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_write_compacted".to_string(),
            name: "write".to_string(),
            input: serde_json::json!({"file_path": "/tmp/head-to-head.html"}),
            intent: Some("Create an honest data-driven benchmark comparison page".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Inline);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        lines[0].spans.iter().any(|span| span.content == "+2"),
        "plain={plain}"
    );
    assert!(plain.contains("┌─ diff"), "plain={plain}");
    assert!(plain.contains("<!doctype html>"), "plain={plain}");
    assert!(plain.contains("<html lang=\"en\">"), "plain={plain}");
}

#[test]
fn render_tool_message_never_draws_an_empty_edit_diff_frame() {
    for (name, content) in [
        ("write", "Created empty.txt (0 lines):\n"),
        ("edit", "Edited demo.txt: replaced 1 occurrence(s)"),
        (
            "multiedit",
            "Edited demo.txt\n\nTotal: 1 applied, 0 failed\n",
        ),
        ("patch", "Patch applied successfully"),
        ("apply_patch", "✓ demo.txt: modified (1 hunks)"),
    ] {
        let msg = DisplayMessage {
            role: "tool".to_string(),
            content: content.to_string(),
            tool_calls: Vec::new(),
            duration_secs: None,
            title: Some("demo.txt".to_string()),
            tool_data: Some(crate::message::ToolCall {
                id: format!("call_{name}_compacted"),
                name: name.to_string(),
                input: serde_json::json!({"file_path": "demo.txt"}),
                intent: None,
                thought_signature: None,
            }),
        };

        let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Inline);
        let plain = lines
            .iter()
            .map(extract_line_text)
            .collect::<Vec<_>>()
            .join("\n");

        assert!(!plain.contains("┌─ diff"), "tool={name}, plain={plain}");
        assert!(!plain.contains("(+0 -0)"), "tool={name}, plain={plain}");
    }
}

#[test]
fn render_tool_message_marks_failed_apply_patch_without_empty_diff() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content:
            "[apply_patch] ✗ /tmp/main.rs: Failed to find expected lines in /tmp/main.rs:\nfn missing() {}"
                .to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("/tmp/main.rs".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_apply_patch_failed".to_string(),
            name: "apply_patch".to_string(),
            input: serde_json::json!({"file_path": "/tmp/main.rs"}),
            intent: Some("Replace the benchmark placeholder".to_string()),
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 100, crate::config::DiffDisplayMode::Inline);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        plain.trim_start().starts_with("✖  apply_patch"),
        "plain={plain}"
    );
    assert!(!plain.contains("┌─ diff"), "plain={plain}");
    assert!(!plain.contains("(+0 -0)"), "plain={plain}");
}

#[test]
fn render_tool_message_inline_mode_renders_diffs_up_to_the_line_limit() {
    let old = (1..=7)
        .map(|i| format!("old line {i}\n"))
        .collect::<String>();
    let new = (1..=7)
        .map(|i| format!("new line {i} suffix_{i}_abcdefghijklmnopqrstuvwxyz0123456789\n"))
        .collect::<String>();
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Edited demo.txt".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("demo.txt".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_edit_inline_truncated".to_string(),
            name: "edit".to_string(),
            input: serde_json::json!({
                "file_path": "demo.txt",
                "old_string": old,
                "new_string": new,
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 40, crate::config::DiffDisplayMode::Inline);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    // MAX_INLINE_DIFF_LINES is 24. This fixture is 7 removals + 7 additions =
    // 14 diff lines, so it now renders in full and produces no truncation
    // marker. The old 12-line limit cut it to "... 2 more changes ...".
    assert!(!plain.contains("more changes"), "plain={plain}");
    // Every changed line is now visible, including the last removal that the
    // old limit dropped.
    assert!(plain.contains("old line 3"), "plain={plain}");
    assert!(plain.contains("old line 7"), "plain={plain}");
    // Per-line width truncation is unchanged: the full suffix still cannot fit.
    assert!(
        !plain.contains("new line 1 suffix_1_abcdefghijklmnopqrstuvwxyz0123456789"),
        "plain={plain}"
    );
    assert!(plain.contains("suffix_2_abcdefghijklm…"), "plain={plain}");
}

#[test]
fn render_tool_message_full_inline_mode_shows_full_diff() {
    let old = (1..=7)
        .map(|i| format!("old line {i}\n"))
        .collect::<String>();
    let new = (1..=7)
        .map(|i| format!("new line {i} suffix_{i}_abcdefghijklmnopqrstuvwxyz0123456789\n"))
        .collect::<String>();
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Edited demo.txt".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some("demo.txt".to_string()),
        tool_data: Some(crate::message::ToolCall {
            id: "call_edit_inline_full".to_string(),
            name: "edit".to_string(),
            input: serde_json::json!({
                "file_path": "demo.txt",
                "old_string": old,
                "new_string": new,
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 40, crate::config::DiffDisplayMode::FullInline);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(!plain.contains("more changes"), "plain={plain}");
    assert!(plain.contains("old line 4"), "plain={plain}");
    assert!(
        plain.contains("new line 4 suffix_4_abcdefghijklmnopqrstuvwxyz0123456789"),
        "plain={plain}"
    );
    assert!(!plain.contains('…'), "plain={plain}");
}

#[test]
fn render_tool_message_memory_recall_centered_mode_left_aligns_with_padding() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: concat!(
            "- [fact] Centered mode should keep the recall card centered\n",
            "- [preference] The user likes visible side gutters"
        )
        .to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_memory_recall_centered".to_string(),
            name: "memory".to_string(),
            input: serde_json::json!({
                "action": "recall",
                "query": "centered mode"
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();

    assert!(!rendered.is_empty(), "expected rendered recall card");
    assert!(
        rendered.iter().all(|line| line.starts_with("  ")),
        "centered recall card should include shared left padding: {rendered:?}"
    );
    assert_eq!(
        lines[0].alignment,
        Some(ratatui::layout::Alignment::Left),
        "centered recall card header should be left-aligned after padding"
    );
    assert!(
        rendered[0]
            .trim_start()
            .starts_with("💾 recalled 2 memories"),
        "unexpected recall header: {rendered:?}"
    );

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
fn render_tool_message_memory_store_centered_mode_left_aligns_with_padding() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Saved memory".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_memory_store_centered".to_string(),
            name: "memory".to_string(),
            input: serde_json::json!({
                "action": "remember",
                "category": "fact",
                "content": "Centered mode should pad saved memory cards too"
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();

    assert!(!rendered.is_empty(), "expected rendered saved-memory card");
    assert!(
        rendered.iter().all(|line| line.starts_with("  ")),
        "centered saved-memory card should include shared left padding: {rendered:?}"
    );
    assert_eq!(
        lines[0].alignment,
        Some(ratatui::layout::Alignment::Left),
        "centered saved-memory card should be left-aligned after padding"
    );

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
fn render_tool_message_shows_swarm_spawn_prompt_summary() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "spawned".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_swarm_spawn".to_string(),
            name: "swarm".to_string(),
            input: serde_json::json!({
                "action": "spawn",
                "prompt": "Extract the restart command cluster from cli commands and validate it"
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: String = lines[0]
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();

    assert!(rendered.contains("swarm spawn"), "rendered={rendered}");
    assert!(
        rendered.contains("Extract the restart command cluster"),
        "rendered={rendered}"
    );
}

#[test]
fn render_tool_message_batch_subcall_shows_swarm_dm_details() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "--- [1] swarm ---\nDone\n\nCompleted: 1 succeeded, 0 failed".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: None,
        tool_data: Some(crate::message::ToolCall {
            id: "call_batch_swarm".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({
                "tool_calls": [
                    {
                        "tool": "swarm",
                        "action": "dm",
                        "to_session": "shark",
                        "message": "Please validate the restart extraction and report back"
                    }
                ]
            }),
            intent: None,
            thought_signature: None,
        }),
    };

    let lines = render_tool_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(rendered.contains("swarm dm → shark"), "rendered={rendered}");
    assert!(
        rendered.contains("Please validate the restart"),
        "rendered={rendered}"
    );
}

#[test]
fn render_alphagrep_output_body_borders_each_line() {
    let content = "crates/foo.rs\n  symbols: 1 matched\n    - fn bar @ 1-5";
    let lines = super::super::render_alphagrep_output_body(content, 120);
    let rendered = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(rendered.contains("│ crates/foo.rs"), "rendered={rendered}");
    assert!(
        rendered.contains("│   symbols: 1 matched"),
        "rendered={rendered}"
    );
    assert!(
        rendered.contains("│     - fn bar @ 1-5"),
        "rendered={rendered}"
    );
    assert_eq!(lines.len(), 3, "one bordered line per source line");
}

#[test]
fn render_alphagrep_output_body_caps_huge_output() {
    let content = (0..1000)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let lines = super::super::render_alphagrep_output_body(&content, 120);
    // 400-line cap plus a single truncation summary line.
    assert_eq!(lines.len(), 401, "should cap the body and add a summary");
    let last = extract_line_text(&lines[lines.len() - 1]);
    assert!(last.contains("more lines"), "last={last}");
}

#[test]
fn clip_preview_line_marks_the_cut_with_an_ellipsis() {
    // A line that fits is returned untouched: no false truncation marker.
    assert_eq!(
        super::super::clip_preview_line("short line", 20),
        "short line"
    );
    // An over-budget line keeps the budget and ends in an ellipsis, so a
    // clipped row can never read like the true end of the output.
    let clipped = super::super::clip_preview_line(&"x".repeat(50), 10);
    assert_eq!(clipped.chars().count(), 10, "clipped={clipped:?}");
    assert!(clipped.ends_with('\u{2026}'), "clipped={clipped:?}");
    // Degenerate budgets stay within the budget and never panic.
    assert_eq!(super::super::clip_preview_line("abc", 1), "\u{2026}");
    assert_eq!(super::super::clip_preview_line("abc", 0), "");
    // Exact-fit boundaries are not treated as truncation.
    assert_eq!(super::super::clip_preview_line("abc", 3), "abc");
}
