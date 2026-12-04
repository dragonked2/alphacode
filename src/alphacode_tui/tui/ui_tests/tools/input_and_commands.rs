//! Input and commands regression scenarios.
use super::*;

#[test]
fn shell_output_keeps_failure_tail_and_indicates_folded_success() {
    tools_ui::tests_tool_call_details_override::set(false);
    let mut msg = DisplayMessage {
        role: "tool".into(),
        content: "test log\nprogress 2\nprogress 3\nprogress 4\nprogress 5\nmissing fixture\n\nExit code: 2\nHint: Check output".into(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "shell-preview".into(),
            name: "bash".into(),
            input: serde_json::json!({"command": "cargo test"}),
            intent: Some("Check tests".into()),
            thought_signature: None,
        }),
    };
    let render = |msg: &DisplayMessage| {
        render_tool_message(msg, 100, crate::config::DiffDisplayMode::Off)
            .iter()
            .map(extract_line_text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let failed = render(&msg);
    for marker in ["exit 2", "cargo test", "missing fixture", "2 more lines"] {
        assert!(failed.contains(marker), "missing {marker}: {failed}");
    }
    assert!(!failed.contains("test log"), "{failed}");
    assert!(!failed.lines().next().unwrap().contains("tok"), "{failed}");

    msg.content = "Error: Command exited with status 1\n\nTraceback (most recent call last):\n  File test.py, line 5\nFileNotFoundError: [Errno 2] No such file or directory: '/c/Users/me/list.txt'\n\nExit code: 1".into();
    let python_failure = render(&msg);
    assert!(!python_failure.contains("File test.py"), "{python_failure}");
    assert!(
        python_failure.contains("FileNotFoundError:"),
        "{python_failure}"
    );
    assert!(
        python_failure.contains("/c/Users/me/list.txt"),
        "{python_failure}"
    );
    assert!(
        !python_failure.contains("error: Command exited"),
        "{python_failure}"
    );

    msg.content = (0..70).map(|n| format!("result {n}\n")).collect();
    let folded = render(&msg);
    assert!(
        folded.contains("✓  bash · Check tests")
            && !folded.contains("output hidden")
            && !folded.contains("result 0"),
        "{folded}"
    );
    tools_ui::tests_tool_call_details_override::set(true);
    let expanded = render(&msg);
    tools_ui::tests_tool_call_details_override::set(false);
    assert!(
        expanded.contains("result 0") && expanded.contains("6 more lines"),
        "{expanded}"
    );
}

#[test]
fn test_summarize_apply_patch_input_ignores_begin_marker() {
    let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-old\n+new\n*** End Patch\n";
    let summary = tools_ui::summarize_apply_patch_input(patch);
    assert_eq!(summary, "src/lib.rs (6 lines)");
}

#[test]
fn test_summarize_apply_patch_input_multiple_files() {
    let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-a\n+b\n*** Update File: b.txt\n@@\n-c\n+d\n*** End Patch\n";
    let summary = tools_ui::summarize_apply_patch_input(patch);
    assert_eq!(summary, "a.txt, b.txt (10 lines)");
}

#[test]
fn test_summarize_apply_patch_input_limits_long_file_lists() {
    let patch = "*** Begin Patch\n*** Update File: a.txt\n*** Update File: b.txt\n*** Update File: c.txt\n*** Update File: d.txt\n*** End Patch\n";
    let summary = tools_ui::summarize_apply_patch_input(patch);
    assert_eq!(summary, "a.txt, b.txt, c.txt, +1 more (6 lines)");
}

#[test]
fn test_extract_apply_patch_primary_file() {
    let patch = "*** Begin Patch\n*** Add File: new/file.rs\n+fn main() {}\n*** End Patch\n";
    let file = tools_ui::extract_apply_patch_primary_file(patch);
    assert_eq!(file.as_deref(), Some("new/file.rs"));
}

#[test]
fn test_batch_subcall_params_supports_flat_and_nested_shapes() {
    let flat = serde_json::json!({
        "tool": "read",
        "file_path": "src/session.rs",
        "offset": 0,
        "limit": 420
    });
    let nested = serde_json::json!({
        "tool": "read",
        "parameters": {
            "file_path": "src/main.rs",
            "offset": 2320,
            "limit": 220
        }
    });

    let flat_params = tools_ui::batch_subcall_params(&flat);
    let nested_params = tools_ui::batch_subcall_params(&nested);

    assert_eq!(flat_params["file_path"], "src/session.rs");
    assert_eq!(flat_params["offset"], 0);
    assert_eq!(flat_params["limit"], 420);

    assert_eq!(nested_params["file_path"], "src/main.rs");
    assert_eq!(nested_params["offset"], 2320);
    assert_eq!(nested_params["limit"], 220);
}

#[test]
fn test_batch_subcall_params_excludes_name_key() {
    let with_name = serde_json::json!({
        "name": "read",
        "file_path": "src/lib.rs",
        "offset": 0,
        "limit": 100
    });
    let params = tools_ui::batch_subcall_params(&with_name);
    assert_eq!(params["file_path"], "src/lib.rs");
    assert_eq!(params["offset"], 0);
    assert!(params.get("name").is_none());
    assert!(params.get("tool").is_none());
}

#[test]
fn test_batch_subcall_intent_supports_flat_and_nested_shapes() {
    let flat = serde_json::json!({
        "tool": "read",
        "intent": "Inspect flat input",
        "file_path": "src/lib.rs"
    });
    let nested = serde_json::json!({
        "tool": "read",
        "parameters": {
            "intent": "Inspect nested input",
            "file_path": "src/main.rs"
        }
    });

    let flat_params = tools_ui::batch_subcall_params(&flat);
    let nested_params = tools_ui::batch_subcall_params(&nested);

    assert_eq!(
        tools_ui::batch_subcall_intent(&flat, &flat_params).as_deref(),
        Some("Inspect flat input")
    );
    assert_eq!(
        tools_ui::batch_subcall_intent(&nested, &nested_params).as_deref(),
        Some("Inspect nested input")
    );
}

#[test]
fn test_parse_batch_sub_outputs_strips_footer_and_tracks_errors() {
    let content = "--- [1] read ---\n1234\n\n--- [2] grep ---\nError: 12345678\n\nCompleted: 1 succeeded, 1 failed";

    let results = tools_ui::parse_batch_sub_outputs(content);

    assert_eq!(results.len(), 2);
    assert_eq!(results[0].content, "1234");
    assert!(!results[0].errored);
    assert_eq!(results[1].content, "Error: 12345678");
    assert!(results[1].errored);
}

#[test]
fn test_parse_batch_sub_outputs_keeps_final_header_without_trailing_newline() {
    let content = "--- [1] read ---\n1234\n\n--- [2] grep ---";

    let results = tools_ui::parse_batch_sub_outputs(content);

    assert_eq!(results.len(), 2, "results={results:?}");
    assert_eq!(results[0].content, "1234");
    assert_eq!(results[1].content, "");
    assert!(!results[1].errored);
}

#[test]
fn test_tool_summary_gmail_actions() {
    let search = ToolCall {
        id: "call_gmail_search".to_string(),
        name: "gmail".to_string(),
        input: serde_json::json!({
            "action": "search",
            "query": "from:alice subject:invoice",
            "max_results": 5
        }),
        intent: None,
        thought_signature: None,
    };
    let summary = tools_ui::get_tool_summary_with_budget(&search, 50, Some(50));
    assert!(summary.starts_with("search "), "summary={summary:?}");
    assert!(summary.contains("from:alice"), "summary={summary:?}");

    let read = ToolCall {
        id: "call_gmail_read".to_string(),
        name: "gmail".to_string(),
        input: serde_json::json!({
            "action": "read",
            "message_id": "18f2ab34cd56ef78"
        }),
        intent: None,
        thought_signature: None,
    };
    let summary = tools_ui::get_tool_summary_with_budget(&read, 50, Some(50));
    assert!(summary.starts_with("read "), "summary={summary:?}");

    let send = ToolCall {
        id: "call_gmail_send".to_string(),
        name: "gmail".to_string(),
        input: serde_json::json!({
            "action": "send",
            "to": "bob@example.com",
            "subject": "hello"
        }),
        intent: None,
        thought_signature: None,
    };
    let summary = tools_ui::get_tool_summary_with_budget(&send, 50, Some(50));
    assert!(
        summary.contains("send") && summary.contains("bob@example.com"),
        "summary={summary:?}"
    );

    let bare = ToolCall {
        id: "call_gmail_labels".to_string(),
        name: "gmail".to_string(),
        input: serde_json::json!({ "action": "labels" }),
        intent: None,
        thought_signature: None,
    };
    let summary = tools_ui::get_tool_summary_with_budget(&bare, 50, Some(50));
    assert_eq!(summary, "labels");
}

#[test]
fn test_tool_activity_detail_prefixes_intent_for_gmail_and_browser() {
    tools_ui::tests_tool_call_details_override::set(true);
    let gmail = ToolCall {
        id: "call_gmail_intent".to_string(),
        name: "gmail".to_string(),
        input: serde_json::json!({
            "action": "search",
            "query": "is:unread",
            "intent": "Check unread mail"
        }),
        intent: Some("Check unread mail".to_string()),
        thought_signature: None,
    };
    let detail = tools_ui::get_tool_activity_detail(&gmail);
    assert!(detail.starts_with("Check unread mail"), "detail={detail:?}");
    assert!(detail.contains("is:unread"), "detail={detail:?}");

    let browser = ToolCall {
        id: "call_browser_intent".to_string(),
        name: "browser".to_string(),
        input: serde_json::json!({
            "action": "open",
            "url": "https://example.com",
            "intent": "Open docs page"
        }),
        intent: Some("Open docs page".to_string()),
        thought_signature: None,
    };
    let detail = tools_ui::get_tool_activity_detail(&browser);
    assert!(detail.starts_with("Open docs page"), "detail={detail:?}");
    assert!(detail.contains("example.com"), "detail={detail:?}");
    tools_ui::tests_tool_call_details_override::set(false);
}

/// By default (tool_call_details off) the activity detail is the intent alone.
#[test]
fn test_tool_activity_detail_hides_technical_summary_by_default() {
    let gmail = ToolCall {
        id: "call_gmail_intent_only".to_string(),
        name: "gmail".to_string(),
        input: serde_json::json!({
            "action": "search",
            "query": "is:unread",
            "intent": "Check unread mail"
        }),
        intent: Some("Check unread mail".to_string()),
        thought_signature: None,
    };
    let detail = tools_ui::get_tool_activity_detail(&gmail);
    assert_eq!(detail, "Check unread mail");
}

#[test]
fn test_tool_summary_covers_action_shaped_tools_and_fallback() {
    let cases: Vec<(&str, serde_json::Value, &str)> = vec![
        (
            "schedule",
            serde_json::json!({ "action": "create", "task": "check CI status" }),
            "create",
        ),
        (
            "schedule",
            serde_json::json!({ "action": "cancel", "schedule_id": "sched_123" }),
            "cancel",
        ),
        (
            "skill_manage",
            serde_json::json!({ "action": "load", "name": "frontend-design" }),
            // The target skill renders inline next to the tool name
            // (`skill_manage (frontend-design)`), so the summary is just the action.
            "load",
        ),
        (
            "invalid",
            serde_json::json!({ "tool": "bash", "error": "missing command" }),
            "bash: missing command",
        ),
        (
            "discover_tools",
            serde_json::json!({ "category": "databases", "reason": "need a db" }),
            "browse databases",
        ),
        (
            "discover_tools",
            serde_json::json!({
                "action": "suggest",
                "category": "payments",
                "suggestion_kind": "known_product",
                "product_name": "Stripe sandbox MCP"
            }),
            "suggest Stripe sandbox MCP",
        ),
        // Unknown/unmatched tools fall back to the action field.
        (
            "request_permission",
            serde_json::json!({ "action": "push", "description": "push commits" }),
            "push",
        ),
    ];
    for (name, input, expected_prefix) in cases {
        let tool = ToolCall {
            id: format!("call_{name}"),
            name: name.to_string(),
            input,
            intent: None,
            thought_signature: None,
        };
        let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(60));
        assert!(
            summary.starts_with(expected_prefix),
            "tool={name} summary={summary:?} expected prefix {expected_prefix:?}"
        );
    }
}

#[test]
fn test_tool_summary_read_supports_start_line_end_line() {
    let tool = ToolCall {
        id: "call_read_range".to_string(),
        name: "read".to_string(),
        input: serde_json::json!({
            "file_path": "src/tool/read.rs",
            "start_line": 10,
            "end_line": 20
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(40));
    assert!(summary.contains("read.rs:10-20"), "summary={summary:?}");
}

#[test]
fn test_tool_summary_path_truncation_keeps_filename_tail() {
    let tool = ToolCall {
        id: "call_read_tail".to_string(),
        name: "read".to_string(),
        input: serde_json::json!({
            "file_path": "src/tui/really/long/nested/location/ui_messages.rs",
            "offset": 120,
            "limit": 40
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(28));

    assert!(summary.contains("ui_messages.rs"), "summary={summary:?}");
    assert!(summary.contains(":120-160"), "summary={summary:?}");
    assert!(summary.contains('…'), "summary={summary:?}");
    assert!(unicode_width::UnicodeWidthStr::width(summary.as_str()) <= 28);
}

#[test]
fn test_tool_summary_grep_truncation_prefers_middle() {
    let tool = ToolCall {
        id: "call_grep_middle".to_string(),
        name: "grep".to_string(),
        input: serde_json::json!({
            "pattern": "prefix_[A-Z0-9]+_important_middle_token_[a-z]+_suffix",
            "path": "src/some/really/long/module"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(34));

    assert!(
        summary.contains("importan") || summary.contains("token"),
        "summary={summary:?}"
    );
    assert!(
        summary.contains("suffix") || summary.contains("module"),
        "summary={summary:?}"
    );
    assert!(summary.contains('…'), "summary={summary:?}");
    assert!(unicode_width::UnicodeWidthStr::width(summary.as_str()) <= 34);
}

#[test]
fn test_tool_summary_bash_truncation_keeps_start_and_end() {
    let tool = ToolCall {
        id: "call_bash_middle".to_string(),
        name: "bash".to_string(),
        input: serde_json::json!({
            "command": "cargo test --package alphacode --lib tui::ui::tests::render_tool_message_batch_flat_subcall_params_include_read_details -- --nocapture"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 32, Some(34));

    assert!(summary.starts_with("$ cargo"), "summary={summary:?}");
    assert!(
        summary.contains("nocapture") || summary.contains("read_details"),
        "summary={summary:?}"
    );
    assert!(summary.contains('…'), "summary={summary:?}");
    assert!(unicode_width::UnicodeWidthStr::width(summary.as_str()) <= 34);
}

#[test]
fn test_tool_summary_bash_keeps_full_command_when_width_fits() {
    let tool = ToolCall {
        id: "call_bash_full".to_string(),
        name: "bash".to_string(),
        input: serde_json::json!({
            "command": "cargo test --package alphacode --lib tui::ui::tests::render_tool_message_batch_rows_do_not_soft_wrap_on_narrow_width -- --nocapture"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 32, Some(160));

    assert_eq!(
        summary,
        "$ cargo test --package alphacode --lib tui::ui::tests::render_tool_message_batch_rows_do_not_soft_wrap_on_narrow_width -- --nocapture"
    );
    assert!(!summary.contains('…'), "summary={summary:?}");
}

#[test]
fn test_alphagrep_summary_uses_default_grep_mode_query() {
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

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(120));

    assert_eq!(summary, "grep 'pending_soft_interrupt'");
}

#[test]
fn test_common_tool_summaries_keep_full_text_when_row_budget_fits() {
    let cases = vec![
        (
            ToolCall {
                id: "read-wide".to_string(),
                name: "read".to_string(),
                input: serde_json::json!({
                    "file_path": "src/tui/ui_messages.rs",
                    "offset": 120,
                    "limit": 40
                }),
                intent: None,
                thought_signature: None,
            },
            "src/tui/ui_messages.rs:120-160",
        ),
        (
            ToolCall {
                id: "grep-wide".to_string(),
                name: "grep".to_string(),
                input: serde_json::json!({
                    "pattern": "render_batch_subcall_line",
                    "path": "src/tui"
                }),
                intent: None,
                thought_signature: None,
            },
            "'render_batch_subcall_line' in src/tui",
        ),
        (
            ToolCall {
                id: "glob-wide".to_string(),
                name: "glob".to_string(),
                input: serde_json::json!({
                    "pattern": "src/tui/**/*.rs"
                }),
                intent: None,
                thought_signature: None,
            },
            "'src/tui/**/*.rs'",
        ),
        (
            ToolCall {
                id: "webfetch-wide".to_string(),
                name: "webfetch".to_string(),
                input: serde_json::json!({
                    "url": "https://example.com/docs/api/reference"
                }),
                intent: None,
                thought_signature: None,
            },
            "https://example.com/docs/api/reference",
        ),
        (
            ToolCall {
                id: "open-wide".to_string(),
                name: "open".to_string(),
                input: serde_json::json!({
                    "action": "open",
                    "target": "src/tui/ui.rs"
                }),
                intent: None,
                thought_signature: None,
            },
            "open src/tui/ui.rs",
        ),
        (
            ToolCall {
                id: "memory-wide".to_string(),
                name: "memory".to_string(),
                input: serde_json::json!({
                    "action": "recall",
                    "query": "tool summary truncation"
                }),
                intent: None,
                thought_signature: None,
            },
            "recall 'tool summary truncation'",
        ),
        (
            ToolCall {
                id: "codesearch-wide".to_string(),
                name: "codesearch".to_string(),
                input: serde_json::json!({
                    "query": "rust unicode width truncation examples"
                }),
                intent: None,
                thought_signature: None,
            },
            "'rust unicode width truncation examples'",
        ),
        (
            ToolCall {
                id: "debug-wide".to_string(),
                name: "debug_socket".to_string(),
                input: serde_json::json!({
                    "command": "tester:list"
                }),
                intent: None,
                thought_signature: None,
            },
            "tester:list",
        ),
    ];

    for (tool, expected) in cases {
        let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
        assert_eq!(summary, expected, "tool={tool:?} summary={summary:?}");
        assert!(!summary.contains('…'), "tool={tool:?} summary={summary:?}");
    }
}

#[test]
fn test_debug_socket_summary_hides_transient_missing_input() {
    let tool = ToolCall {
        id: "debug-start".to_string(),
        name: "debug_socket".to_string(),
        input: serde_json::Value::Null,
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(summary, "");
}

#[test]
fn test_tool_summary_browser_open_shows_url() {
    let tool = ToolCall {
        id: "browser-open".to_string(),
        name: "browser".to_string(),
        input: serde_json::json!({
            "action": "open",
            "url": "https://example.com/docs/reference/browser-tool"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(
        summary,
        "open https://example.com/docs/reference/browser-tool"
    );
}

#[test]
fn test_tool_summary_browser_content_aliases_show_effective_format() {
    for (action, format) in [
        ("get_content", "text"),
        ("get_page_content", "text"),
        ("getPageContent", "text"),
        ("html", "html"),
    ] {
        let tool = ToolCall {
            id: "browser-content".to_string(),
            name: "browser".to_string(),
            input: serde_json::json!({ "action": action, "selector": "main" }),
            intent: None,
            thought_signature: None,
        };
        let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(100));
        assert_eq!(summary, format!("content {format} main"));
    }
}

#[test]
fn test_tool_summary_browser_type_hides_typed_text() {
    let tool = ToolCall {
        id: "browser-type".to_string(),
        name: "browser".to_string(),
        input: serde_json::json!({
            "action": "type",
            "selector": "#password",
            "text": "super-secret-value"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(summary, "type #password (18 chars)");
    assert!(
        !summary.contains("super-secret-value"),
        "summary={summary:?}"
    );
}

#[test]
fn test_tool_summary_browser_type_without_selector_still_hides_text() {
    let tool = ToolCall {
        id: "browser-type-no-selector".to_string(),
        name: "browser".to_string(),
        input: serde_json::json!({
            "action": "type",
            "text": "secret-token-123"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(summary, "type (16 chars)");
    assert!(!summary.contains("secret-token-123"), "summary={summary:?}");
}

#[test]
fn test_tool_summary_browser_eval_truncates_script() {
    let tool = ToolCall {
        id: "browser-eval".to_string(),
        name: "browser".to_string(),
        input: serde_json::json!({
            "action": "eval",
            "script": "return window.__APP_STATE__?.reallyLongNestedValue?.items?.map(item => item.name).join(', ')"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(34));
    assert!(summary.starts_with("eval "), "summary={summary:?}");
    assert!(summary.contains('…'), "summary={summary:?}");
    assert!(unicode_width::UnicodeWidthStr::width(summary.as_str()) <= 34);
}

#[test]
fn test_tool_summary_alphagrep_smart_uses_terms_subject_relation() {
    let tool = ToolCall {
        id: "alphagrep-smart-terms".to_string(),
        name: "alphagrep".to_string(),
        input: serde_json::json!({
            "mode": "smart",
            "terms": ["subject:alphagrep", "relation:build_args", "path:src/tool"]
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(summary, "smart alphagrep:build_args");
}

#[test]
fn test_tool_summary_alphagrep_smart_uses_query_subject_relation() {
    let tool = ToolCall {
        id: "alphagrep-smart-query".to_string(),
        name: "alphagrep".to_string(),
        input: serde_json::json!({
            "mode": "smart",
            "query": "subject:alphagrep relation:build_args path:src/tool"
        }),
        intent: None,
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(summary, "smart alphagrep:build_args");
}

#[test]
fn test_tool_summary_bg_infers_wait_from_intent_when_action_missing() {
    let tool = ToolCall {
        id: "bg-intent-only".to_string(),
        name: "bg".to_string(),
        input: serde_json::json!({
            "intent": "Wait for library tests",
            "latest": true
        }),
        intent: Some("Wait for library tests".to_string()),
        thought_signature: None,
    };

    let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
    assert_eq!(summary, "wait");
}

#[test]
fn test_tool_error_reason_outranks_long_intent_and_stays_visible() {
    let msg = DisplayMessage {
        role: "tool".to_string(),
        content: "Error: invalid type: null, expected a boolean".to_string(),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: Some(ToolCall {
            id: "call_error".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({ "command": "echo ok" }),
            intent: Some(
                "Inspect shared checkout changes and available build environment".to_string(),
            ),
            thought_signature: None,
        }),
    };

    let text = render_tool_message(&msg, 48, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("invalid type: null"),
        "error reason hidden: {text}"
    );
    assert!(
        !text.contains("Inspect shared checkout"),
        "intent displaced the error: {text}"
    );
}

#[test]
fn browser_failure_recovery_is_visible_on_narrow_transcript_rows() {
    const ERROR: &str = concat!(
        "Error: [browser] Error: Unsupported browser action: 'get_page_content'. ",
        "Did you mean 'get_content'? Valid actions: open, snapshot, get_content.",
    );
    let intent = "Read page text after checking the attached browser tab";
    let browser = DisplayMessage::tool(
        ERROR,
        ToolCall {
            id: "browser".to_string(),
            name: "browser".to_string(),
            input: serde_json::json!({"action": "get_page_content"}),
            intent: Some(intent.to_string()),
            thought_signature: None,
        },
    );
    let batch = DisplayMessage::tool(
        format!("--- [1] browser ---\n{ERROR}\n\nCompleted: 0 succeeded, 1 failed"),
        ToolCall {
            id: "batch".to_string(),
            name: "batch".to_string(),
            input: serde_json::json!({"tool_calls": [
                {"tool": "browser", "intent": intent, "parameters": {"action": "get_page_content"}}
            ]}),
            intent: None,
            thought_signature: None,
        },
    );
    let search = DisplayMessage::tool(
        format!("## Found 1 results for 'browser'\n\n```\n{ERROR}\n```"),
        ToolCall {
            id: "search".to_string(),
            name: "session_search".to_string(),
            input: serde_json::json!({"query": "browser"}),
            intent: None,
            thought_signature: None,
        },
    );

    let width = 40;
    let height = 14;
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let lines = [&search, &browser, &batch]
                .into_iter()
                .flat_map(|msg| {
                    render_tool_message(msg, width, crate::config::DiffDisplayMode::Off)
                })
                .collect::<Vec<_>>();
            assert!(lines.iter().all(|line| line.width() <= width as usize));
            frame.render_widget(ratatui::widgets::Paragraph::new(lines), frame.area());
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text = (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("✓  session_search"), "{text}");
    assert!(text.contains("✖  browser"), "{text}");
    assert!(text.contains("✗ browser"), "{text}");
    assert_eq!(text.matches("'get_page_content'").count(), 2, "{text}");
    assert_eq!(text.matches("'get_content'").count(), 2, "{text}");
    assert!(!text.contains("Read page text"), "{text}");
    assert!(!text.contains("Valid actions"), "{text}");
}

/// Regression for https://github.com/dragonked2/alphacode/issues/284:
/// While a tool call is still streaming, its arguments arrive separately and
/// `input` is `null` (or an empty object) for many render frames. The summary
/// must not show "action missing" / "command missing" placeholders in that
/// window; it should be empty so only the tool name renders.
#[test]
fn test_action_tools_hide_missing_placeholder_for_streaming_input() {
    let action_tools = [
        "bg",
        "swarm",
        "initiative",
        "selfdev",
        "side_panel",
        "memory",
    ];
    let transient_inputs = [serde_json::Value::Null, serde_json::json!({})];

    for name in action_tools {
        for input in &transient_inputs {
            let tool = ToolCall {
                id: format!("{name}-streaming"),
                name: name.to_string(),
                input: input.clone(),
                intent: None,
                thought_signature: None,
            };

            let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
            assert!(
                !summary.contains("missing"),
                "tool={name} input={input} summary={summary:?}"
            );
            assert_eq!(
                summary, "",
                "transient streaming input should yield an empty summary: tool={name} input={input}"
            );
        }
    }
}

/// Even when a tool call carries a populated, valid input object, a missing
/// `action` field must degrade to the tool name rather than the alarming
/// "action missing" placeholder.
#[test]
fn test_action_tools_degrade_to_tool_name_when_action_absent() {
    let cases = [
        ("bg", serde_json::json!({ "task_id": "abc" })),
        ("swarm", serde_json::json!({ "to_session": "worker-1" })),
        ("initiative", serde_json::json!({ "id": "plan-1" })),
        ("memory", serde_json::json!({ "query": "notes" })),
    ];

    for (name, input) in cases {
        let tool = ToolCall {
            id: format!("{name}-no-action"),
            name: name.to_string(),
            input,
            intent: None,
            thought_signature: None,
        };

        let summary = tools_ui::get_tool_summary_with_budget(&tool, 50, Some(200));
        assert!(
            !summary.contains("missing"),
            "tool={name} summary={summary:?}"
        );
    }
}

/// The live activity line should surface the model-provided `intent` for any
/// tool (including swarm) ahead of the technical summary when tool call
/// details are enabled.
#[test]
fn test_activity_detail_prefers_intent_and_appends_summary() {
    tools_ui::tests_tool_call_details_override::set(true);
    let tool = ToolCall {
        id: "swarm-1".to_string(),
        name: "swarm".to_string(),
        input: serde_json::json!({
            "intent": "Spin up a worker for the parser fix",
            "action": "spawn",
            "prompt": "Fix the parser bug in crates/parser"
        }),
        intent: Some("Spin up a worker for the parser fix".to_string()),
        thought_signature: None,
    };

    let detail = tools_ui::get_tool_activity_detail(&tool);
    assert!(
        detail.starts_with("Spin up a worker for the parser fix"),
        "intent should lead the activity detail: {detail:?}"
    );
    assert!(
        detail.contains("spawn"),
        "technical summary should still appear: {detail:?}"
    );
    tools_ui::tests_tool_call_details_override::set(false);
}

/// When the `ToolCall.intent` field is not populated yet (e.g. streamed input
/// parsed but intent refresh missed), fall back to the raw `intent` input key.
#[test]
fn test_activity_detail_falls_back_to_input_intent_field() {
    let tool = ToolCall {
        id: "swarm-2".to_string(),
        name: "swarm".to_string(),
        input: serde_json::json!({
            "intent": "Check on worker progress",
            "action": "status",
            "target_session": "worker-1"
        }),
        intent: None,
        thought_signature: None,
    };

    let detail = tools_ui::get_tool_activity_detail(&tool);
    assert!(
        detail.starts_with("Check on worker progress"),
        "input intent should be used when the field is unset: {detail:?}"
    );
}

/// Without an intent, the activity detail matches the plain technical summary.
#[test]
fn test_activity_detail_without_intent_matches_summary() {
    let tool = ToolCall {
        id: "swarm-3".to_string(),
        name: "swarm".to_string(),
        input: serde_json::json!({ "action": "dm", "to_session": "worker-1", "message": "hello" }),
        intent: None,
        thought_signature: None,
    };

    let detail = tools_ui::get_tool_activity_detail(&tool);
    let summary = tools_ui::get_tool_summary(&tool);
    assert_eq!(detail, summary);
    assert!(!detail.is_empty());
}
