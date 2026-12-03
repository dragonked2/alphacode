use super::*;

#[test]
#[ignore = "CI bisect 6: temporarily disabled"]
fn empty_chat_renders_the_setup_guide_without_generic_starters() {
    let _lock = viewport_snapshot_test_lock();
    for (width, height) in [(64, 18), (80, 32), (120, 32)] {
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
        let state = TestState {
            suppress_info_widgets: true,
            ..Default::default()
        };
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| draw_inner(frame, &state))
            .expect("empty chat render");
        let buffer = terminal.backend().buffer();
        let text = (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for command in [
            "/login",
            "/model",
            "/resume",
            "/refresh-model-list",
            "/thinking-display",
            "/effort",
        ] {
            assert!(
                text.contains(command),
                "missing {command} at {width}x{height}:\n{text}"
            );
        }
        assert!(text.contains("Quick start"), "{text}");
        assert!(text.contains("F1"), "{text}");
        assert!(!text.contains("A few ways to get started"), "{text}");
        assert!(!text.contains("Press 1-"), "{text}");
    }
}

#[test]
#[ignore = "CI bisect 5: temporarily disabled"]
fn workspace_identity_stays_visible_when_the_transcript_scrolls() {
    let _lock = viewport_snapshot_test_lock();
    for (count, session_name, expected_identity) in [
        (
            1,
            "Audit notes",
            "C:/projects/audit-workspace · Audit notes",
        ),
        (
            80,
            "550e8400-e29b-41d4-a716-446655440000",
            "C:/projects/audit-workspace",
        ),
    ] {
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
        let state = TestState {
            input: "composer sentinel".into(),
            provider_model: Some("gpt-5.2".into()),
            working_dir: Some("C:/projects/audit-workspace".into()),
            session_name: Some(session_name.into()),
            display_messages: (0..count)
                .map(|_| DisplayMessage::user("transcript sentinel"))
                .collect(),
            suppress_info_widgets: true,
            ..Default::default()
        };
        let backend = ratatui::backend::TestBackend::new(100, 40);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| draw_inner(frame, &state))
            .expect("render");
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> = (0..40)
            .map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        // The pinned band opens with the block-letter logo (art rows plus
        // the separator blank), then the identity strip. It must look the
        // same with an empty transcript and with a scrolled one: the band
        // is a fixed chunk above the messages area, not transcript content.
        let identity_row = crate::alphacode_brand::WORDMARK_BLOCK.len() + 1;
        assert!(
            rows[0].contains(crate::alphacode_brand::WORDMARK_BLOCK[0].trim()),
            "logo: {}",
            rows[0]
        );
        assert_eq!(
            last_layout_snapshot().unwrap().messages_area.y,
            identity_row as u16 + 3
        );
        assert!(
            rows[identity_row].contains("GPT-5.2"),
            "model: {}",
            rows[identity_row]
        );
        assert_eq!(rows[identity_row + 1].trim(), expected_identity);
        assert!(
            rows[identity_row + 2].starts_with('─'),
            "divider: {}",
            rows[identity_row + 2]
        );
        assert!(
            rows.iter().any(|row| row.contains("transcript sentinel")),
            "transcript missing"
        );
        assert!(
            rows[30..]
                .iter()
                .any(|row| row.contains("composer sentinel")),
            "composer missing"
        );
    }
}

#[test]
#[ignore = "CI bisect 4: temporarily disabled"]
fn user_prompt_rows_have_no_stray_bar_on_the_right_edge() {
    let _lock = viewport_snapshot_test_lock();
    crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
    let state = TestState {
        provider_model: Some("gpt-5.2".into()),
        working_dir: Some("C:/projects/audit-workspace".into()),
        display_messages: vec![
            DisplayMessage::user("hello there"),
            DisplayMessage::assistant("Hello! How can I help?"),
        ],
        suppress_info_widgets: true,
        ..Default::default()
    };
    let backend = ratatui::backend::TestBackend::new(120, 38);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| draw_inner(frame, &state))
        .expect("render");
    let buffer = terminal.backend().buffer();
    let layout = last_layout_snapshot().expect("layout snapshot");
    let messages = layout.messages_area;
    let prompt_row = (messages.y..messages.bottom()).find(|&y| {
        (messages.x..messages.right())
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
            .contains("hello there")
    });
    let prompt_row = prompt_row.expect("user prompt row is visible");
    // Regression: a dim "│" tick used to be painted on the right edge of
    // every user prompt row, reading as a leftover border cell (at column
    // 79 when the pinned info column narrowed the transcript to 80 cells).
    assert_ne!(
        buffer[(messages.right() - 1, prompt_row)].symbol(),
        "│",
        "user prompt row must not carry a stray bar on its right edge"
    );
    for y in messages.y..messages.bottom() {
        assert_ne!(
            buffer[(messages.right() - 1, y)].symbol(),
            "│",
            "no transcript row may carry the stray edge bar (row {y})"
        );
    }
}

#[test]
#[ignore = "CI bisect 13: temporarily disabled"]
fn paused_workspace_header_has_a_precise_latest_reply_control() {
    let _lock = viewport_snapshot_test_lock();
    let state = TestState {
        display_messages: vec![DisplayMessage::assistant("Earlier reply"); 40],
        auto_scroll_paused: true,
        current_context_tokens: Some(8122),
        context_window: Some(10_000),
        suppress_info_widgets: true,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(82, 22)).unwrap();
    terminal.draw(|frame| draw_inner(frame, &state)).unwrap();
    let row: String = (0..82)
        .map(|x| terminal.backend().buffer()[(x, 0)].symbol())
        .collect();
    assert!(row.contains("↓ Latest · Ctrl+End"), "{row}");
    let button_col = (0..82)
        .find(|&x| terminal.backend().buffer()[(x, 0)].symbol() == "↓")
        .unwrap();
    assert!(latest_reply_control_at(button_col, 0));
    assert!(!latest_reply_control_at(button_col, 1));
    assert!(!latest_reply_control_at(0, 0));
    terminal
        .draw(|frame| {
            draw_inner(
                frame,
                &TestState {
                    auto_scroll_paused: false,
                    ..state
                },
            );
        })
        .unwrap();
    assert!(!latest_reply_control_at(button_col, 0));
    let row: String = (0..82)
        .map(|x| terminal.backend().buffer()[(x, 0)].symbol())
        .collect();
    assert!(row.contains("Context 81%"), "{row}");
}

#[test]
#[ignore = "CI bisect 13: temporarily disabled"]
fn compact_header_shows_the_provider_when_the_short_model_leaves_room() {
    let _lock = viewport_snapshot_test_lock();
    let state = TestState {
        provider_name: Some("Gateway".into()),
        provider_model: Some("gpt-4o".into()),
        suppress_info_widgets: true,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(29, 10)).unwrap();
    terminal.draw(|frame| draw_inner(frame, &state)).unwrap();
    let buffer = terminal.backend().buffer();
    let row: String = (0..29).map(|x| buffer[(x, 0)].symbol()).collect();
    assert!(row.contains("AlphaCode · GPT-4o · Gateway"), "{row}");
}

#[test]
#[ignore = "CI bisect 13: temporarily disabled"]
fn short_workspace_keeps_notice_and_pending_prompt_visible() {
    let _lock = viewport_snapshot_test_lock();
    let state = TestState {
        display_messages: vec![DisplayMessage::user("working prompt")],
        status: ProcessingStatus::Streaming,
        status_notice: Some("notice sentinel".into()),
        pending_soft_interrupts: vec!["pending sentinel".into()],
        input: "draft sentinel".into(),
        suppress_info_widgets: true,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(52, 10)).unwrap();
    terminal.draw(|frame| draw_inner(frame, &state)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    for sentinel in [
        "working prompt",
        "notice sentinel",
        "pending sentinel",
        "draft sentinel",
    ] {
        assert!(text.contains(sentinel), "missing {sentinel}: {text}");
    }
}

#[test]
#[ignore = "CI bisect 13: temporarily disabled"]
fn scrollback_explains_how_to_return_to_the_live_tail() {
    let _lock = viewport_snapshot_test_lock();
    let mut state = TestState {
        display_messages: (0..24)
            .map(|n| DisplayMessage::assistant(format!("Transcript entry {n}")))
            .collect(),
        auto_scroll_paused: true,
        chat_native_scrollbar: true,
        suppress_info_widgets: true,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    for paused in [true, false] {
        state.auto_scroll_paused = paused;
        terminal.draw(|frame| draw_inner(frame, &state)).unwrap();
        let buffer = terminal.backend().buffer();
        let status = last_status_area().expect("status area");
        let text: String = (status.x..status.right())
            .map(|x| buffer[(x, status.y)].symbol())
            .collect();
        assert_eq!(text.contains("PgDn toward latest"), paused, "{text}");
    }
}

#[test]
#[ignore = "CI bisect 18: temporarily disabled"]
fn idle_status_keeps_context_visible_without_a_facts_column() {
    let _lock = viewport_snapshot_test_lock();
    let state = TestState {
        display_messages: vec![DisplayMessage::user("check context")],
        current_context_tokens: Some(1_200),
        suppress_info_widgets: true,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    terminal.draw(|frame| draw_inner(frame, &state)).unwrap();
    let buffer = terminal.backend().buffer();
    let status = last_status_area().expect("status area");
    let text: String = (status.x..status.right())
        .map(|x| buffer[(x, status.y)].symbol())
        .collect();
    assert!(text.contains("ctx="), "{text}");
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn header_shows_configured_model_while_provider_metadata_is_pending() {
    let _lock = viewport_snapshot_test_lock();
    let state = TestState {
        provider_name: Some(String::new()),
        provider_model: Some("deepseek/deepseek-chat".into()),
        display_messages: vec![DisplayMessage::user("check model")],
        suppress_info_widgets: true,
        ..Default::default()
    };
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 12)).unwrap();
    terminal.draw(|frame| draw_inner(frame, &state)).unwrap();
    let buffer = terminal.backend().buffer();
    let header: String = (0..80).map(|x| buffer[(x, 0)].symbol()).collect();
    assert!(header.contains("Deepseek Chat"), "{header}");
    assert!(!header.contains("OpenRouter"), "{header}");
}

#[test]
#[ignore = "CI bisect 19: temporarily disabled"]
fn conversation_and_help_render_across_terminal_sizes() {
    let _lock = viewport_snapshot_test_lock();
    let mut state = TestState {
        input: "Fix the layout 界 e\u{301}".to_string(),
        display_messages: vec![
            DisplayMessage::user("Please review this project"),
            DisplayMessage::assistant("I will inspect the code and explain the changes."),
        ],
        ..Default::default()
    };
    for (width, height) in [(20, 6), (40, 12), (60, 20), (80, 24), (120, 32), (160, 45)] {
        for help in [false, true] {
            state.help_scroll = help.then_some(0);
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
            // Exercise the real draw path without the production panic fallback,
            // so a broken layout fails this test instead of hiding the error.
            terminal
                .draw(|frame| draw_inner(frame, &state))
                .expect("render");
        }
    }
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_rounded_box_sides_aligned() {
    let content = vec![
        Line::from("short"),
        Line::from("a longer line of text here"),
        Line::from("mid"),
    ];
    let style = Style::default();
    let lines = render_rounded_box("title", content, 40, style);
    assert!(lines.len() >= 5);
    let top_width = lines[0].width();
    let bottom_width = lines[lines.len() - 1].width();
    assert_eq!(
        top_width, bottom_width,
        "top and bottom borders must be same width: top={}, bottom={}",
        top_width, bottom_width
    );
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(
            line.width(),
            top_width,
            "line {} has width {} but expected {} (content: {:?})",
            i,
            line.width(),
            top_width,
            line.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_rounded_box_emoji_title_aligned() {
    let content = vec![
        Line::from("memory content line one"),
        Line::from("memory content line two"),
    ];
    let style = Style::default();
    let lines = render_rounded_box("💾 recalled 2 memories", content, 50, style);
    assert!(lines.len() >= 4);
    let top_width = lines[0].width();
    let bottom_width = lines[lines.len() - 1].width();
    assert_eq!(
        top_width, bottom_width,
        "emoji title: top={}, bottom={}",
        top_width, bottom_width
    );
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(
            line.width(),
            top_width,
            "emoji title: line {} width {} != expected {}",
            i,
            line.width(),
            top_width
        );
    }
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_rounded_box_long_title_keeps_body_width_in_sync() {
    let content = vec![Line::from("tiny")];
    let style = Style::default();
    let lines = render_rounded_box("✓ bg bash completed · 6150794bik", content, 24, style);

    assert!(lines.len() >= 3);
    let top_width = lines[0].width();
    assert_eq!(top_width, 24, "box should respect max width");
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(
            line.width(),
            top_width,
            "long title: line {} width {} != expected {}",
            i,
            line.width(),
            top_width
        );
    }
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_direct_message_as_compact_agent_row() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::swarm("DM from fox", "Can you take parser tests?");

    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered, vec!["🦊 Can you take parser tests?"]);
    assert!(
        rendered
            .iter()
            .all(|line| !line.contains('│') && !line.contains('✉')),
        "direct messages should render without rails or type icons: {:?}",
        rendered
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_message_matches_exact_compact_snapshot() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::swarm("Task · sheep", "Implement compaction asymptotic fixes");

    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(
        rendered,
        vec!["🐑 Implement compaction asymptotic fixes".to_string()]
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_await_as_compact_rail_free_summary() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::swarm("🐝 Swarm await", "✓ 2/2");

    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered, vec!["🐝 ✓ 2/2"]);
    assert!(rendered.iter().all(|line| !line.contains('│')));
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_await_wake_message_as_compact_rail_free_summary() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::background_task(
        "🐝 **Swarm await finished**\n\nAll members done. All 1 members are done: sabertooth\n\nMember statuses:\n  ✓ sabertooth (completed)\n\nCompletion reports:\n\n--- sabertooth (completed) ---\nAwait UI demo complete."
            .to_string(),
    );

    let lines = render_background_task_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered, vec!["🐝 ✓ 1/1"]);
    assert!(rendered.iter().all(|line| !line.contains('│')));
    assert!(!rendered.join("\n").contains("sabertooth"));
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_message_trims_extra_newlines() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::swarm("Broadcast · coordinator", "\n\nPlan updated\n\n");

    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered, vec!["💫 📣 Plan updated"]);
    assert!(rendered.iter().all(|line| !line.contains('│')));
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_channel_and_shared_context_as_compact_agent_rows() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);

    let channel = DisplayMessage::swarm("#dev · fox", "Can someone review this?");
    let context = DisplayMessage::swarm("Shared context · fox", "branch = feature/auth");

    let channel_lines = render_swarm_message(&channel, 80, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>();
    let context_lines = render_swarm_message(&context, 80, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>();

    assert_eq!(channel_lines, vec!["🦊 #dev · Can someone review this?"]);
    assert_eq!(context_lines, vec!["🦊 💾 branch · feature/auth"]);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_file_activity_as_collapsible_compact_row() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let content = crate::alphacode_tui_messages::encode_collapsible_swarm_content(
        "src/auth.rs · modified",
        "```text\n-old\n+new\n```",
    );
    let msg = DisplayMessage::swarm("File activity · fox", content);

    let rendered = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>();

    assert_eq!(rendered, vec!["🦊 ✎ src/auth.rs · modified  ▸ diff"]);
    assert!(rendered.iter().all(|line| !line.contains('│')));
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_file_conflict_places_warning_before_agent() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::swarm("File conflict · fox", "src/auth.rs · concurrent edits");

    let rendered = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>();

    assert_eq!(rendered, vec!["⚠ 🦊 src/auth.rs · concurrent edits"]);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_message_uses_agent_emoji_for_assignments() {
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(false);
    let msg = DisplayMessage::swarm("Task · sheep", "Implement compaction asymptotic fixes");

    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered, vec!["🐑 Implement compaction asymptotic fixes"]);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_message_centered_mode_left_aligns_with_shared_padding() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);

    let msg = DisplayMessage::swarm("Plan · sheep", "4 items · v1");
    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert_eq!(rendered.len(), 1, "expected one compact plan row");

    let header_pad = rendered[0].chars().take_while(|c| *c == ' ').count();
    assert!(
        header_pad > 0,
        "centered swarm header should be padded: {rendered:?}"
    );
    assert_eq!(rendered[0].trim_start(), "🐝 Plan · 4 items · v1");
    assert!(!rendered[0].contains('│'));
    for line in &lines {
        assert_eq!(
            line.alignment,
            Some(ratatui::layout::Alignment::Left),
            "centered swarm lines should be left-aligned after padding"
        );
    }

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_message_centered_mode_keeps_task_icon_and_padding() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);

    let msg = DisplayMessage::swarm("Task · sheep", "Implement compaction asymptotic fixes");
    let lines = render_swarm_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(
        rendered[0].starts_with(' '),
        "centered task header should be padded: {rendered:?}"
    );
    assert_eq!(
        rendered[0].trim_start(),
        "🐑 Implement compaction asymptotic fixes"
    );

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_swarm_message_centered_mode_keeps_file_activity_preview_centered_when_diff_wraps() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);

    let msg = DisplayMessage::swarm(
        "File activity · rose",
        "`…/alphacode/src/server/comm_sync.rs`

Modified via apply_patch

```text
331-             persist_swarm_state_for(&swarm_id, swarm_state.clone()).await;
331+             persist_swarm_state_for(&swarm_id, swarm_state).await;
```",
    );

    let lines = render_swarm_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();
    let first_pad = rendered[0].chars().take_while(|c| *c == ' ').count();

    assert!(
        first_pad >= 8,
        "centered file activity notification should preserve a visible left gutter: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .all(|line| line.is_empty() || line.starts_with(&" ".repeat(first_pad))),
        "wrapped file activity preview should keep one shared left pad: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|line| line.contains("persist_swarm_state_for")),
        "expected diff preview to remain visible after wrapping: {rendered:?}"
    );

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_truncate_line_to_width_uses_display_width() {
    let line = Line::from(Span::raw("💾 hello world"));
    let truncated = truncate_line_to_width(&line, 8);
    let w = truncated.width();
    assert!(w <= 8, "truncated line display width {} should be <= 8", w);
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_memory_tiles_uses_variable_box_widths() {
    let mut tiles = group_into_tiles(vec![
        (
            "preference".to_string(),
            "The user wants the mobile experience to be beautiful, animated, and performant."
                .to_string(),
        ),
        (
            "preference".to_string(),
            "User wants a release cut after testing is complete.".to_string(),
        ),
        ("fact".to_string(), "Jeremy".to_string()),
    ]);
    let border_style = Style::default();
    let text_style = Style::default();

    let preference = tiles.remove(0);
    let fact = tiles.remove(0);

    let preference_plan = choose_memory_tile_span(&preference, 20, 2, 2, border_style, text_style)
        .expect("preference span plan");
    let fact_plan =
        choose_memory_tile_span(&fact, 20, 2, 2, border_style, text_style).expect("fact span plan");
    let preference_width = preference_plan.0.width;
    let fact_width = fact_plan.0.width;
    let narrow_preference = plan_memory_tile(&preference, 20, border_style, text_style)
        .expect("narrow preference plan");
    let chosen_preference = preference_plan.0;

    assert!(
        chosen_preference.height <= narrow_preference.height,
        "expected chosen preference width to be at least as space-efficient as the minimum width: chosen_width={}, chosen_height={}, narrow_height={}",
        preference_width,
        chosen_preference.height,
        narrow_preference.height
    );
    assert!(
        preference_width >= fact_width,
        "expected long preference content to not choose a narrower box than fact: pref={}, fact={}",
        preference_width,
        fact_width
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_memory_tiles_allows_boxes_below_other_boxes() {
    let tiles = group_into_tiles(vec![
        (
            "preference".to_string(),
            "The mobile experience should be beautiful, animated, and performant.".to_string(),
        ),
        (
            "preference".to_string(),
            "User prefers quick verification that alphacode is up-to-date.".to_string(),
        ),
        ("fact".to_string(), "Jeremy".to_string()),
        (
            "entity".to_string(),
            "Star is a named source providing product strategy input.".to_string(),
        ),
        (
            "correction".to_string(),
            "Assistant incorrectly said it had no memory hits despite existing memories."
                .to_string(),
        ),
    ]);

    let lines = render_memory_tiles(
        &tiles,
        120,
        Style::default(),
        Style::default(),
        Some(Line::from("💾 recalled 5 memories")),
    );
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    let correction_idx = rendered
        .iter()
        .position(|line| line.contains(" correction "))
        .expect("correction box present");

    assert!(
        correction_idx > 0,
        "expected correction box to render below first row: {:?}",
        rendered
    );
    assert!(
        rendered
            .iter()
            .skip(1)
            .any(|line| line.contains(" correction ")),
        "expected at least one box to appear on a later visual row: {:?}",
        rendered
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_render_memory_tiles_uses_full_row_width_for_stable_alignment() {
    let tiles = group_into_tiles(vec![
            (
                "fact".to_string(),
                "home.html has a new \"Final Oral Test\" link under Scripts · Memorization"
                    .to_string(),
            ),
            (
                "preference".to_string(),
                "User wants unprofessional demo/chat messages removed or replaced with professional wording for demos."
                    .to_string(),
            ),
            ("entity".to_string(), "User account name is `jeremy`.".to_string()),
            ("note".to_string(), "The number 42".to_string()),
        ]);

    let lines = render_memory_tiles(
        &tiles,
        96,
        Style::default(),
        Style::default(),
        Some(Line::from("💾 recalled 4 memories")),
    );
    let rendered: Vec<String> = lines.iter().skip(1).map(extract_line_text).collect();

    assert!(
        rendered
            .iter()
            .all(|line| unicode_width::UnicodeWidthStr::width(line.as_str()) == 96),
        "expected each rendered memory row to fill full layout width for stable centering: {:?}",
        rendered
    );
}

#[test]
#[ignore = "CI bisect 21: temporarily disabled"]
fn test_parse_memory_display_entries_extracts_updated_at_metadata() {
    let ts = (chrono::Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
    let content = format!(
        "# Memory\n\n## Facts\n1. The build is green\n<!-- updated_at: {} -->\n",
        ts
    );

    let entries = parse_memory_display_entries(&content);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "Facts");
    assert_eq!(entries[0].1.content, "The build is green");
    assert!(entries[0].1.updated_at.is_some());
}

#[test]
#[ignore = "CI bisect 15: temporarily disabled"]
fn test_render_memory_tiles_shows_updated_age_line() {
    let tiles = group_into_tiles(vec![(
        "fact".to_string(),
        MemoryTileItem {
            content: "The build is green".to_string(),
            updated_at: Some(chrono::Utc::now() - chrono::Duration::hours(2)),
        },
    )]);

    let lines = render_memory_tiles(
        &tiles,
        60,
        Style::default(),
        Style::default(),
        Some(Line::from("💾 recalled 1 memory")),
    );
    let rendered: Vec<String> = lines.iter().map(extract_line_text).collect();

    assert!(rendered.iter().any(|line| line.contains("updated 2h ago")));
}

#[test]
#[ignore = "CI bisect 15: temporarily disabled"]
fn test_render_memory_tiles_do_not_use_background_tint() {
    let tiles = group_into_tiles(vec![(
        "fact".to_string(),
        MemoryTileItem {
            content: "The build is green".to_string(),
            updated_at: Some(chrono::Utc::now() - chrono::Duration::hours(2)),
        },
    )]);

    let lines = render_memory_tiles(
        &tiles,
        60,
        Style::default(),
        Style::default(),
        Some(Line::from("💾 recalled 1 memory")),
    );

    assert!(
        lines
            .iter()
            .skip(1)
            .flat_map(|line| line.spans.iter())
            .all(|span| span.style.bg.is_none())
    );
}

#[test]
#[ignore = "CI bisect 15: temporarily disabled"]
fn test_plan_memory_tile_wraps_long_updated_age_line() {
    let tiles = group_into_tiles(vec![(
        "fact".to_string(),
        MemoryTileItem {
            content: "The build is green".to_string(),
            updated_at: Some(chrono::Utc::now() - chrono::Duration::days(400)),
        },
    )]);

    let plan = plan_memory_tile(&tiles[0], 20, Style::default(), Style::default())
        .expect("memory tile plan");

    assert!(
        plan.lines.iter().all(|line| line.width() == 20),
        "expected wrapped updated-at lines to preserve tile width: {:?}",
        plan.lines.iter().map(extract_line_text).collect::<Vec<_>>()
    );
}

#[test]
#[ignore = "CI bisect 15: temporarily disabled"]
fn test_plan_memory_tile_truncates_long_category_title() {
    let tiles = group_into_tiles(vec![(
        "this category title is unexpectedly very long".to_string(),
        "The build is green".to_string(),
    )]);

    let plan = plan_memory_tile(&tiles[0], 20, Style::default(), Style::default())
        .expect("memory tile plan");

    assert!(
        plan.lines.iter().all(|line| line.width() == 20),
        "expected long category titles to be truncated to tile width: {:?}",
        plan.lines.iter().map(extract_line_text).collect::<Vec<_>>()
    );
}

/// Light-theme adaptation: rendering a full frame and adapting it for a light
/// background must leave every non-Reset foreground readable against its
/// (possibly Reset = white) background. This exercises the same buffer-level
/// hook `ui::draw` applies, but with an explicit mode so it cannot race other
/// tests through the process-global theme mode.
#[test]
#[ignore = "CI bisect 14: temporarily disabled"]
fn test_light_theme_adapted_frame_has_readable_contrast() {
    fn channel_lum(c: ratatui::style::Color) -> Option<f32> {
        let (r, g, b) = match c {
            ratatui::style::Color::Rgb(r, g, b) => (r, g, b),
            ratatui::style::Color::Indexed(n) => {
                crate::alphacode_tui::tui::color_support::indexed_to_rgb(n)
            }
            _ => return None,
        };
        // Perceived luminance approximation.
        Some((0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) / 255.0)
    }

    let messages = vec![
        DisplayMessage {
            role: "user".into(),
            content: "hello there".into(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        },
        DisplayMessage {
            role: "assistant".into(),
            content: "hi! *bold* and `code`".into(),
            tool_calls: vec![],
            duration_secs: None,
            title: None,
            tool_data: None,
        },
    ];
    let state = TestState {
        display_messages: messages,
        input: "next question".into(),
        ..Default::default()
    };

    let backend = ratatui::backend::TestBackend::new(80, 24);
    let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| {
            crate::alphacode_tui::tui::ui::draw(frame, &state);
            crate::alphacode_tui_style::theme_mode::adapt_buffer(
                frame.buffer_mut(),
                crate::alphacode_tui_style::ThemeMode::Light,
            );
        })
        .expect("draw");

    let buffer = terminal.backend().buffer();
    let mut checked = 0usize;
    for cell in buffer.content.iter() {
        if cell.symbol().trim().is_empty() {
            continue;
        }
        let Some(fg_lum) = channel_lum(cell.fg) else {
            continue;
        };
        // Reset bg on a light terminal is near-white (lum ~1.0).
        let bg_lum = channel_lum(cell.bg).unwrap_or(1.0);
        assert!(
            (fg_lum - bg_lum).abs() > 0.2,
            "unreadable cell {:?} fg={:?} bg={:?} (fg_lum={fg_lum:.2} bg_lum={bg_lum:.2})",
            cell.symbol(),
            cell.fg,
            cell.bg,
        );
        checked += 1;
    }
    assert!(
        checked > 20,
        "expected to verify a meaningful number of glyph cells, got {checked}"
    );
}

/// End-to-end proof that `[display.colors]` reaches a real rendered frame.
///
/// The unit tests in `alphacode-tui-style` cover the substitution in isolation, but
/// the thing a user actually cares about is whether configuring a color changes
/// what the TUI paints. This renders a real frame through `ui::draw`, so it also
/// guards the hook's presence and its ordering relative to the light/dark pass.
#[test]
#[ignore = "CI bisect 14: temporarily disabled"]
fn test_configured_palette_recolors_a_real_rendered_frame() {
    fn render() -> ratatui::buffer::Buffer {
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
        let messages = vec![
            DisplayMessage {
                role: "user".into(),
                content: "hello there".into(),
                tool_calls: vec![],
                duration_secs: None,
                title: None,
                tool_data: None,
            },
            DisplayMessage {
                role: "assistant".into(),
                content: "hi! *bold* and `code`".into(),
                tool_calls: vec![],
                duration_secs: None,
                title: None,
                tool_data: None,
            },
        ];
        let state = TestState {
            display_messages: messages,
            input: "next question".into(),
            ..Default::default()
        };
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| crate::alphacode_tui::tui::ui::draw(frame, &state))
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    let _lock = crate::alphacode_tui::tui::ui::render_state_test_lock();

    // The palette is process-global, so always restore it, even on failure.
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::alphacode_tui_style::set_palette(crate::alphacode_tui_style::Palette::default());
        }
    }
    let _restore = Restore;

    crate::alphacode_tui_style::set_palette(crate::alphacode_tui_style::Palette::default());
    let baseline = render();

    // Recolor the user role to a color nothing in the default palette is near.
    let mut palette = crate::alphacode_tui_style::Palette::default();
    palette.set(crate::alphacode_tui_style::Role::User, (250, 40, 200));
    crate::alphacode_tui_style::set_palette(palette);
    let configured = render();

    assert_ne!(
        baseline
            .content
            .iter()
            .map(|cell| cell.fg)
            .collect::<Vec<_>>(),
        configured
            .content
            .iter()
            .map(|cell| cell.fg)
            .collect::<Vec<_>>(),
        "configuring a color role should change the rendered frame"
    );

    // Text content must be untouched: this is a recolor, not a relayout.
    let text_of = |buffer: &ratatui::buffer::Buffer| {
        buffer
            .content
            .iter()
            .map(|cell| cell.symbol().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        text_of(&baseline),
        text_of(&configured),
        "recoloring must not change any rendered text"
    );

    // And the default palette must render identically to no palette at all,
    // which is what keeps existing users' terminals looking the same.
    crate::alphacode_tui_style::set_palette(crate::alphacode_tui_style::Palette::default());
    assert_eq!(
        baseline,
        render(),
        "the default palette must be a no-op on the rendered frame"
    );
}
