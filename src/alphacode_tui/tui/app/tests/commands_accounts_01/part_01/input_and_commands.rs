//! Input and commands regression scenarios.
use super::*;

#[test]
fn slash_command_submit_retains_pending_images() {
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    let mut app = create_test_app();

    app.pending_images
        .push(("image/png".to_string(), "aGVsbG8=".to_string()));
    app.input = "/help".to_string();
    app.submit_input();

    // Slash commands are handled locally and must not consume attached images;
    // the images stay pending and go out with the next real prompt submission.
    assert_eq!(app.pending_images.len(), 1);
    assert_eq!(app.pending_images[0].0, "image/png");
    assert!(app.input.is_empty());
}

#[test]
fn left_arrow_on_empty_input_is_a_noop_unless_opted_in() {
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    let mut app = create_test_app();

    // Default config: the active sessions manager gesture is opt-in, so Left
    // on an empty input must not open any overlay.
    assert!(!app.maybe_open_active_sessions_on_left());
    assert!(app.session_picker_overlay.is_none());

    // With text in the input the gesture never fires regardless of config.
    app.input = "hello".to_string();
    app.cursor_pos = 0;
    assert!(!app.maybe_open_active_sessions_on_left());
    assert!(app.session_picker_overlay.is_none());
}

#[test]
fn test_resize_redraw_is_debounced() {
    let mut app = create_test_app();

    assert!(app.should_redraw_after_resize());
    assert!(!app.should_redraw_after_resize());
    assert!(app.resize_redraw_pending);

    app.last_resize_redraw = Some(Instant::now() - Duration::from_millis(40));
    assert!(app.flush_pending_resize_redraw());
    assert!(!app.resize_redraw_pending);
    assert!(!app.flush_pending_resize_redraw());
}

#[test]
fn test_help_topic_shows_command_details() {
    let mut app = create_test_app();
    app.input = "/help compact".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/compact"));
    assert!(msg.content.contains("background"));
    assert!(msg.content.contains("/compact mode"));
}

#[test]
fn test_help_topic_shows_log_command_details() {
    let mut app = create_test_app();
    app.input = "/help log".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/log mark [note]"));
    assert!(msg.content.contains("ALPHACODE_LOG_MARK"));
}

#[test]
fn slash_log_mark_reports_marker_and_note() {
    let mut app = create_test_app();
    app.input = "/log mark before repro".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing log mark response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("Log mark written: logmark-"));
    assert!(msg.content.contains("ALPHACODE_LOG_MARK"));
    assert!(msg.content.contains("Note: before repro"));
}

#[test]
fn slash_log_without_mark_shows_usage() {
    let mut app = create_test_app();
    app.input = "/log".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing log usage response");
    assert_eq!(msg.role, "error");
    assert!(msg.content.contains("Usage: /log mark [note]"));
}

#[test]
fn test_help_topic_shows_btw_command_details() {
    let mut app = create_test_app();
    app.input = "/help btw".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/btw <question>"));
    assert!(msg.content.contains("Forks (splits) the session"));
}

#[test]
fn test_help_topic_shows_fork_command_details() {
    let mut app = create_test_app();
    app.input = "/help fork".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/fork <prompt>"));
    assert!(msg.content.contains("Alias for /fork"));
}

#[test]
fn test_help_topic_shows_git_command_details() {
    let mut app = create_test_app();
    app.input = "/help git".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/git"));
    assert!(msg.content.contains("git status --short --branch"));
    assert!(msg.content.contains("/git status"));
}

#[test]
fn test_help_topic_shows_commit_command_details() {
    let mut app = create_test_app();
    app.input = "/help commit".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/commit"));
    assert!(msg.content.contains("logical commits"));
    assert!(msg.content.contains("preserve unrelated work"));
}

#[test]
fn test_commit_command_starts_synthetic_user_turn() {
    let mut app = create_test_app();
    app.input = "/commit".to_string();
    app.submit_input();

    assert!(app.is_processing);
    assert!(app.pending_turn);
    let notice = app
        .display_messages()
        .last()
        .expect("missing launch notice");
    assert_eq!(notice.role, "system");
    assert!(notice.content.contains("Starting logical commits"));
}

#[test]
fn test_commit_push_command_starts_synthetic_user_turn() {
    let mut app = create_test_app();
    app.input = "/commit-push".to_string();
    app.submit_input();

    assert!(app.is_processing);
    assert!(app.pending_turn);
    let notice = app
        .display_messages()
        .last()
        .expect("missing launch notice");
    assert_eq!(notice.role, "system");
    assert!(notice.content.contains("Starting logical commits + push"));
}

#[test]
fn test_help_topic_shows_commit_push_command_details() {
    let mut app = create_test_app();
    app.input = "/help commit-push".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/commit-push"));
    assert!(msg.content.contains("push"));
}

#[test]
fn test_fast_release_command_starts_synthetic_user_turn() {
    let mut app = create_test_app();
    app.input = "/fast-release".to_string();
    app.submit_input();

    assert!(app.is_processing);
    assert!(app.pending_turn);
    let notice = app
        .display_messages()
        .last()
        .expect("missing launch notice");
    assert_eq!(notice.role, "system");
    assert!(
        notice
            .content
            .contains("Starting logical commits + push + fast local release")
    );
}

#[test]
fn test_triage_command_starts_synthetic_user_turn() {
    let mut app = create_test_app();
    app.input = "/triage".to_string();
    app.submit_input();

    assert!(app.is_processing);
    assert!(app.pending_turn);
    let notice = app
        .display_messages()
        .last()
        .expect("missing launch notice");
    assert_eq!(notice.role, "system");
    assert!(notice.content.contains("Starting GitHub issue triage"));
}

#[test]
fn test_triage_command_includes_focus_in_prompt() {
    let prompt =
        crate::alphacode_tui::tui::app::commands::build_triage_prompt(" only crash reports");
    assert!(prompt.contains("Triage the open GitHub issues"));
    assert!(prompt.contains("Additional focus from the user: only crash reports"));
}

#[test]
fn test_cut_release_alias_starts_fast_release_turn() {
    let mut app = create_test_app();
    app.input = "/cut-release".to_string();
    app.submit_input();

    assert!(app.is_processing);
    assert!(app.pending_turn);
    let notice = app
        .display_messages()
        .last()
        .expect("missing launch notice");
    assert!(notice.content.contains("fast local release"));
}

#[test]
fn test_fast_release_prompt_uses_selfdev_cache() {
    let fast_prompt = commands::build_fast_release_prompt();
    assert!(fast_prompt.contains("quick-release.sh --prepare-fast"));
    assert!(fast_prompt.contains("quick-release.sh --fast-local"));
    assert!(fast_prompt.contains("warm target/selfdev cache"));
    assert!(fast_prompt.contains("Do not run the separate local macOS cross-build"));
    let prepare = fast_prompt.find("--prepare-fast").unwrap();
    let bump = fast_prompt.find("Bump the version").unwrap();
    assert!(prepare < bump);
}

#[test]
fn test_commit_push_release_alias_starts_synthetic_user_turn() {
    let mut app = create_test_app();
    app.input = "/commit-push-release".to_string();
    app.submit_input();

    assert!(app.is_processing);
    assert!(app.pending_turn);
    let notice = app
        .display_messages()
        .last()
        .expect("missing launch notice");
    assert_eq!(notice.role, "system");
    assert!(
        notice
            .content
            .contains("Starting logical commits + push + fast local release")
    );
}

#[test]
fn test_help_topic_shows_cut_release_command_details() {
    let mut app = create_test_app();
    app.input = "/help cut-release".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/fast-release"));
    assert!(msg.content.contains("--prepare-fast"));
    assert!(msg.content.contains("--fast-local"));
    assert!(msg.content.contains("target/selfdev"));
    assert!(msg.content.contains("compatibility alias"));
}

#[test]
fn test_help_topic_shows_catchup_command_details() {
    let mut app = create_test_app();
    app.input = "/help catchup".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/catchup"));
    assert!(msg.content.contains("side panel"));
    assert!(msg.content.contains("/catchup next"));
}

#[test]
fn test_help_topic_shows_back_command_details() {
    let mut app = create_test_app();
    app.input = "/help back".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/back"));
    assert!(msg.content.contains("Catch Up"));
}

#[test]
fn test_back_command_queues_return_without_showing_brief() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.catchup_return_stack.push("session_prev".to_string());

    app.input = "/back".to_string();
    app.submit_input();

    let pending = app
        .pending_catchup_resume
        .clone()
        .expect("missing pending back resume");
    assert_eq!(pending.target_session_id, "session_prev");
    assert_eq!(pending.source_session_id, None);
    assert_eq!(pending.queue_position, None);
    assert!(!pending.show_brief);
}

#[test]
fn test_help_topic_shows_observe_command_details() {
    let mut app = create_test_app();
    app.input = "/help observe".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/observe"));
    assert!(msg.content.contains("latest tool call or tool result"));
}

#[test]
fn test_help_topic_shows_splitview_command_details() {
    let mut app = create_test_app();
    app.input = "/help splitview".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/splitview"));
    assert!(
        msg.content
            .contains("mirrors the current chat in the side panel")
    );
}

#[test]
fn test_help_topic_shows_refactor_command_details() {
    let mut app = create_test_app();
    app.input = "/help refactor".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/refactor [focus]"));
    assert!(msg.content.contains("independent read-only subagent"));
}

#[test]
fn test_test_command_queues_layered_verification_prompt() {
    let mut app = create_test_app();
    app.input = "/test browser control is reliable".to_string();
    app.submit_input();

    assert!(app.pending_queued_dispatch);
    let queued = app.queued_messages.last().expect("missing /test prompt");
    assert!(queued.contains("browser control is reliable"));
    assert!(queued.contains("Reproduction-first"));
    assert!(queued.contains("End-to-end/user-flow smoke tests"));
    assert!(queued.contains("Property-based tests"));
    assert!(queued.contains("Static analysis"));
    assert!(queued.contains("fault injection/chaos"));
    assert!(queued.contains("Final proof packet"));
}

#[test]
fn test_btw_command_requires_question() {
    let mut app = create_test_app();
    app.input = "/btw".to_string();
    app.submit_input();

    let msg = app.display_messages().last().expect("missing btw error");
    assert_eq!(msg.role, "error");
    assert!(msg.content.contains("Usage: /btw <question>"));
}

#[test]
fn test_split_command_local_is_alias_for_fork() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.input = "/split".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing split message");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("✂ Fork →"));

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_git_command_shows_repo_status_for_working_directory() {
    if !git_available() {
        return;
    }
    let repo = create_real_git_repo_fixture();
    std::fs::write(repo.path().join("tracked.txt"), "after\n").expect("update tracked file");

    let mut app = create_test_app();
    app.session.working_dir = Some(repo.path().display().to_string());
    submit_git_command_and_wait_for_response(&mut app);

    let msg = app.display_messages().last().expect("missing git response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/git"));
    assert!(msg.content.contains("tracked.txt"));
}

#[test]
fn test_observe_command_enables_transient_page_without_persisting() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.input = "/observe on".to_string();
        app.submit_input();

        assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("observe"));
        let page = app.side_panel.focused_page().expect("missing observe page");
        assert_eq!(page.title, "Observe");
        assert_eq!(
            page.source,
            crate::side_panel::SidePanelPageSource::Ephemeral
        );
        assert!(
            page.content
                .contains("Waiting for the next tool call or tool result")
        );

        let persisted = crate::side_panel::snapshot_for_session(&app.session.id)
            .expect("load persisted side panel");
        assert!(persisted.pages.is_empty());
        assert!(persisted.focused_page_id.is_none());
    });
}

#[test]
fn test_splitview_command_enables_transient_page_without_persisting() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.input = "/splitview on".to_string();
        app.submit_input();

        assert_eq!(
            app.side_panel.focused_page_id.as_deref(),
            Some("split_view")
        );
        let page = app
            .side_panel
            .focused_page()
            .expect("missing split view page");
        assert_eq!(page.title, "Split View");
        assert_eq!(
            page.source,
            crate::side_panel::SidePanelPageSource::Ephemeral
        );
        assert!(page.content.contains("Mirror of the current chat"));

        let persisted = crate::side_panel::snapshot_for_session(&app.session.id)
            .expect("load persisted side panel");
        assert!(persisted.pages.is_empty());
        assert!(persisted.focused_page_id.is_none());
    });
}

#[test]
fn test_splitview_command_off_restores_previous_side_panel_page() {
    let mut app = create_test_app();
    app.set_side_panel_snapshot(test_side_panel_snapshot("plan", "Plan"));

    app.input = "/splitview on".to_string();
    app.submit_input();
    assert_eq!(
        app.side_panel.focused_page_id.as_deref(),
        Some("split_view")
    );
    assert!(app.side_panel.pages.iter().any(|page| page.id == "plan"));

    app.input = "/splitview off".to_string();
    app.submit_input();
    assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("plan"));
    assert!(
        !app.side_panel
            .pages
            .iter()
            .any(|page| page.id == "split_view")
    );
}

#[test]
fn test_splitview_mirrors_chat_and_streaming_text() {
    let mut app = create_test_app();
    app.display_messages = vec![
        DisplayMessage::system("System note".to_string()),
        DisplayMessage::user("What did we decide?".to_string()),
        DisplayMessage::assistant("We decided to ship it.".to_string()),
    ];
    app.bump_display_messages_version();
    app.streaming.streaming_text = "Working on the follow-up now...".to_string();
    app.set_split_view_enabled(true, true);

    let page = app
        .side_panel
        .focused_page()
        .expect("missing split view page");
    assert!(page.content.contains("## System"));
    assert!(page.content.contains("## Prompt 1"));
    assert!(page.content.contains("What did we decide?"));
    assert!(page.content.contains("## Response 1"));
    assert!(page.content.contains("We decided to ship it."));
    assert!(page.content.contains("## Live response"));
    assert!(page.content.contains("Working on the follow-up now..."));
}

#[test]
fn test_splitview_does_not_build_cache_while_disabled() {
    let mut app = create_test_app();
    app.display_messages = vec![
        DisplayMessage::user("What did we decide?".to_string()),
        DisplayMessage::assistant("We decided to ship it.".to_string()),
    ];

    app.bump_display_messages_version();

    assert!(!app.split_view_enabled());
    assert!(app.split_view_markdown.is_empty());
}

#[test]
fn test_splitview_disable_clears_cached_markdown() {
    let mut app = create_test_app();
    app.display_messages = vec![
        DisplayMessage::user("What did we decide?".to_string()),
        DisplayMessage::assistant("We decided to ship it.".to_string()),
    ];
    app.bump_display_messages_version();
    app.set_split_view_enabled(true, true);

    assert!(!app.split_view_markdown.is_empty());

    app.set_split_view_enabled(false, false);

    assert!(app.split_view_markdown.is_empty());
}

#[test]
fn test_observe_command_off_restores_previous_side_panel_page() {
    let mut app = create_test_app();
    app.set_side_panel_snapshot(test_side_panel_snapshot("plan", "Plan"));

    app.input = "/observe on".to_string();
    app.submit_input();
    assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("observe"));
    assert!(app.side_panel.pages.iter().any(|page| page.id == "plan"));

    app.input = "/observe off".to_string();
    app.submit_input();
    assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("plan"));
    assert!(!app.side_panel.pages.iter().any(|page| page.id == "observe"));
}

#[test]
fn test_observe_updates_latest_tool_context_only() {
    let mut app = create_test_app();
    app.input = "/observe on".to_string();
    app.submit_input();

    let tool_call = crate::message::ToolCall {
        id: "tool_1".to_string(),
        name: "read".to_string(),
        input: serde_json::json!({"file_path": "src/main.rs", "start_line": 1, "end_line": 10}),
        intent: None,
        thought_signature: None,
    };
    app.observe_tool_call(&tool_call);

    let page = app.side_panel.focused_page().expect("missing observe page");
    assert!(
        page.content
            .contains("Latest tool call emitted by the model")
    );
    assert!(page.content.contains("read"));
    assert!(page.content.contains("src/main.rs"));

    app.observe_tool_result(&tool_call, "1 use std::path::Path;", false, Some("read"));

    let page = app.side_panel.focused_page().expect("missing observe page");
    let token_label = crate::util::format_approx_token_count(crate::util::estimate_tokens(
        "1 use std::path::Path;",
    ));
    assert!(page.content.contains("Latest tool result added to context"));
    assert!(page.content.contains("Status: completed"));
    assert!(page.content.contains("Returned to context"));
    assert!(page.content.contains(&token_label));
    assert!(page.content.contains("1 use std::path::Path;"));
    assert!(
        !page
            .content
            .contains("Latest tool call emitted by the model")
    );
}

#[test]
fn test_observe_ignores_noise_tools_and_preserves_latest_useful_context() {
    let mut app = create_test_app();
    app.input = "/observe on".to_string();
    app.submit_input();

    let read_tool = crate::message::ToolCall {
        id: "tool_read".to_string(),
        name: "read".to_string(),
        input: serde_json::json!({"file_path": "src/main.rs"}),
        intent: None,
        thought_signature: None,
    };
    app.observe_tool_result(&read_tool, "fn main() {}", false, Some("read"));
    let before = app
        .side_panel
        .focused_page()
        .expect("missing observe page")
        .content
        .clone();

    let noise_tool = crate::message::ToolCall {
        id: "tool_side_panel".to_string(),
        name: "side_panel".to_string(),
        input: serde_json::json!({"action": "write", "page_id": "plan"}),
        intent: None,
        thought_signature: None,
    };
    app.observe_tool_call(&noise_tool);
    app.observe_tool_result(&noise_tool, "ok", false, Some("side_panel"));

    let after = app
        .side_panel
        .focused_page()
        .expect("missing observe page")
        .content
        .clone();
    assert_eq!(after, before);
    assert!(after.contains("fn main() {}"));
    assert!(!after.contains("tool_side_panel"));
}

#[test]
fn test_compact_mode_status_shows_local_mode() {
    let mut app = create_test_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let compaction = app.registry.compaction();
        let mut manager = compaction.write().await;
        manager.set_mode(crate::config::CompactionMode::Proactive);
    });

    app.input = "/compact mode".to_string();
    app.submit_input();

    let last = app.display_messages().last().expect("missing response");
    assert!(last.content.contains("Compaction mode: proactive"));
}

#[test]
fn test_fast_on_while_processing_mentions_next_request_locally() {
    let mut app = create_fast_test_app();
    app.is_processing = true;
    app.input = "/fast on".to_string();

    app.submit_input();

    let last = app
        .display_messages()
        .last()
        .expect("missing fast mode response");
    assert_eq!(last.role, "system");
    assert_eq!(
        last.content,
        "✓ Fast mode on (Fast)\nApplies to the next request/turn. The current in-flight request keeps its existing tier."
    );
    assert_eq!(
        app.status_notice(),
        Some("Fast: on (next request)".to_string())
    );
}
