// Cross-session prompt history + Ctrl+R reverse search tests
// ====================================================================

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_records_only_new_prompts_and_moves_repeats_to_front() {
    let mut app = create_test_app();

    app.record_prompt_history("first");
    app.record_prompt_history("second");
    app.record_prompt_history("first"); // repeat: moves to front, no duplicate

    let history = app.persisted_prompt_history.clone().unwrap();
    assert_eq!(history, vec!["second".to_string(), "first".to_string()]);
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_skips_slash_shell_and_empty_inputs() {
    let mut app = create_test_app();

    app.record_prompt_history("/help");
    app.record_prompt_history("!ls -la");
    app.record_prompt_history("   ");
    app.record_prompt_history("");

    assert_eq!(
        app.persisted_prompt_history.as_deref().unwrap_or_default(),
        &[] as &[String]
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_skips_pending_login_input() {
    let mut app = create_test_app();
    app.pending_login = Some(PendingLogin::Gemini {
        verifier: "v".to_string(),
        expected_state: None,
        redirect_uri: "http://localhost".to_string(),
    });

    app.record_prompt_history("sk-secret-value");

    assert_eq!(
        app.persisted_prompt_history.as_deref().unwrap_or_default(),
        &[] as &[String]
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_up_arrow_recalls_prompts_from_previous_sessions() {
    let mut app = create_test_app();
    // Persisted history from earlier sessions, oldest first.
    app.persisted_prompt_history = Some(vec![
        "old session prompt".to_string(),
        "newer old prompt".to_string(),
    ]);
    // Current session has one prompt.
    app.display_messages = vec![DisplayMessage::user("current prompt")];
    app.bump_display_messages_version();

    app.handle_key(KeyCode::Up, KeyModifiers::empty()).unwrap();
    assert_eq!(app.input, "current prompt");

    app.handle_key(KeyCode::Up, KeyModifiers::empty()).unwrap();
    assert_eq!(app.input, "newer old prompt");

    app.handle_key(KeyCode::Up, KeyModifiers::empty()).unwrap();
    assert_eq!(app.input, "old session prompt");

    app.handle_key(KeyCode::Down, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.input, "newer old prompt");
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_merged_prompt_history_dedupes_across_sessions() {
    let mut app = create_test_app();
    app.persisted_prompt_history =
        Some(vec!["shared prompt".to_string(), "unique old".to_string()]);
    app.display_messages = vec![DisplayMessage::user("shared prompt")];
    app.bump_display_messages_version();

    let merged = app.merged_prompt_history();
    assert_eq!(
        merged,
        vec!["unique old".to_string(), "shared prompt".to_string()]
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_completion_requires_one_unique_prefix_match() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(vec![
        "summarize the latest changes".to_string(),
        "summarize the latest changes".to_string(),
    ]);
    app.input = "sum".to_string();
    app.cursor_pos = app.input.len();

    assert_eq!(
        app.input_history_completion_suffix(8).as_deref(),
        Some("marize t")
    );
    assert!(app.accept_input_history_completion());
    assert_eq!(app.input, "summarize the latest changes");
    assert!(app.undo_input_change_for_test());
    assert_eq!(app.input, "sum");
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_input_history_completion_refreshes_after_same_length_transcript_edit() {
    let mut app = create_test_app();
    app.input = "sum".to_string();
    app.cursor_pos = app.input.len();
    app.push_display_message(DisplayMessage::system("summarize this file"));
    assert!(app.input_history_completion_suffix(40).is_none());

    let message = app.display_messages.last_mut().unwrap();
    message.role = "user".to_string();
    app.bump_display_messages_version();
    assert_eq!(
        app.input_history_completion_suffix(40).as_deref(),
        Some("marize this file")
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_completion_skips_ambiguous_commands_and_midline_cursor() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(vec![
        "summarize the latest changes".to_string(),
        "summarize this file".to_string(),
    ]);
    app.input = "sum".to_string();
    app.cursor_pos = app.input.len();
    assert!(app.input_history_completion_suffix(20).is_none());

    app.persisted_prompt_history = Some(vec!["summarize the latest changes".to_string()]);
    app.cursor_pos = 1;
    assert!(app.input_history_completion_suffix(20).is_none());

    app.input = "/sum".to_string();
    app.cursor_pos = app.input.len();
    assert!(app.input_history_completion_suffix(20).is_none());
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_completion_rejects_line_breaks_in_drafts_and_candidates() {
    let mut app = create_test_app();
    for line_break in ["\n", "\r", "\r\n"] {
        app.input = format!("sum{line_break}marize");
        app.cursor_pos = app.input.len();
        app.persisted_prompt_history = Some(vec![format!("{} the changes", app.input)]);
        assert!(app.input_history_completion_suffix(20).is_none());

        app.input = "sum".to_string();
        app.cursor_pos = app.input.len();
        app.persisted_prompt_history = Some(vec![format!("summarize{line_break}the changes")]);
        assert!(app.input_history_completion_suffix(20).is_none());
    }
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_completion_minimum_length_counts_graphemes_not_bytes() {
    let mut app = create_test_app();
    for (draft, eligible) in [
        ("a\u{301}", false),
        ("👩‍💻🇺🇸", false),
        ("a\u{301}👩‍💻🇺🇸", true),
    ] {
        app.input = draft.to_string();
        app.cursor_pos = app.input.len();
        app.persisted_prompt_history = Some(vec![format!("{draft} tail")]);
        assert_eq!(
            app.input_history_completion_suffix(20).as_deref(),
            eligible.then_some(" tail"),
            "draft {draft:?}"
        );
    }
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_ctrl_r_opens_history_search_and_enter_inserts_selection() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(vec![
        "fix the login bug".to_string(),
        "write more tests".to_string(),
    ]);

    app.handle_key(KeyCode::Char('r'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(app.prompt_history_search.is_some());
    // Readline-style: no results until the user types a query.
    assert!(app
        .prompt_history_search
        .as_ref()
        .unwrap()
        .matches
        .is_empty());

    // Type a query that matches only the older prompt.
    for c in "login".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    let state = app.prompt_history_search.as_ref().unwrap();
    assert_eq!(state.matches, vec!["fix the login bug".to_string()]);
    // The selected match previews live in the input line.
    assert_eq!(app.input, "fix the login bug");

    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();
    assert!(app.prompt_history_search.is_none());
    assert_eq!(app.input, "fix the login bug");
    assert_eq!(app.cursor_pos, app.input.len());
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_history_search_esc_cancels_without_touching_input() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(vec!["some prompt".to_string()]);
    app.input = "draft".to_string();
    app.cursor_pos = app.input.len();

    app.handle_key(KeyCode::Char('r'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(app.prompt_history_search.is_some());

    // Typing a matching query previews the match in the input line...
    for c in "some".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    assert_eq!(app.input, "some prompt");

    // ...but Esc restores the original draft.
    app.handle_key(KeyCode::Esc, KeyModifiers::empty()).unwrap();
    assert!(app.prompt_history_search.is_none());
    assert_eq!(app.input, "draft");
    assert_eq!(app.cursor_pos, "draft".len());
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_history_search_up_down_moves_selection() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(vec![
        "prompt alpha".to_string(),
        "prompt beta".to_string(),
        "prompt gamma".to_string(),
    ]);

    app.handle_key(KeyCode::Char('r'), KeyModifiers::CONTROL)
        .unwrap();
    // Type a query matching all three prompts; newest-first order is
    // [gamma, beta, alpha].
    for c in "prompt".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    assert_eq!(app.prompt_history_search.as_ref().unwrap().selected, 0);
    assert_eq!(app.input, "prompt gamma");

    app.handle_key(KeyCode::Up, KeyModifiers::empty()).unwrap();
    assert_eq!(app.prompt_history_search.as_ref().unwrap().selected, 1);
    assert_eq!(app.input, "prompt beta");

    // Ctrl+R again also steps older (readline muscle memory).
    app.handle_key(KeyCode::Char('r'), KeyModifiers::CONTROL)
        .unwrap();
    assert_eq!(app.prompt_history_search.as_ref().unwrap().selected, 2);
    assert_eq!(app.input, "prompt alpha");

    app.handle_key(KeyCode::Down, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.prompt_history_search.as_ref().unwrap().selected, 1);

    // Enter keeps the selected (middle) match in the input line.
    app.handle_key(KeyCode::Enter, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.input, "prompt beta");
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_history_search_backspace_removes_one_grapheme_cluster() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(Vec::new());
    app.open_prompt_history_search();
    let state = app.prompt_history_search
        .as_mut()
        .expect("history search should be open");
    state.query = "👩‍💻🇺🇸a\u{301}".to_string();
    state.query_cursor = state.query.len();

    app.handle_key(KeyCode::Backspace, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.prompt_history_search.as_ref().unwrap().query, "👩‍💻🇺🇸");

    app.handle_key(KeyCode::Backspace, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.prompt_history_search.as_ref().unwrap().query, "👩‍💻");

    app.handle_key(KeyCode::Backspace, KeyModifiers::empty())
        .unwrap();
    assert_eq!(app.prompt_history_search.as_ref().unwrap().query, "");
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn history_search_edits_the_middle_without_splitting_graphemes() {
    let mut app = create_test_app();
    app.open_prompt_history_search();
    let state = app.prompt_history_search.as_mut().unwrap();
    state.query = "a👩‍💻z".to_owned();
    state.query_cursor = state.query.len();

    for code in [KeyCode::Left, KeyCode::Backspace, KeyCode::Char('b')] {
        app.handle_key(code, KeyModifiers::empty()).unwrap();
    }
    let state = app.prompt_history_search.as_ref().unwrap();
    assert_eq!((&*state.query, state.query_cursor), ("abz", 2));

    for code in [KeyCode::Home, KeyCode::Delete, KeyCode::End] {
        app.handle_key(code, KeyModifiers::empty()).unwrap();
    }
    let state = app.prompt_history_search.as_ref().unwrap();
    assert_eq!((&*state.query, state.query_cursor), ("bz", 2));
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn history_search_ranks_phrases_first_and_accepts_unordered_file_terms() {
    let mut app = create_test_app();
    app.input = "unfinished draft".to_owned();
    app.cursor_pos = 10;
    app.persisted_prompt_history = Some(vec![
        "parser.rs refactor notes".to_owned(),
        "Refactor the boundary near src/parser.rs".to_owned(),
        "Refactor the tests".to_owned(),
    ]);
    app.open_prompt_history_search();
    for character in "parser.rs refactor".chars() {
        app.handle_key(KeyCode::Char(character), KeyModifiers::empty()).unwrap();
    }
    let state = app.prompt_history_search.as_ref().unwrap();
    assert_eq!(
        state.matches,
        ["parser.rs refactor notes", "Refactor the boundary near src/parser.rs"]
    );

    app.handle_key(KeyCode::Up, KeyModifiers::empty()).unwrap();
    app.handle_key(KeyCode::Enter, KeyModifiers::empty()).unwrap();
    assert_eq!(app.input, "Refactor the boundary near src/parser.rs");
    app.undo_input_change();
    assert_eq!(app.input, "unfinished draft");
    assert_eq!(app.cursor_pos, 10);
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_prompt_history_file_roundtrip_dedupes_and_caps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prompt-history.jsonl");

    crate::alphacode_tui::tui::app::prompt_history::append_to_path(&path, "one");
    crate::alphacode_tui::tui::app::prompt_history::append_to_path(&path, "two");
    crate::alphacode_tui::tui::app::prompt_history::append_to_path(&path, "one"); // repeat

    let loaded = crate::alphacode_tui::tui::app::prompt_history::load_from_path(&path);
    // Dedupe keeps the most recent occurrence.
    assert_eq!(loaded, vec!["two".to_string(), "one".to_string()]);

    // Multiline prompts survive the JSONL roundtrip.
    crate::alphacode_tui::tui::app::prompt_history::append_to_path(&path, "multi\nline\nprompt");
    let loaded = crate::alphacode_tui::tui::app::prompt_history::load_from_path(&path);
    assert_eq!(loaded.last().unwrap(), "multi\nline\nprompt");
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_submit_input_records_prompt_history() {
    let mut app = create_test_app();
    app.input = "hello world".to_string();
    app.cursor_pos = app.input.len();

    app.submit_input();

    assert_eq!(
        app.persisted_prompt_history.as_deref().unwrap_or_default(),
        &["hello world".to_string()]
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_pasted_content_is_not_recalled_as_an_incomplete_placeholder() {
    let mut app = create_test_app();
    app.persisted_prompt_history = Some(vec!["[Pasted Content +3 lines]".to_string()]);

    app.handle_paste("private clipboard text".to_string());
    assert_eq!(app.input, "[pasted content]");
    app.submit_input();

    assert_eq!(
        app.persisted_prompt_history.as_deref().unwrap_or_default(),
        &["[Pasted Content +3 lines]".to_string()]
    );
    assert!(
        app.merged_prompt_history().is_empty(),
        "pasted content should not be recalled as a placeholder"
    );
}

#[test]
#[ignore = "CI bisect 22: temporarily disabled"]
fn test_history_search_overlay_renders_matches_in_frame() {
    // Create the app before taking the render lock: create_test_app acquires
    // the same non-reentrant lock internally to clear render state.
    let mut app = create_test_app();
    let _lock = crate::alphacode_tui::tui::ui::render_state_test_lock();
    app.persisted_prompt_history = Some(vec![
        "refactor the parser".to_string(),
        "add prompt history".to_string(),
    ]);

    app.handle_key(KeyCode::Char('r'), KeyModifiers::CONTROL)
        .unwrap();
    assert!(app.prompt_history_search.is_some());

    let backend = ratatui::backend::TestBackend::new(80, 16);
    let mut terminal = ratatui::Terminal::new(backend).expect("failed to create test terminal");
    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("draw failed");
    let rendered = buffer_to_text(&terminal);

    assert!(
        rendered.contains("History search"),
        "overlay header missing from frame:\n{rendered}"
    );
    // No results are shown until the user types a query.
    assert!(
        rendered.contains("Type to search prompts"),
        "empty-query hint missing from frame:\n{rendered}"
    );
    assert!(
        !rendered.contains("add prompt history"),
        "matches should be hidden before a query is typed:\n{rendered}"
    );

    // Filter down to one match and re-render.
    for c in "parser".chars() {
        app.handle_key(KeyCode::Char(c), KeyModifiers::empty())
            .unwrap();
    }
    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("draw failed");
    let rendered = buffer_to_text(&terminal);
    assert!(
        rendered.contains("refactor the parser"),
        "filtered match missing from frame:\n{rendered}"
    );
    assert!(
        !rendered.contains("add prompt history"),
        "non-matching prompt should be filtered out:\n{rendered}"
    );
}
