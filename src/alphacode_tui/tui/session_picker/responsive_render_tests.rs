use super::*;
use ratatui::{Terminal, backend::TestBackend};

#[test]
fn fitted_preview_stops_scroll_momentum() {
    let mut picker = SessionPicker::loading();
    picker.preview_cache = Some(PreviewRenderCache {
        key: PreviewCacheKey {
            content_hash: 0,
            inner_width: 40,
            inner_height: 10,
            centered: false,
            diff_mode: crate::config::config().display.diff_mode,
            search_query: String::new(),
            palette: crate::alphacode_tui_style::palette::palette(),
        },
        wrapped_lines: vec![Line::from("short preview")],
        show_scrollbar: false,
        first_match_line: None,
    });
    assert!(!picker.scroll_preview_down(3));
    assert_eq!(picker.scroll_offset, 0);
    picker.preview_max_scroll = 8;
    assert!(picker.scroll_preview_down(20));
    assert_eq!(picker.scroll_offset, 8);
    assert!(!picker.scroll_preview_down(3));
}

fn draw(picker: &mut SessionPicker, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| picker.render(frame)).expect("render");
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect()
}

#[test]
fn live_claude_footer_keeps_selection_and_alternate_resume_hints() {
    let mut picker = sample_sessions();
    let session_id = {
        let session = &mut picker.all_sessions[0];
        session.source = SessionSource::ClaudeCode;
        session.resume_target = ResumeTarget::ClaudeCodeSession {
            session_id: session.id.clone(),
            session_path: String::new(),
        };
        session.id.clone()
    };
    picker.live_presence.insert(
        session_id.clone(),
        crate::session::SessionPresence {
            session_id,
            pid: 1,
            streaming: true,
            streaming_since: None,
            internal: false,
        },
    );
    picker.rebuild_items();
    let rows = draw(&mut picker, 220, 18);
    let footer = rows.last().expect("picker footer");
    assert!(footer.contains("Enter resume here"), "{footer}");
    assert!(footer.contains("Tab preview"), "{footer}");
    assert!(footer.contains("T take over"), "{footer}");
    assert!(footer.contains("/ search"), "{footer}");
    let narrow_rows = draw(&mut picker, 160, 18);
    let narrow_footer = narrow_rows.last().expect("narrow picker footer");
    assert!(
        narrow_footer.contains("Enter resume here"),
        "{narrow_footer}"
    );
}

#[test]
fn picker_footer_advertises_rename_and_delete_keys() {
    let mut picker = sample_sessions();
    let rows = draw(&mut picker, 220, 18);
    let footer = rows.last().expect("picker footer");
    assert!(footer.contains("F2 rename"), "{footer}");
    assert!(footer.contains("x delete"), "{footer}");
}

pub(super) fn sample_sessions_for_manage_tests() -> SessionPicker {
    sample_sessions()
}

fn sample_sessions() -> SessionPicker {
    let mut picker = SessionPicker::loading();
    picker.loading_message = None;
    let now = chrono::Utc::now();
    picker.all_sessions = (0..8)
        .map(|index| {
            let id = format!("session-{index}");
            let time = now - chrono::Duration::minutes(index + 1);
            SessionInfo {
                id: id.clone(),
                parent_id: None,
                short_name: id.clone(),
                icon: "◆".into(),
                title: format!("Session {index} 確認👩‍💻 with a long title"),
                message_count: 2,
                user_message_count: 1,
                assistant_message_count: 1,
                created_at: time,
                last_message_time: time,
                last_active_at: None,
                working_dir: None,
                model: None,
                provider_key: None,
                is_canary: false,
                is_debug: false,
                saved: false,
                save_label: None,
                status: SessionStatus::Closed,
                needs_catchup: false,
                estimated_tokens: 123,
                first_user_prompt: Some(format!("Prompt {index}")),
                messages_preview: vec![PreviewMessage {
                    role: "user".into(),
                    content: format!("Prompt {index}"),
                    tool_calls: vec![],
                    tool_data: None,
                    timestamp: Some(time),
                }],
                search_index: String::new(),
                server_name: None,
                server_icon: None,
                source: SessionSource::Alphacode,
                resume_target: ResumeTarget::AlphacodeSession { session_id: id },
                external_path: None,
            }
        })
        .collect();
    picker.rebuild_items();
    picker
}

#[test]
fn transcript_search_match_appears_when_lazy_preview_loads() {
    let mut picker = sample_sessions();
    picker.search_query = "rare transcript phrase".into();
    picker.rebuild_items();
    assert_eq!(picker.visible_session_count(), 0);

    let target = picker.all_sessions[0].id.clone();
    let time = chrono::Utc::now();
    picker.apply_session_preview(
        &target,
        vec![PreviewMessage {
            role: "user".into(),
            content: "A rare transcript phrase from earlier work".into(),
            tool_calls: vec![],
            tool_data: None,
            timestamp: Some(time),
        }],
    );
    picker.refresh_loaded_preview_search(&target);

    assert_eq!(picker.visible_session_count(), 1);
    assert_eq!(
        picker.selected_session().map(|session| session.id.as_str()),
        Some(target.as_str())
    );
}

#[test]
fn successful_empty_preview_is_not_loaded_repeatedly() {
    let mut picker = sample_sessions();
    let selected = picker
        .selected_session()
        .expect("selected session")
        .id
        .clone();
    let selected_index = picker
        .all_sessions
        .iter()
        .position(|session| session.id == selected)
        .expect("selected session index");
    picker.all_sessions[selected_index].messages_preview.clear();

    picker.apply_session_preview(&selected, Vec::new());
    picker.ensure_selected_preview_loading();

    assert!(picker.preview_loaded_sessions.contains(&selected));
    assert!(picker.pending_preview_load.is_none());
}

#[test]
fn session_navigation_does_not_orphan_an_in_flight_preview_loader() {
    let mut picker = sample_sessions();
    let first = picker.all_sessions[0].id.clone();
    let second = picker.all_sessions[1].id.clone();
    let second_index = picker
        .find_item_index_for_session_id(&second)
        .expect("second session index");
    picker.list_state.select(Some(second_index));
    let all_sessions_index = picker
        .all_sessions
        .iter()
        .position(|session| session.id == second)
        .expect("second session data");
    picker.all_sessions[all_sessions_index]
        .messages_preview
        .clear();
    let (_sender, receiver) = std::sync::mpsc::channel();
    picker.pending_preview_load = Some(PendingSessionPreviewLoad {
        session_id: first.clone(),
        receiver,
    });

    picker.ensure_selected_preview_loading();

    assert_eq!(
        picker
            .pending_preview_load
            .as_ref()
            .map(|pending| pending.session_id.as_str()),
        Some(first.as_str())
    );
}

#[test]
fn preview_reuses_wrapped_history_and_invalidates_when_content_changes() {
    let mut picker = sample_sessions();
    picker.all_sessions[0].messages_preview[0].content = "history line\n".repeat(100);
    draw(&mut picker, 140, 32);
    let cache = picker.preview_cache.as_ref().expect("preview cache");
    let wrapped = cache.wrapped_lines.as_ptr();
    let original_hash = cache.key.content_hash;
    picker.scroll_preview_up(3);
    draw(&mut picker, 140, 32);
    let refreshed = picker.preview_cache.as_ref().unwrap();
    // The relative-age header may legitimately cross its 15-second time
    // bucket while this runs. Otherwise scrolling must reuse wrapped history.
    if refreshed.key.content_hash == original_hash {
        assert_eq!(refreshed.wrapped_lines.as_ptr(), wrapped);
    }
    picker.all_sessions[0].messages_preview[0].content = "changed line\n".repeat(100);
    draw(&mut picker, 140, 32);
    assert_ne!(
        picker.preview_cache.as_ref().unwrap().key.content_hash,
        original_hash
    );
}

#[test]
fn session_list_brings_more_titles_into_view_and_expands_only_the_selection() {
    let mut picker = sample_sessions();
    let rows = draw(&mut picker, 42, 14);
    assert!(rows[0].contains("› Sessions · 8"), "{rows:?}");
    for index in 0..8 {
        let title = format!("Session {index}");
        let row = rows.iter().find(|row| row.contains(&title)).expect(&title);
        assert!(row.contains("closed"), "{row}");
    }
    assert!(rows.iter().any(|row| row.contains("Prompt 0")));
    assert!(!rows.iter().any(|row| row.contains("Prompt 1")));
    assert!(rows.last().unwrap().contains("Tab preview"));

    picker.handle_focus_navigation_key(KeyCode::Down, KeyModifiers::NONE);
    let rows = draw(&mut picker, 42, 14);
    assert!(
        rows.iter()
            .any(|row| row.contains('›') && row.contains("Session 1"))
    );
    assert!(rows.iter().any(|row| row.contains("Prompt 1")));
    assert!(!rows.iter().any(|row| row.contains("Prompt 0")));
}

#[test]
fn narrow_session_list_keeps_status_and_the_preview_shortcut_visible() {
    let mut picker = sample_sessions();
    let rows = draw(&mut picker, 32, 7);
    assert!(
        rows.iter()
            .any(|row| row.contains("Session 0") && row.contains("closed"))
    );
    assert!(rows.last().unwrap().contains("Tab preview"), "{rows:?}");
    picker.handle_focus_navigation_key(KeyCode::Tab, KeyModifiers::NONE);
    let rows = draw(&mut picker, 32, 7);
    assert!(rows[0].contains("› Preview"));
    assert!(rows.last().unwrap().contains("Tab sessions"), "{rows:?}");
}

#[test]
fn narrow_picker_keeps_both_panes_reachable() {
    let mut picker = SessionPicker::loading();
    draw(&mut picker, 48, 16);
    assert_eq!(picker.last_list_area, Some(Rect::new(0, 0, 48, 16)));
    assert_eq!(picker.last_preview_area, None);
    picker.handle_focus_navigation_key(KeyCode::Tab, KeyModifiers::NONE);
    let rows = draw(&mut picker, 48, 16);
    assert_eq!(picker.last_list_area, None);
    assert_eq!(picker.last_preview_area, Some(Rect::new(0, 0, 48, 16)));
    assert!(rows.iter().any(|row| row.contains("Tab sessions")));
    draw(&mut picker, 100, 24);
    assert!(picker.last_list_area.is_some());
    assert!(picker.last_preview_area.is_some());
}

#[test]
fn onboarding_with_sessions_survives_small_terminal_heights() {
    let mut picker = SessionPicker::loading();
    picker.onboarding_banner = Some(vec![Line::from("Welcome")]);
    picker.visible_sessions.push(SessionRef::Flat(0));
    for height in 1..16 {
        draw(&mut picker, 40, height);
    }
}

#[test]
fn empty_search_has_actionable_feedback() {
    let mut picker = SessionPicker::loading();
    picker.loading_message = None;
    picker.filter_mode = SessionFilterMode::Active;
    picker.search_active = true;
    picker.search_query = "missing".to_string();
    let rows = draw(&mut picker, 32, 15);
    assert!(rows.iter().any(|row| row.contains("No matching sessions")));
    assert!(
        rows.iter()
            .any(|row| row.contains("Try a different search"))
    );
    assert!(rows.last().unwrap().contains("Esc clear"));
    assert!(!rows.iter().any(|row| row.contains("Esc close")));
}

#[test]
fn whitespace_search_uses_the_unfiltered_active_empty_state() {
    let mut picker = SessionPicker::loading();
    picker.loading_message = None;
    picker.filter_mode = SessionFilterMode::Active;
    picker.search_active = true;
    picker.search_query = "   ".to_string();
    let rows = draw(&mut picker, 40, 15);
    assert!(
        rows.iter()
            .any(|row| row.contains("No other active sessions"))
    );
    assert!(!rows.iter().any(|row| row.contains("No matching sessions")));
    assert!(rows[0].contains("Esc exit"));
    assert!(!rows[0].contains("Esc clear"));
}

#[test]
fn empty_active_search_hint_does_not_claim_escape_closes_the_picker() {
    let mut picker = SessionPicker::loading();
    picker.loading_message = None;
    picker.filter_mode = SessionFilterMode::Active;
    picker.search_active = true;
    let rows = draw(&mut picker, 40, 15);
    assert!(rows.iter().any(|row| row.contains("Esc exit search")));
    assert!(rows.last().unwrap().contains("Esc exit search"));
    assert!(rows.iter().any(|row| row.contains("Type to filter")));
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("Press s to show all sessions"))
    );
    assert!(!rows.iter().any(|row| row.contains("Esc to close")));
}

#[test]
fn search_from_narrow_preview_focuses_results_and_keeps_the_query_end_visible() {
    let mut picker = SessionPicker::loading();
    picker.loading_message = None;
    picker.focus = PaneFocus::Preview;
    picker
        .handle_overlay_key(KeyCode::Char('/'), KeyModifiers::NONE)
        .unwrap();
    for character in "長い名前を検索するための照合文字列e\u{301}".chars() {
        picker
            .handle_overlay_key(KeyCode::Char(character), KeyModifiers::NONE)
            .unwrap();
    }
    let rows = draw(&mut picker, 32, 10);
    assert!(rows[0].contains("…"));
    assert!(rows[0].contains("列 e\u{301}▎"), "{rows:?}");
    assert!(rows[0].contains("Esc clear"));
    assert!(rows.iter().any(|row| row.contains("No matching sessions")));
    assert!(picker.last_list_area.is_some());
    assert!(picker.last_preview_area.is_none());
}

#[test]
fn empty_search_can_be_edited_after_enter_and_backspace_removes_a_grapheme() {
    let mut picker = SessionPicker::loading();
    picker.loading_message = None;
    picker.search_active = true;
    picker.search_query = "missinge\u{301}".to_string();
    picker
        .handle_search_key(KeyCode::Backspace, KeyModifiers::NONE)
        .unwrap();
    assert_eq!(picker.search_query, "missing");
    picker
        .handle_search_key(KeyCode::Enter, KeyModifiers::NONE)
        .unwrap();
    assert!(picker.search_active);
    assert_eq!(picker.search_query, "missing");
}

#[test]
fn future_session_timestamp_does_not_show_negative_age() {
    let future = chrono::Utc::now() + chrono::Duration::minutes(5);
    assert_eq!(format_time_ago(future), "0s ago");
}

#[test]
fn search_highlights_expanding_case_folds_and_whole_graphemes() {
    let base = Style::default();
    for (text, query, expected) in [
        ("İstanbul next", "i", "İ"),
        ("e\u{301} xyz", "e", "e\u{301}"),
        ("👩\u{200d}💻 next", "💻", "👩\u{200d}💻"),
        ("ababa next", "aba", "ababa"),
        ("ΟΣ next", "ος", "ΟΣ"),
    ] {
        let spans = SessionPicker::highlight_spans(text, &[query.to_string()], base);
        assert_eq!(
            spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>(),
            text
        );
        let highlighted: String = spans
            .iter()
            .filter(|span| span.style.add_modifier.contains(Modifier::BOLD))
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(highlighted, expected, "query {query:?} in {text:?}");
    }
}

#[test]
fn session_search_narrows_and_expands_with_multiple_unicode_tokens() {
    let mut picker = sample_sessions();
    picker.all_sessions[0].search_index = "deploy api مرحبا".into();
    picker.all_sessions[1].search_index = "api debug".into();
    picker.search_query = " API ".into();
    picker.rebuild_items();
    assert_eq!(picker.visible_sessions.len(), 2);
    picker.search_query = "api مرحبا".into();
    picker.rebuild_items();
    assert_eq!(picker.visible_sessions.len(), 1);
    assert_eq!(picker.selected_session().unwrap().id, "session-0");
    picker.search_query = "api".into();
    picker.rebuild_items();
    assert_eq!(picker.visible_sessions.len(), 2);
    picker.search_query = "مرحبا deploy".into();
    picker.rebuild_items();
    assert_eq!(picker.visible_sessions.len(), 1);
    picker.search_query.clear();
    picker.rebuild_items();
    assert_eq!(picker.visible_sessions.len(), 8);
}
