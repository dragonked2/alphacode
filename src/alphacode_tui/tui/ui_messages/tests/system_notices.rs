//! System notices regression scenarios.
use super::*;

#[test]
fn render_system_message_forces_system_color_on_all_spans() {
    let msg = DisplayMessage::system("**Reload complete** - continuing.");

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);

    assert!(!lines.is_empty(), "expected rendered system message lines");
    for line in lines {
        for span in line.spans {
            assert_eq!(span.style.fg, Some(system_message_color()));
        }
    }
}

#[test]
fn render_cold_cache_warning_is_always_one_width_bounded_line() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    let msg = DisplayMessage::system(
        "🧊 Prompt cache went cold · next turn may resend ~96K tok · /cache extends",
    );

    for centered in [false, true] {
        crate::alphacode_tui::tui::markdown::set_center_code_blocks(centered);
        for width in [80_u16, 50, 30] {
            let lines = render_system_message(&msg, width, crate::config::DiffDisplayMode::Off);
            assert_eq!(
                lines.len(),
                1,
                "cold-cache notice wrapped at width {width} (centered={centered}): {lines:?}"
            );
            let text = extract_line_text(&lines[0]);
            assert!(
                !text.contains('\n'),
                "cold-cache notice contains a newline: {text:?}"
            );
            assert!(
                lines[0].width() <= width as usize,
                "cold-cache notice width {} exceeds {width}: {text:?}",
                lines[0].width()
            );
            assert!(
                text.contains("Prompt cache went cold"),
                "cold-cache identity was truncated away: {text:?}"
            );
            if width < 80 {
                assert!(
                    text.ends_with('…'),
                    "narrow cold-cache notice should end in an ellipsis: {text:?}"
                );
            }
            for span in &lines[0].spans {
                assert_eq!(span.style.fg, Some(system_message_color()));
            }
        }
    }

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
fn render_compact_launch_and_divergence_notices_as_one_line() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    let notices = [
        DisplayMessage::system(
            "Configured Alphacode launch hotkeys (niri):\nSuper+; → alphacode (/home/user/project)\n\nBound system-wide.",
        )
        .with_title("Launch hotkeys"),
        DisplayMessage::system(
            "Update diverged. Press Ctrl+Y to let a alphacode agent merge local and upstream (or run `git pull` / `git rebase` yourself).",
        )
        .with_title("Update"),
    ];

    for centered in [false, true] {
        crate::alphacode_tui::tui::markdown::set_center_code_blocks(centered);
        for msg in &notices {
            for width in [80_u16, 50, 30] {
                let lines = render_system_message(msg, width, crate::config::DiffDisplayMode::Off);
                assert_eq!(
                    lines.len(),
                    1,
                    "compact notice wrapped at width {width} (centered={centered}): {lines:?}"
                );
                let text = extract_line_text(&lines[0]);
                assert!(!text.contains('\n'), "notice contains a newline: {text:?}");
                assert!(
                    lines[0].width() <= width as usize,
                    "notice width {} exceeds {width}: {text:?}",
                    lines[0].width()
                );
                if width < 80 {
                    assert!(
                        text.ends_with('…'),
                        "narrow compact notice should end in an ellipsis: {text:?}"
                    );
                }
            }
        }
    }

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
fn render_system_message_renders_markdown_formatting() {
    let msg = DisplayMessage::system(
        "**bold** and `code` and # heading\n- bullet item\n[link](http://example.com)",
    );

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    // System messages now render markdown: the inline markers are consumed and
    // the underlying text survives. Bold/code markers should no longer appear
    // literally, while the text content and a bullet glyph remain.
    assert!(plain.contains("bold"), "keeps bold text: {plain:?}");
    assert!(
        !plain.contains("**bold**"),
        "strips bold markers: {plain:?}"
    );
    assert!(plain.contains("code"), "keeps code text: {plain:?}");
    assert!(plain.contains("heading"), "keeps heading text: {plain:?}");
    assert!(
        plain.contains("bullet item"),
        "keeps bullet text: {plain:?}"
    );
    // The link text renders without the raw markdown link syntax.
    assert!(plain.contains("link"), "keeps link text: {plain:?}");
    assert!(
        !plain.contains("[link](http://example.com)"),
        "strips raw link syntax: {plain:?}"
    );

    // Color is still forced to the system color over every span.
    for line in &lines {
        for span in &line.spans {
            assert_eq!(span.style.fg, Some(system_message_color()));
        }
    }
}

#[test]
fn render_system_message_preserves_indentation_and_newlines() {
    let msg = DisplayMessage::system("Header line\n  indented detail\n\nNext block");

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let rendered = lines.iter().map(extract_line_text).collect::<Vec<_>>();

    // Centered mode may add uniform left padding; compare relative structure.
    assert_eq!(rendered.len(), 4, "got: {rendered:?}");
    assert!(
        rendered[0].trim_end().ends_with("Header line"),
        "got: {rendered:?}"
    );
    assert!(
        rendered[1].trim_end().ends_with("indented detail"),
        "got: {rendered:?}"
    );
    assert!(
        rendered[2].trim().is_empty(),
        "blank line preserved, got: {rendered:?}"
    );
    assert!(
        rendered[3].trim_end().ends_with("Next block"),
        "got: {rendered:?}"
    );

    // The detail line keeps exactly two more leading spaces than the header.
    assert_eq!(
        leading_spaces(&rendered[1]),
        leading_spaces(&rendered[0]) + 2,
        "indentation should be preserved, got: {rendered:?}"
    );
}

#[test]
fn render_plaintext_lines_hang_indents_wrapped_continuations() {
    // An indented line longer than the wrap width keeps its indent on the wrap.
    let lines = render_plaintext_lines("  alpha beta gamma delta", 12);
    let rendered = lines.iter().map(extract_line_text).collect::<Vec<_>>();

    assert!(rendered.len() >= 2, "expected wrapping, got: {rendered:?}");
    for line in &rendered {
        assert!(
            line.is_empty() || line.starts_with("  "),
            "continuation lines should keep indent, got: {rendered:?}"
        );
        assert!(line.width() <= 12, "line too wide: {line:?}");
    }
}

#[test]
fn render_system_message_centered_mode_left_aligns_with_padding() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);
    let msg = DisplayMessage::system("Reload complete - continuing.");

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);

    assert!(!lines.is_empty(), "expected rendered system message lines");
    for line in &lines {
        assert_eq!(
            line.alignment,
            Some(ratatui::layout::Alignment::Left),
            "centered system lines should be left-aligned with padding"
        );
        assert!(
            line.spans
                .first()
                .is_some_and(|span| span.content.starts_with(' ')),
            "centered system lines should start with padding"
        );
    }
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
fn render_system_message_uses_width_stable_titles_on_kitty() {
    let _guard = system_glyph_env_lock();
    let prev_term_program = std::env::var("TERM_PROGRAM").ok();
    let prev_term = std::env::var("TERM").ok();
    crate::alphacode_core::env::set_var("TERM_PROGRAM", "kitty");
    crate::alphacode_core::env::set_var("TERM", "xterm-kitty");

    let msg = DisplayMessage::system(
        "⚡ Connection lost - retrying (attempt 2, 7s) - connection reset by server",
    )
    .with_title("Connection");

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let plain = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(plain.contains("reconnecting"));
    assert!(!plain.contains("⚡ reconnecting"));

    match prev_term_program {
        Some(value) => crate::alphacode_core::env::set_var("TERM_PROGRAM", value),
        None => crate::alphacode_core::env::remove_var("TERM_PROGRAM"),
    }
    match prev_term {
        Some(value) => crate::alphacode_core::env::set_var("TERM", value),
        None => crate::alphacode_core::env::remove_var("TERM"),
    }
}

#[test]
fn render_system_message_strips_ansi_from_existing_inline_command_preview() {
    let msg = DisplayMessage::system(
        "Shell command · ✓ exit 0 · 12ms\n\n  cargo test\n\n  \u{1b}[32m✓\u{1b}[39m passes \u{1b}[2m12ms\u{1b}[22m",
    );

    let plain = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off)
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        plain.contains("✓ passes 12ms"),
        "rendered preview:\n{plain}"
    );
    assert!(!plain.contains('\u{1b}'));
    assert!(!plain.contains("[32m"));
    assert!(!plain.contains("[2m"));
}

#[test]
fn render_system_message_centered_mode_caps_wrap_width_for_visible_gutters() {
    let saved = crate::alphacode_tui::tui::markdown::center_code_blocks();
    crate::alphacode_tui::tui::markdown::set_center_code_blocks(true);
    let msg = DisplayMessage::system(
        "This is a long centered-mode system notification that should keep visible side gutters instead of stretching nearly edge to edge in a wide terminal.",
    );

    let lines = render_system_message(&msg, 120, crate::config::DiffDisplayMode::Off);
    let rendered: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();

    assert!(
        rendered.iter().all(|line| line.starts_with("          ")),
        "centered system message should retain visible left padding in wide layouts: {rendered:?}"
    );

    crate::alphacode_tui::tui::markdown::set_center_code_blocks(saved);
}

#[test]
fn theme_preview_renders_truecolor_swatches_and_active_marker() {
    let payload = serde_json::json!({
        "active": "nord",
        "rows": [
            {
                "id": "nord",
                "dark": true,
                "description": "Arctic calm blues",
                "swatch": [[46, 52, 64], [59, 66, 82], [136, 192, 208]]
            },
            {
                "id": "paper",
                "dark": false,
                "description": "Warm paper",
                "swatch": [[250, 248, 240], [40, 40, 40], [176, 56, 56]]
            }
        ]
    });
    let msg = DisplayMessage {
        role: "system".to_string(),
        content: payload.to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some(THEME_PREVIEW_TITLE.to_string()),
        tool_data: None,
    };

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);

    let text = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("nord"), "row id should appear: {text}");
    assert!(text.contains("Arctic calm blues"), "description: {text}");
    assert!(text.contains("paper"), "second row: {text}");

    // Active marker: exactly one `●` (nord) and one blank marker (paper).
    assert_eq!(text.matches('●').count(), 1, "one active marker: {text}");

    // The swatch cells carry truecolor foregrounds, not the forced system
    // color: [46,52,64] and [136,192,208] must both appear as fg RGB spans.
    let mut saw_nord_rgb = false;
    let mut saw_accent_rgb = false;
    for line in &lines {
        for span in &line.spans {
            if span.style.fg == Some(Color::Rgb(46, 52, 64)) {
                saw_nord_rgb = true;
            }
            if span.style.fg == Some(Color::Rgb(136, 192, 208)) {
                saw_accent_rgb = true;
            }
        }
    }
    assert!(saw_nord_rgb, "nord fg swatch should render in truecolor");
    assert!(
        saw_accent_rgb,
        "nord accent swatch should render in truecolor"
    );
}

#[test]
fn theme_preview_falls_back_to_plaintext_on_unparseable_payload() {
    let msg = DisplayMessage {
        role: "system".to_string(),
        content: "just some old plain text".to_string(),
        tool_calls: Vec::new(),
        duration_secs: None,
        title: Some(THEME_PREVIEW_TITLE.to_string()),
        tool_data: None,
    };

    let lines = render_system_message(&msg, 80, crate::config::DiffDisplayMode::Off);
    let text = lines
        .iter()
        .map(extract_line_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("just some old plain text"),
        "fallback should show original text: {text}"
    );
    // Fallback lines are forced back to the system color.
    for line in &lines {
        for span in &line.spans {
            assert_eq!(span.style.fg, Some(system_message_color()));
        }
    }
}

#[test]
fn completed_model_refresh_uses_one_row_on_a_narrow_terminal() {
    let msg = DisplayMessage {
        role: "background_task".into(),
        content: crate::message::format_model_refresh_progress_markdown(
            "Model list refresh complete",
            Some(100),
        ),
        tool_calls: vec![],
        duration_secs: None,
        title: None,
        tool_data: None,
    };
    let rows = render_background_task_message(&msg, 36, crate::config::DiffDisplayMode::Off);
    assert_eq!(rows.len(), 1);
    assert_eq!(extract_line_text(&rows[0]), "Model list refreshed");
}
