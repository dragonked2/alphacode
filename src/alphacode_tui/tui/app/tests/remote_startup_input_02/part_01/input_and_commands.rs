//! Input and commands regression scenarios.
use super::*;

#[test]
fn test_handle_key_cursor_movement() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('a'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('b'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('c'), KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.cursor_pos(), 3);

    app.handle_key(KeyCode::Left, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.cursor_pos(), 2);

    app.handle_key(KeyCode::Home, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.cursor_pos(), 0);

    app.handle_key(KeyCode::End, KeyModifiers::empty()).unwrap();
    assert_eq!(app.cursor_pos(), 3);
}

#[test]
fn test_handle_key_edits_extended_grapheme_clusters_atomically() {
    let mut app = create_test_app();
    let family = "👨‍👩‍👧‍👦";
    let combining = "e\u{301}";
    let input = format!("A{family}{combining}");
    app.set_input_for_test(input.clone());

    app.handle_key(KeyCode::Left, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.cursor_pos(), input.len() - combining.len());
    app.handle_key(KeyCode::Left, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.cursor_pos(), "A".len());

    app.handle_key(KeyCode::Right, KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Backspace, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.input(), format!("A{combining}"));
    assert_eq!(app.cursor_pos(), "A".len());

    app.set_input_for_test(input);
    app.cursor_pos = "A".len();
    app.handle_key(KeyCode::Delete, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.input(), format!("A{combining}"));
    assert_eq!(app.cursor_pos(), "A".len());

    app.handle_key(KeyCode::End, KeyModifiers::empty()).unwrap();
    app.handle_key(KeyCode::Backspace, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.input(), "A");
}

#[test]
fn test_handle_key_ctrl_word_movement_and_delete() {
    let mut app = create_test_app();
    app.set_input_for_test("hello world again");

    app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.cursor_pos(), "hello world ".len());

    app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.cursor_pos(), "hello ".len());

    app.handle_key(KeyCode::Right, KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.cursor_pos(), "hello world ".len());

    app.handle_key(KeyCode::Backspace, KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.input(), "hello again");
    assert_eq!(app.cursor_pos(), "hello ".len());
}

#[test]
fn test_handle_key_ctrl_backspace_csi_u_char_fallback_deletes_word() {
    let mut app = create_test_app();
    app.set_input_for_test("hello world again");

    app.handle_key(KeyCode::Char('\u{8}'), KeyModifiers::CONTROL)
        .unwrap();

    assert_eq!(app.input(), "hello world ");
    assert_eq!(app.cursor_pos(), "hello world ".len());
}

#[test]
fn test_handle_key_super_backspace_deletes_previous_word() {
    let mut app = create_test_app();
    app.set_input_for_test("hello world again");

    app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
        .unwrap();
    app.handle_key(KeyCode::Backspace, KeyModifiers::SUPER)
        .unwrap();

    // Cmd+Backspace deletes the previous word, leaving the cursor at the new boundary.
    assert_eq!(app.input(), "hello again");
    assert_eq!(app.cursor_pos(), "hello ".len());
}

#[test]
fn test_handle_key_super_delete_aliases_delete_previous_word() {
    for code in [KeyCode::Delete, KeyCode::Char('\u{7f}')] {
        let mut app = create_test_app();
        app.set_input_for_test("hello world again");

        app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
            .unwrap();
        app.handle_key(code, KeyModifiers::SUPER).unwrap();

        assert_eq!(app.input(), "hello again");
        assert_eq!(app.cursor_pos(), "hello ".len());
    }
}

#[test]
fn test_handle_key_alt_delete_aliases_delete_previous_word() {
    for code in [KeyCode::Backspace, KeyCode::Delete, KeyCode::Char('\u{7f}')] {
        let mut app = create_test_app();
        app.set_input_for_test("hello world again");

        app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
            .unwrap();
        app.handle_key(code, KeyModifiers::ALT).unwrap();

        assert_eq!(app.input(), "hello again");
        assert_eq!(app.cursor_pos(), "hello ".len());
    }
}

#[test]
fn test_handle_key_ctrl_k_deletes_to_end() {
    let mut app = create_test_app();
    app.set_input_for_test("hello world again");

    app.handle_key(KeyCode::Left, KeyModifiers::CONTROL)
        .unwrap();
    app.handle_key(KeyCode::Char('k'), KeyModifiers::CONTROL)
        .unwrap();

    assert_eq!(app.input(), "hello world ");
    assert_eq!(app.cursor_pos(), "hello world ".len());
}

#[test]
fn test_handle_key_super_left_right_move_to_edges() {
    let mut app = create_test_app();
    app.set_input_for_test("hello world");

    if cfg!(target_os = "macos") {
        // On macOS, Cmd+Left/Right default to effort cycling, so the cursor
        // must NOT move; Home/End still jump to the edges.
        let before = app.cursor_pos();
        app.handle_key(KeyCode::Left, KeyModifiers::SUPER).unwrap();
        assert_eq!(app.cursor_pos(), before);

        app.handle_key(KeyCode::Home, KeyModifiers::empty()).unwrap();
        assert_eq!(app.cursor_pos(), 0);

        app.handle_key(KeyCode::End, KeyModifiers::empty()).unwrap();
        assert_eq!(app.cursor_pos(), "hello world".len());
    } else {
        app.handle_key(KeyCode::Left, KeyModifiers::SUPER).unwrap();
        assert_eq!(app.cursor_pos(), 0);

        app.handle_key(KeyCode::Right, KeyModifiers::SUPER).unwrap();
        assert_eq!(app.cursor_pos(), "hello world".len());
    }
}

#[test]
fn test_handle_key_alt_left_right_move_by_word() {
    // On non-macOS platforms Alt+Left/Right default to effort cycling, so the
    // word-move behavior only applies where Cmd+Left/Right own effort cycling.
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut app = create_test_app();
    app.set_input_for_test("hello world");

    app.handle_key(KeyCode::Left, KeyModifiers::ALT).unwrap();
    assert_eq!(app.cursor_pos(), "hello ".len());

    app.handle_key(KeyCode::Left, KeyModifiers::ALT).unwrap();
    assert_eq!(app.cursor_pos(), 0);

    // Forward lands at the start of the next word, matching Alt+F.
    app.handle_key(KeyCode::Right, KeyModifiers::ALT).unwrap();
    assert_eq!(app.cursor_pos(), "hello ".len());

    app.handle_key(KeyCode::Right, KeyModifiers::ALT).unwrap();
    assert_eq!(app.cursor_pos(), "hello world".len());
}

#[test]
fn test_handle_key_super_z_undoes_input_change() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('a'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('b'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('z'), KeyModifiers::SUPER)
        .unwrap();

    assert_eq!(app.input(), "a");
    assert_eq!(app.cursor_pos(), 1);
}

#[test]
fn test_handle_key_ctrl_h_does_not_insert_text() {
    let mut app = create_test_app();
    app.set_input_for_test("hello");

    app.handle_key(KeyCode::Char('h'), KeyModifiers::CONTROL)
        .unwrap();

    assert_eq!(app.input(), "hello");
    assert_eq!(app.cursor_pos(), "hello".len());
}

#[test]
fn test_handle_key_escape_clears_input() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('t'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('e'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('s'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('t'), KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.input(), "test");

    app.handle_key(KeyCode::Esc, KeyModifiers::empty()).unwrap();

    assert!(app.input().is_empty());
    assert_eq!(app.cursor_pos(), 0);
    assert_eq!(
        app.status_notice(),
        Some("Input cleared - Ctrl+Z to restore".to_string())
    );
}

#[test]
fn test_handle_key_ctrl_z_restores_escaped_input() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('t'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('e'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('s'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('t'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Esc, KeyModifiers::empty()).unwrap();

    app.handle_key(KeyCode::Char('z'), KeyModifiers::CONTROL)
        .unwrap();

    assert_eq!(app.input(), "test");
    assert_eq!(app.cursor_pos(), 4);
    assert_eq!(app.status_notice(), Some("↶ Input restored".to_string()));
}

#[test]
fn test_handle_key_ctrl_z_undoes_typing() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('a'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('b'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('c'), KeyModifiers::empty())
        .unwrap();

    app.handle_key(KeyCode::Char('z'), KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.input(), "ab");
    assert_eq!(app.cursor_pos(), 2);

    app.handle_key(KeyCode::Char('z'), KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.input(), "a");
    assert_eq!(app.cursor_pos(), 1);
}

#[test]
fn test_handle_key_ctrl_u_clears_input() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('t'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('e'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('s'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('t'), KeyModifiers::empty())
        .unwrap();

    app.handle_key(KeyCode::Char('u'), KeyModifiers::CONTROL)
        .unwrap();

    assert!(app.input().is_empty());
    assert_eq!(app.cursor_pos(), 0);
}

#[test]
fn test_submit_input_adds_message() {
    let mut app = create_test_app();

    // Type and submit
    app.handle_key(KeyCode::Char('h'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('i'), KeyModifiers::empty())
        .unwrap();
    app.submit_input();

    // Check message was added to display
    assert_eq!(app.display_messages().len(), 1);
    assert_eq!(app.display_messages()[0].role, "user");
    assert_eq!(app.display_messages()[0].content, "hi");

    // Check processing state
    assert!(app.is_processing());
    assert!(app.pending_turn);
    assert!(app.session_save_pending);
    assert!(matches!(app.status(), ProcessingStatus::Sending));
    assert!(app.elapsed().is_some());

    // Input should be cleared
    assert!(app.input().is_empty());
}

#[test]
fn test_submit_input_commits_pending_streaming_assistant_text_before_user_message() {
    let mut app = create_test_app();
    app.display_messages.push(DisplayMessage::tool(
        "file contents",
        crate::message::ToolCall {
            id: "tool_read".to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "src/main.rs"}),
            intent: None, thought_signature: None, },
    ));
    app.bump_display_messages_version();
    app.streaming.streaming_text = "Here is the final paragraph".to_string();
    // Mirror the real streaming caller: append any paced chunk the buffer reveals.
    // The paced StreamBuffer may reveal part of the text immediately, so commit
    // (below) must still flush the remainder.
    let ops = app.stream_buffer.push_text(" that was still buffered.");
    app.apply_stream_ops(ops);

    app.input = "follow up".to_string();
    app.cursor_pos = app.input.len();
    app.submit_input();

    assert_eq!(app.display_messages().len(), 3);
    assert_eq!(app.display_messages()[0].role, "tool");
    assert_eq!(app.display_messages()[1].role, "assistant");
    assert_eq!(
        app.display_messages()[1].content,
        "Here is the final paragraph that was still buffered."
    );
    assert_eq!(app.display_messages()[2].role, "user");
    assert_eq!(app.display_messages()[2].content, "follow up");
    assert!(app.streaming_text().is_empty());
    assert!(app.stream_buffer.is_empty());
}

#[test]
fn test_message_while_processing_interleaves() {
    let mut app = create_test_app();

    // Simulate processing state
    app.is_processing = true;

    for c in "test".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }

    // Queue mode is gone: a mid-turn Enter interleaves into the running turn
    // instead of being parked in a queue.
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.queued_count(), 0);
    assert!(app.input().is_empty());
    assert_eq!(app.interleave_message.as_deref(), Some("test"));
    assert!(app.display_messages().is_empty());
}

#[test]
fn test_ctrl_tab_is_inert_after_queue_mode_removal() {
    let mut app = create_test_app();
    let before = app.status_notice();
    // Queue mode is gone, so Ctrl+Tab no longer toggles anything or posts a
    // status notice.
    app.handle_key(KeyCode::Char('t'), KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.status_notice(), before);
}

#[test]
fn test_transfer_command_queues_pause_while_processing_locally() {
    let mut app = create_test_app();
    app.is_processing = true;

    commands::handle_transfer_command_local(&mut app);

    assert!(app.pending_transfer_request);
    let pause_message = commands::transfer_pause_message();
    assert_eq!(
        app.interleave_message.as_deref(),
        Some(pause_message.as_str())
    );
    assert_eq!(
        app.status_notice(),
        Some("Transfer queued after current turn".to_string())
    );
}

#[test]
fn test_shift_enter_inserts_newline() {
    let mut app = create_test_app();
    app.is_processing = true;

    app.handle_key(KeyCode::Char('h'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Enter, KeyModifiers::SHIFT).unwrap();
    app.handle_key(KeyCode::Char('i'), KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.input(), "h\ni");
    assert_eq!(app.queued_count(), 0);
    assert_eq!(app.interleave_message.as_deref(), None);
}

#[test]
fn test_alt_enter_inserts_newline() {
    let mut app = create_test_app();
    app.is_processing = true;

    app.handle_key(KeyCode::Char('h'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Enter, KeyModifiers::ALT).unwrap();
    app.handle_key(KeyCode::Char('i'), KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.input(), "h\ni");
    assert_eq!(app.queued_count(), 0);
    assert_eq!(app.interleave_message.as_deref(), None);
}

#[test]
fn test_ctrl_enter_interleaves_while_processing() {
    let mut app = create_test_app();
    app.is_processing = true;

    app.handle_key(KeyCode::Char('h'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('i'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Enter, KeyModifiers::CONTROL)
        .unwrap();

    // Ctrl+Enter mid-turn interleaves; nothing is queued.
    assert_eq!(app.queued_count(), 0);
    assert_eq!(app.interleave_message.as_deref(), Some("hi"));
    assert!(app.input().is_empty());
}

#[test]
fn test_cmd_enter_interleaves_while_processing() {
    let mut app = create_test_app();
    app.is_processing = true;

    app.handle_key(KeyCode::Char('h'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('i'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Enter, KeyModifiers::SUPER).unwrap();

    assert_eq!(app.queued_count(), 0);
    assert_eq!(app.interleave_message.as_deref(), Some("hi"));
    assert!(app.input().is_empty());
}

#[test]
fn test_typing_during_processing() {
    let mut app = create_test_app();
    app.is_processing = true;

    // Should still be able to type
    app.handle_key(KeyCode::Char('a'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('b'), KeyModifiers::empty())
        .unwrap();
    app.handle_key(KeyCode::Char('c'), KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.input(), "abc");
}

#[test]
fn test_ctrl_c_requests_cancel_while_processing() {
    let mut app = create_test_app();
    app.is_processing = true;
    app.interleave_message = Some("queued interrupt".to_string());
    app.pending_soft_interrupts
        .push("pending soft interrupt".to_string());

    app.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL)
        .unwrap();

    assert!(app.cancel_requested);
    assert!(app.interleave_message.is_none());
    assert!(app.pending_soft_interrupts.is_empty());
    assert_eq!(app.status_notice(), Some("Interrupting...".to_string()));
}

#[test]
fn test_ctrl_c_still_arms_quit_when_idle() {
    let mut app = create_test_app();

    app.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL)
        .unwrap();

    assert!(!app.cancel_requested);
    assert!(app.quit_pending.is_some());
    assert_eq!(
        app.status_notice(),
        Some("Press Ctrl+C again to quit".to_string())
    );
}

#[test]
fn test_ctrl_x_cuts_entire_input_line_to_clipboard() {
    let mut app = create_test_app();
    app.input = "hello world".to_string();
    app.cursor_pos = 5;

    let copied = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let copied_for_closure = copied.clone();

    let cut = input::cut_input_line_to_clipboard_with(&mut app, |text| {
        *copied_for_closure.lock().unwrap() = text.to_string();
        true
    });

    assert!(cut);
    assert_eq!(&*copied.lock().unwrap(), "hello world");
    assert!(app.input().is_empty());
    assert_eq!(app.cursor_pos(), 0);
    assert_eq!(app.status_notice(), Some("✂ Cut input line".to_string()));

    app.handle_key(KeyCode::Char('z'), KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.input(), "hello world");
    assert_eq!(app.cursor_pos(), 5);
}

#[test]
fn test_ctrl_a_keeps_home_behavior_when_input_present() {
    let mut app = create_test_app();
    app.input = "hello world".to_string();
    app.cursor_pos = app.input.len();

    app.handle_key(KeyCode::Char('a'), KeyModifiers::CONTROL)
        .unwrap();

    assert_eq!(app.input(), "hello world");
    assert_eq!(app.cursor_pos(), 0);
}

#[test]
fn test_retrieve_pending_message_edits_interleaved_message() {
    let mut app = create_test_app();
    app.is_processing = true;

    for c in "hello".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    assert_eq!(app.interleave_message.as_deref(), Some("hello"));
    assert!(app.input().is_empty());

    app.handle_key(KeyCode::Up, KeyModifiers::CONTROL).unwrap();

    assert_eq!(app.interleave_message.as_deref(), None);
    assert_eq!(app.input(), "hello");
    assert_eq!(app.cursor_pos(), 5); // Cursor at end
}

#[test]
fn test_retrieve_pending_message_with_alt_and_super_up() {
    // Ctrl+Up, Alt(Option)+Up and Cmd(Super)+Up must all recall the interleaved
    // message so the gesture works regardless of which modifier the terminal
    // forwards.
    for modifier in [
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SUPER,
    ] {
        let mut app = create_test_app();
        app.is_processing = true;

        for c in "hello".chars() {
            app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
                .unwrap();
        }
        app.handle_key(KeyCode::Enter, KeyModifiers::empty())
            .unwrap();

        assert_eq!(
            app.interleave_message.as_deref(),
            Some("hello"),
            "modifier {modifier:?}"
        );
        assert!(app.input().is_empty(), "modifier {modifier:?}");

        app.handle_key(KeyCode::Up, modifier).unwrap();

        assert_eq!(
            app.interleave_message.as_deref(),
            None,
            "modifier {modifier:?}"
        );
        assert_eq!(app.input(), "hello", "modifier {modifier:?}");
        assert_eq!(app.cursor_pos(), 5, "modifier {modifier:?}");
    }
}

#[test]
fn test_retrieve_pending_message_recalls_the_interleave() {
    let mut app = create_test_app();
    app.is_processing = true;

    for c in "urgent".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();

    for c in "later".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    app.handle_key(KeyCode::Enter, KeyModifiers::CONTROL)
        .unwrap();

    // The latest interleave wins; nothing is queued.
    assert_eq!(app.interleave_message.as_deref(), Some("later"));
    assert_eq!(app.queued_count(), 0);

    app.retrieve_pending_message_for_edit();

    assert_eq!(app.input(), "later");
    assert_eq!(app.interleave_message.as_deref(), None);
    assert_eq!(app.queued_count(), 0);
}

#[test]
fn test_send_action_modes() {
    let mut app = create_test_app();

    // Mid-turn, every Enter variant interleaves (queue mode is gone).
    app.is_processing = true;
    assert_eq!(app.send_action(false), SendAction::Interleave);
    assert_eq!(app.send_action(true), SendAction::Interleave);

    // Slash commands still submit directly even mid-turn.
    app.input = "/help".to_string();
    assert_eq!(app.send_action(false), SendAction::Submit);

    app.input = "/usr/bin/env".to_string();
    assert_eq!(app.send_action(false), SendAction::Interleave);
    assert_eq!(app.send_action(true), SendAction::Interleave);

    app.input = "hello".to_string();
    app.is_processing = false;
    assert_eq!(app.send_action(false), SendAction::Submit);
}

#[test]
fn test_send_action_submits_bang_commands_while_processing() {
    let mut app = create_test_app();
    app.is_processing = true;
    app.input = "!pwd".to_string();

    assert_eq!(app.send_action(false), SendAction::Submit);
    assert_eq!(app.send_action(true), SendAction::Submit);
}
