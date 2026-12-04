//! Session lifecycle regression scenarios.
use super::*;

#[test]
fn session_picker_resume_action_keeps_overlay_open() {
    let mut app = create_test_app();
    app.session_picker_mode = SessionPickerMode::CatchUp;
    app.session_picker_overlay = Some(RefCell::new(
        crate::alphacode_tui::tui::session_picker::SessionPicker::new(vec![
            crate::alphacode_tui::tui::session_picker::SessionInfo {
                id: "session_keep_open".to_string(),
                parent_id: None,
                short_name: "keep-open".to_string(),
                icon: "k".to_string(),
                title: "Keep Open".to_string(),
                message_count: 1,
                user_message_count: 1,
                assistant_message_count: 0,
                created_at: chrono::Utc::now(),
                last_message_time: chrono::Utc::now(),
                last_active_at: None,
                working_dir: None,
                model: None,
                provider_key: None,
                is_canary: false,
                is_debug: false,
                saved: false,
                save_label: None,
                status: crate::session::SessionStatus::Closed,
                needs_catchup: false,
                estimated_tokens: 0,
                first_user_prompt: None,
                messages_preview: Vec::new(),
                search_index: "keep-open keep open".to_string(),
                server_name: None,
                server_icon: None,
                source: crate::alphacode_tui::tui::session_picker::SessionSource::Alphacode,
                resume_target:
                    crate::alphacode_tui::tui::session_picker::ResumeTarget::AlphacodeSession {
                        session_id: "session_keep_open".to_string(),
                    },
                external_path: None,
            },
        ]),
    ));

    app.handle_session_picker_key(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::empty(),
    )
    .expect("session picker enter should succeed");

    assert!(app.session_picker_overlay.is_some());
}

#[test]
fn session_picker_enter_queues_current_terminal_resume_and_closes_overlay() {
    let mut app = create_test_app();
    app.session_picker_mode = SessionPickerMode::Resume;
    app.session_picker_overlay = Some(RefCell::new(
        crate::alphacode_tui::tui::session_picker::SessionPicker::new(vec![
            crate::alphacode_tui::tui::session_picker::SessionInfo {
                id: "session_here_123".to_string(),
                parent_id: None,
                short_name: "here".to_string(),
                icon: "h".to_string(),
                title: "Here".to_string(),
                message_count: 1,
                user_message_count: 1,
                assistant_message_count: 0,
                created_at: chrono::Utc::now(),
                last_message_time: chrono::Utc::now(),
                last_active_at: None,
                working_dir: None,
                model: None,
                provider_key: None,
                is_canary: false,
                is_debug: false,
                saved: false,
                save_label: None,
                status: crate::session::SessionStatus::Closed,
                needs_catchup: false,
                estimated_tokens: 0,
                first_user_prompt: None,
                messages_preview: Vec::new(),
                search_index: "here".to_string(),
                server_name: None,
                server_icon: None,
                source: crate::alphacode_tui::tui::session_picker::SessionSource::Alphacode,
                resume_target:
                    crate::alphacode_tui::tui::session_picker::ResumeTarget::AlphacodeSession {
                        session_id: "session_here_123".to_string(),
                    },
                external_path: None,
            },
        ]),
    ));

    app.handle_session_picker_key(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::empty(),
    )
    .expect("session picker enter should succeed");

    assert!(app.session_picker_overlay.is_none());
    assert_eq!(
        app.workspace_client
            .take_pending_resume_session()
            .as_deref(),
        Some("session_here_123")
    );
}

#[test]
fn slash_resume_opens_session_picker_overlay_locally() {
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    let mut app = create_test_app();

    app.input = "/resume".to_string();
    app.submit_input();

    assert!(app.session_picker_overlay.is_some());
    assert_eq!(app.session_picker_mode, SessionPickerMode::Resume);
    assert!(app.pending_session_picker_load.is_some());
    assert!(app.input.is_empty());
}

#[test]
fn slash_sessions_alias_opens_session_picker_overlay_locally() {
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    let mut app = create_test_app();

    app.input = "/sessions".to_string();
    app.submit_input();

    assert!(app.session_picker_overlay.is_some());
    assert_eq!(app.session_picker_mode, SessionPickerMode::Resume);
    assert!(app.pending_session_picker_load.is_some());
    assert!(app.input.is_empty());
}

#[test]
fn slash_session_alias_opens_session_picker_overlay_locally() {
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    let mut app = create_test_app();

    app.input = "/session".to_string();
    app.submit_input();

    assert!(app.session_picker_overlay.is_some());
    assert_eq!(app.session_picker_mode, SessionPickerMode::Resume);
    assert!(app.pending_session_picker_load.is_some());
    assert!(app.input.is_empty());
}

#[test]
fn slash_active_opens_active_sessions_picker_locally() {
    let runtime = tokio::runtime::Runtime::new().expect("test runtime");
    let _guard = runtime.enter();
    let mut app = create_test_app();

    app.input = "/active".to_string();
    app.submit_input();

    assert!(app.session_picker_overlay.is_some());
    assert_eq!(app.session_picker_mode, SessionPickerMode::ActiveSessions);
    assert!(app.pending_session_picker_load.is_some());
    assert!(app.input.is_empty());
}

#[test]
fn session_picker_preview_wheel_uses_shared_scroll_momentum() {
    use crate::alphacode_tui::tui::session_picker::{PreviewMessage, SessionInfo, SessionSource};
    // Build a session whose preview overflows a small pane so it can scroll.
    let mut messages = Vec::new();
    for i in 0..40 {
        messages.push(PreviewMessage {
            role: "user".to_string(),
            content: format!("prompt line {i}"),
            tool_calls: Vec::new(),
            tool_data: None,
            timestamp: None,
        });
        messages.push(PreviewMessage {
            role: "assistant".to_string(),
            content: format!("assistant reply {i}"),
            tool_calls: Vec::new(),
            tool_data: None,
            timestamp: None,
        });
    }
    let session = SessionInfo {
        id: "session_scroll".to_string(),
        parent_id: None,
        short_name: "scroll".to_string(),
        icon: "s".to_string(),
        title: "Scroll".to_string(),
        message_count: messages.len(),
        user_message_count: 40,
        assistant_message_count: 40,
        created_at: chrono::Utc::now(),
        last_message_time: chrono::Utc::now(),
        last_active_at: None,
        working_dir: None,
        model: None,
        provider_key: None,
        is_canary: false,
        is_debug: false,
        saved: false,
        save_label: None,
        status: crate::session::SessionStatus::Closed,
        needs_catchup: false,
        estimated_tokens: 0,
        first_user_prompt: Some("prompt line 0".to_string()),
        messages_preview: messages,
        search_index: "scroll".to_string(),
        server_name: None,
        server_icon: None,
        source: SessionSource::Alphacode,
        resume_target: crate::alphacode_tui::tui::session_picker::ResumeTarget::AlphacodeSession {
            session_id: "session_scroll".to_string(),
        },
        external_path: None,
    };

    let mut picker = crate::alphacode_tui::tui::session_picker::SessionPicker::new(vec![session]);
    // Render once so the preview pane area + max scroll are populated, and the
    // auto-scroll-to-bottom completes (so a wheel up has room to move). Wheel
    // routing is coordinate-based, so pane focus does not matter here.
    let backend = ratatui::backend::TestBackend::new(120, 20);
    let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| picker.render(frame))
        .expect("render picker");

    let mut app = create_test_app();
    app.session_picker_mode = SessionPickerMode::Resume;
    app.session_picker_overlay = Some(RefCell::new(picker));

    let scroll_before = app
        .session_picker_overlay
        .as_ref()
        .unwrap()
        .borrow()
        .preview_scroll_offset_for_test();
    assert!(
        scroll_before > 0,
        "long preview should auto-scroll to the bottom on first render"
    );

    // A wheel up over the preview pane (right ~60% of width) routes through the
    // shared mouse-scroll momentum (enqueue + drain) instead of an instant jump,
    // and actually moves the preview offset.
    let scroll_only = app.handle_mouse_event(crate::alphacode_tui::tui::mouse_event(
        crossterm::event::MouseEventKind::ScrollUp,
        90,
        10,
        crossterm::event::KeyModifiers::empty(),
    ));
    assert!(
        scroll_only,
        "preview wheel should be classified as scroll-only"
    );
    // Drain any remaining queued momentum so the move completes.
    for _ in 0..32 {
        app.progress_mouse_scroll_animation();
    }
    let scroll_after = app
        .session_picker_overlay
        .as_ref()
        .unwrap()
        .borrow()
        .preview_scroll_offset_for_test();
    assert!(
        scroll_after < scroll_before,
        "wheel up should scroll the preview toward the top (before={scroll_before}, after={scroll_after})"
    );
    assert!(
        !app.has_pending_mouse_scroll_animation(),
        "momentum queue should drain to empty"
    );
}

#[test]
fn test_remote_release_command_uses_tag_only_ci_path() {
    let mut app = create_test_app();
    app.input = "/remote-release".to_string();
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
            .contains("Starting logical commits + push + remote release")
    );

    let prompt = commands::build_remote_release_prompt();
    assert!(prompt.contains("quick-release.sh --remote"));
    assert!(prompt.contains("without any local build"));
    assert!(prompt.contains("publication gated"));
}

#[test]
fn test_help_topic_shows_remote_release_command_details() {
    let mut app = create_test_app();
    app.input = "/help remote-release".to_string();
    app.submit_input();

    let msg = app
        .display_messages()
        .last()
        .expect("missing help response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/remote-release"));
    assert!(msg.content.contains("--remote"));
    assert!(msg.content.contains("without running any local build"));
    assert!(msg.content.contains("remains a draft"));
}

#[test]
fn test_catchup_next_queues_resume_for_attention_session() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        app.remote_session_id = Some(app.session.id.clone());

        // Reproduce a picker list cached before another session finishes.
        crate::alphacode_tui::tui::session_picker::invalidate_session_list_cache();
        crate::alphacode_tui::tui::session_picker::load_sessions().expect("warm session list");

        let mut target = Session::create(None, Some("catchup target".to_string()));
        target.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "Review the implementation and summarize what changed.".to_string(),
                cache_control: None,
            }],
        );
        target.add_message(
            crate::message::Role::Assistant,
            vec![crate::message::ContentBlock::Text {
                text: "I finished the work and need your decision on the next step.".to_string(),
                cache_control: None,
            }],
        );
        target.mark_closed();
        target.save().expect("save catchup target");

        app.input = "/catchup next".to_string();
        app.submit_input();

        let pending = app
            .pending_catchup_resume
            .clone()
            .expect("missing pending catchup resume");
        assert_eq!(pending.target_session_id, target.id);
        assert_eq!(pending.source_session_id, app.remote_session_id);
        assert_eq!(pending.queue_position, Some((1, 1)));
        assert!(pending.show_brief);

        let msg = app
            .display_messages()
            .last()
            .expect("missing catchup queued message");
        assert_eq!(msg.role, "system");
        assert!(msg.content.contains("Queued Catch Up"));
    });
}

#[test]
fn test_maybe_show_catchup_after_history_adds_brief_page_and_marks_seen() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.side_panel = test_side_panel_snapshot("plan", "Plan");

        let source_session_id = app.session.id.clone();
        let mut target = Session::create(None, Some("catchup brief".to_string()));
        target.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "Please review the final diff.".to_string(),
                cache_control: None,
            }],
        );
        target.add_message(
            crate::message::Role::Assistant,
            vec![crate::message::ContentBlock::Text {
                text: "The implementation is complete and needs your approval.".to_string(),
                cache_control: None,
            }],
        );
        target.mark_closed();
        target.save().expect("save catchup brief session");
        let target_id = target.id.clone();

        app.begin_in_flight_catchup_resume(PendingCatchupResume {
            target_session_id: target_id.clone(),
            source_session_id: Some(source_session_id),
            queue_position: Some((1, 1)),
            show_brief: true,
        });
        app.maybe_show_catchup_after_history(&target_id);

        assert!(app.in_flight_catchup_resume.is_none());
        assert_eq!(app.side_panel.focused_page_id.as_deref(), Some("catchup"));
        assert_eq!(app.side_panel.pages.len(), 2);
        assert!(app.side_panel.pages.iter().any(|page| page.id == "plan"));

        let page = app.side_panel.focused_page().expect("missing catchup page");
        assert_eq!(page.id, "catchup");
        assert_eq!(page.file_path, format!("catchup://{}", target_id));
        assert!(page.content.contains("# Catch Up"));
        assert!(page.content.contains("Please review the final diff."));
        assert!(page.content.contains("needs your approval"));

        let persisted = Session::load(&target_id).expect("reload catchup target");
        assert!(!crate::catchup::needs_catchup(
            &target_id,
            persisted.updated_at,
            &persisted.status
        ));
    });
}

#[test]
fn test_save_command_bookmarks_session_with_memory_enabled() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.memory_enabled = true;
    app.messages = vec![
        Message::user("u1"),
        Message::assistant_text("a1"),
        Message::user("u2"),
        Message::assistant_text("a2"),
    ];

    app.input = "/save quick-label".to_string();
    app.submit_input();

    assert!(app.session.saved);
    assert_eq!(app.session.save_label.as_deref(), Some("quick-label"));
    let msg = app
        .display_messages()
        .last()
        .expect("missing save response");
    assert!(msg.content.contains("saved as"));
    assert!(msg.content.contains("quick-label"));

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_btw_command_forks_session_with_question() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.input = "/btw what did we decide about config?".to_string();
    app.submit_input();

    // Terminal spawning is disabled under cfg(test), so the fork reports the
    // created session with a manual resume hint.
    let msg = app
        .display_messages()
        .last()
        .expect("missing btw fork message");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("created for the next prompt"));
    let session_id = msg
        .content
        .split("alphacode --resume ")
        .nth(1)
        .expect("missing resume hint")
        .trim()
        .to_string();
    let restored =
        App::restore_input_for_reload(&session_id).expect("forked session should stage question");
    assert_eq!(restored.input, "what did we decide about config?");
    assert!(restored.submit_on_restore);
    assert!(restored.pending_images.is_empty());

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_fork_command_with_prompt_forks_session() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.input = "/fork try the other approach".to_string();
    app.submit_input();

    let msg = app.display_messages().last().expect("missing fork message");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("created for the next prompt"));
    let session_id = msg
        .content
        .split("alphacode --resume ")
        .nth(1)
        .expect("missing resume hint")
        .trim()
        .to_string();
    let restored =
        App::restore_input_for_reload(&session_id).expect("forked session should stage prompt");
    assert_eq!(restored.input, "try the other approach");
    assert!(restored.submit_on_restore);

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_fork_command_without_prompt_forks_idle_session() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_home = std::env::var_os("ALPHACODE_HOME");
    crate::alphacode_core::env::set_var("ALPHACODE_HOME", temp.path());

    let mut app = create_test_app();
    app.input = "/fork".to_string();
    app.submit_input();

    let msg = app.display_messages().last().expect("missing fork message");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("✂ Fork →"));
    let session_id = msg
        .content
        .split("alphacode --resume ")
        .nth(1)
        .expect("missing resume hint")
        .trim()
        .to_string();
    assert!(
        App::restore_input_for_reload(&session_id).is_none(),
        "idle fork should not stage a startup submission"
    );

    if let Some(prev_home) = prev_home {
        crate::alphacode_core::env::set_var("ALPHACODE_HOME", prev_home);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_HOME");
    }
}

#[test]
fn test_git_command_works_in_remote_mode_with_accessible_working_directory() {
    let repo = create_real_git_repo_fixture();
    std::fs::write(repo.path().join("tracked.txt"), "after\n").expect("update tracked file");

    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_session_id = Some("ses_remote_git".to_string());
    app.session.working_dir = Some(repo.path().display().to_string());
    submit_git_command_and_wait_for_response(&mut app);

    let msg = app.display_messages().last().expect("missing git response");
    assert_eq!(msg.role, "system");
    assert!(msg.content.contains("/git"));
    assert!(msg.content.contains("tracked.txt"));
    assert!(
        !msg.content
            .contains("currently only available in a local alphacode TUI session")
    );
}

#[test]
fn test_compact_mode_command_updates_local_session_mode() {
    let mut app = create_test_app();

    app.input = "/compact mode semantic".to_string();
    app.submit_input();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mode = rt.block_on(async { app.registry.compaction().read().await.mode() });
    assert_eq!(mode, crate::config::CompactionMode::Semantic);

    let last = app.display_messages().last().expect("missing response");
    assert_eq!(last.role, "system");
    assert_eq!(last.content, "✓ Compaction mode → semantic");
}
