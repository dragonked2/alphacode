use super::clipboard::read_clipboard_for_paste_with;
use super::history_navigation::shifted_printable_fallback;
use super::paste::{dropped_image_files, dropped_image_paths_with};
use super::{
    ClipboardPasteContent, ClipboardPasteKind, is_clipboard_paste_shortcut, parse_dropped_paths,
    preferred_wayland_text_type, text_input_for_key,
};
use crate::alphacode_tui::tui::TuiState as _;
use crossterm::event::{KeyCode, KeyModifiers};

#[test]
fn dropped_paths_accept_quotes_shell_escapes_and_file_urls() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first image.png");
    let second = dir.path().join("second.jpg");
    std::fs::write(&first, b"png").unwrap();
    std::fs::write(&second, b"jpeg").unwrap();

    let quoted = parse_dropped_paths(&format!("'{}'", first.display())).unwrap();
    assert_eq!(quoted, vec![first.clone()]);
    let escaped = parse_dropped_paths(&first.display().to_string().replace(' ', "\\ ")).unwrap();
    assert_eq!(escaped, vec![first.clone()]);
    let url = url::Url::from_file_path(&second).unwrap();
    assert_eq!(parse_dropped_paths(url.as_str()).unwrap(), vec![second]);
}

#[test]
fn dropped_images_load_all_supported_files_and_reject_mixed_text() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    let jpeg = dir.path().join("b.jpeg");
    std::fs::write(&png, b"png bytes").unwrap();
    std::fs::write(&jpeg, b"jpeg bytes").unwrap();

    let images = dropped_image_files(&format!("'{}' '{}'", png.display(), jpeg.display())).unwrap();
    assert_eq!(images[0], ("image/png".to_string(), b"png bytes".to_vec()));
    assert_eq!(
        images[1],
        ("image/jpeg".to_string(), b"jpeg bytes".to_vec())
    );
    assert!(dropped_image_files("ordinary pasted text").is_none());
}

#[test]
fn regression_plain_typing_never_probes_the_filesystem() {
    for text in [
        "hello",
        "please inspect this code",
        "[pasted content] explain it",
        "[image 1] describe it",
        "/model",
        "https://example.test/photo.png",
    ] {
        let mut probes = 0;
        for end in text.char_indices().map(|(offset, c)| offset + c.len_utf8()) {
            assert!(
                dropped_image_paths_with(&text[..end], |_| {
                    probes += 1;
                    false
                })
                .is_none()
            );
        }
        assert_eq!(probes, 0, "ordinary draft {text:?} touched disk");
    }
}

#[test]
#[ignore = "manual before/after input-path timing measurement"]
fn measure_typing_path_probes() {
    let text = "[pasted content] please inspect the implementation and explain the next step";
    let mut probes = 0;
    let start = std::time::Instant::now();
    let rounds = 100;
    for _ in 0..rounds {
        for end in 1..=text.len() {
            let _ = dropped_image_paths_with(&text[..end], |path| {
                probes += 1;
                path.is_file()
            });
        }
    }
    eprintln!(
        "TYPING_PATH keys={} filesystem_probes={probes} elapsed_ms={:.3}",
        rounds * text.len(),
        start.elapsed().as_secs_f64() * 1000.0
    );
}

#[test]
fn smart_paste_prefers_normal_text_when_clipboard_has_text() {
    let content = read_clipboard_for_paste_with(
        &ClipboardPasteKind::Smart,
        || Some("plain text".to_string()),
        || Some(("image/png".to_string(), "base64".to_string())),
        |_| None,
    );

    match content {
        ClipboardPasteContent::Text(text) => assert_eq!(text, "plain text"),
        other => panic!("expected text paste, got {other:?}"),
    }
}

#[test]
fn smart_paste_uses_image_only_when_no_text_is_available() {
    let content = read_clipboard_for_paste_with(
        &ClipboardPasteKind::Smart,
        || None,
        || Some(("image/png".to_string(), "base64".to_string())),
        |_| None,
    );

    match content {
        ClipboardPasteContent::Image {
            media_type,
            base64_data,
        } => {
            assert_eq!(media_type, "image/png");
            assert_eq!(base64_data, "base64");
        }
        other => panic!("expected image paste, got {other:?}"),
    }
}

#[test]
fn smart_paste_empty_clipboard_stays_empty_not_dictation() {
    let content =
        read_clipboard_for_paste_with(&ClipboardPasteKind::Smart, || None, || None, |_| None);

    assert!(
        matches!(content, ClipboardPasteContent::Empty),
        "expected empty paste, got {content:?}"
    );
}

#[test]
fn smart_paste_uses_image_when_text_target_is_blank() {
    // Image-only clipboards can advertise an empty text target; the image
    // must still be pasted instead of producing a silent empty text paste.
    let content = read_clipboard_for_paste_with(
        &ClipboardPasteKind::Smart,
        || Some("   ".to_string()),
        || Some(("image/png".to_string(), "base64".to_string())),
        |_| None,
    );

    match content {
        ClipboardPasteContent::Image {
            media_type,
            base64_data,
        } => {
            assert_eq!(media_type, "image/png");
            assert_eq!(base64_data, "base64");
        }
        other => panic!("expected image paste, got {other:?}"),
    }
}

#[test]
fn paste_shortcut_accepts_control_alt_command_and_meta_v() {
    for modifiers in [
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SUPER,
        KeyModifiers::META,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
        KeyModifiers::SUPER | KeyModifiers::SHIFT,
    ] {
        assert!(
            is_clipboard_paste_shortcut(KeyCode::Char('v'), modifiers),
            "{modifiers:?}+v should paste clipboard contents"
        );
        assert!(
            is_clipboard_paste_shortcut(KeyCode::Char('V'), modifiers),
            "{modifiers:?}+V should paste clipboard contents"
        );
    }

    assert!(!is_clipboard_paste_shortcut(
        KeyCode::Char('v'),
        KeyModifiers::empty()
    ));
}

#[test]
fn escape_closes_inline_view_without_clearing_the_draft() {
    let mut app = super::super::tests::tests::create_test_app();
    crate::alphacode_tui::tui::ui_error_toast::clear();
    app.input = "draft worth keeping".to_string();
    app.cursor_pos = app.input.len();
    app.inline_view_state = Some(crate::alphacode_tui::tui::InlineViewState {
        title: "Help".to_string(),
        status: None,
        lines: vec!["body".to_string()],
    });

    assert!(super::handle_basic_key(&mut app, KeyCode::Esc));
    assert!(app.inline_view_state.is_none(), "Esc should close the view");
    assert_eq!(
        app.input, "draft worth keeping",
        "Esc closing a view must not eat the draft underneath it"
    );

    // A second Esc, with no layer left open, keeps the long-standing
    // clear-the-draft behavior.
    assert!(super::handle_basic_key(&mut app, KeyCode::Esc));
    assert_eq!(app.input, "");
}

#[test]
fn folded_paste_registers_payload_at_the_placeholder() {
    let payload = "a longer structured paste\nwith a second line".to_string();

    // Paste at the end of a draft.
    let mut app = super::super::tests::tests::create_test_app();
    app.input = "see: ".to_string();
    app.cursor_pos = app.input.len();
    super::handle_text_paste(&mut app, payload.clone());
    assert!(app.input.contains(super::PASTE_PLACEHOLDER));
    assert_eq!(
        app.pasted_contents.expand(&app.input),
        format!("see: {payload}"),
        "the payload must expand back at the placeholder position"
    );

    // Paste in the middle of a draft: the payload belongs to the
    // placeholder at the caret, not to the end of the input.
    let mut app = super::super::tests::tests::create_test_app();
    app.input = "ab".to_string();
    app.cursor_pos = 1;
    super::handle_text_paste(&mut app, payload.clone());
    assert_eq!(
        app.pasted_contents.expand(&app.input),
        format!("a{payload}b"),
        "a mid-draft paste must expand at the caret"
    );
}

#[test]
fn oversized_expanded_paste_is_rejected_without_consuming_the_draft() {
    let mut app = super::super::tests::tests::create_test_app();
    let payload = "x".repeat(super::MAX_SUBMITTED_TEXT_BYTES + 1);
    app.input = format!("prefix {} suffix", super::PASTE_PLACEHOLDER);
    app.cursor_pos = app.input.len();
    app.pasted_contents.insert(7, payload.clone());
    let original_input = app.input.clone();

    assert!(super::reject_oversized_input(&mut app));
    assert_eq!(app.input, original_input);
    assert_eq!(
        app.pasted_contents.expand(&app.input),
        format!("prefix {payload} suffix")
    );
    assert!(app.status_notice().is_some());
}

#[test]
fn key_event_with_plain_character_still_inserts_text() {
    // Exercises the error-surfacing wrapper in `handle_key_event`: the
    // happy path must keep inserting text exactly as before.
    let mut app = super::super::tests::tests::create_test_app();
    app.handle_key_event(crossterm::event::KeyEvent::new(
        KeyCode::Char('x'),
        KeyModifiers::NONE,
    ));
    assert_eq!(app.input, "x");
}

#[test]
fn wayland_text_type_prefers_utf8_plain_text() {
    let types = "text/plain\ntext/plain;charset=utf-8\nTEXT\nSTRING\nUTF8_STRING\n";

    assert_eq!(
        preferred_wayland_text_type(types),
        Some("text/plain;charset=utf-8")
    );
}

#[test]
fn shifted_printable_fallback_uppercases_ascii_letters() {
    assert_eq!(shifted_printable_fallback('a', KeyModifiers::SHIFT), 'A');
    assert_eq!(shifted_printable_fallback('z', KeyModifiers::SHIFT), 'Z');
}

#[test]
fn shifted_printable_fallback_preserves_terminal_translated_symbols() {
    assert_eq!(shifted_printable_fallback('/', KeyModifiers::SHIFT), '/');
    assert_eq!(shifted_printable_fallback('?', KeyModifiers::SHIFT), '?');
    assert_eq!(shifted_printable_fallback('(', KeyModifiers::SHIFT), '(');
    assert_eq!(shifted_printable_fallback('&', KeyModifiers::SHIFT), '&');
}

#[test]
fn shifted_printable_fallback_does_not_synthesize_us_symbol_layout() {
    assert_eq!(shifted_printable_fallback('7', KeyModifiers::SHIFT), '7');
    assert_eq!(shifted_printable_fallback('8', KeyModifiers::SHIFT), '8');
    assert_eq!(shifted_printable_fallback('=', KeyModifiers::SHIFT), '=');
}

#[test]
fn text_input_for_shifted_symbols_preserves_layout_translated_char() {
    for c in ['/', '?', '(', ')', '&', '=', '"'] {
        assert_eq!(
            text_input_for_key(KeyCode::Char(c), KeyModifiers::SHIFT),
            Some(c.to_string()),
            "shifted {c:?} should be treated as terminal/layout-translated text"
        );
    }
}

#[test]
fn text_input_for_altgr_symbols_preserves_layout_translated_char() {
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;

    for c in ['@', '{', '}', '\\', '€', 'ą'] {
        assert_eq!(
            text_input_for_key(KeyCode::Char(c), altgr),
            Some(c.to_string()),
            "AltGr-style {c:?} should be treated as terminal/layout-translated text"
        );
    }
}

#[test]
fn text_input_for_control_shortcut_letters_stays_non_text() {
    assert_eq!(
        text_input_for_key(
            KeyCode::Char('q'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        ),
        None
    );
    assert_eq!(
        text_input_for_key(KeyCode::Char('@'), KeyModifiers::CONTROL),
        None
    );
}
