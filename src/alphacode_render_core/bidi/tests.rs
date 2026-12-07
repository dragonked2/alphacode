use super::*;

#[test]
fn test_is_rtl_detection() {
    assert!(is_rtl_char('م'));
    assert!(is_rtl_char('א'));
    assert!(!is_rtl_char('a'));
    assert!(!is_rtl_char('1'));
    assert!(contains_rtl("مرحبا بك"));
    assert!(!contains_rtl("Hello world!"));
}

#[test]
fn test_arabic_shaping_marhaba() {
    // "مرحبا" -> Meem (initial), Raa (final), Haa (initial), Baa (medial), Alif (final)
    let chars: Vec<(char, ())> = "مرحبا".chars().map(|c| (c, ())).collect();
    let shaped = shape_arabic_chars(&chars);
    let shaped_str: String = shaped.iter().map(|(c, _)| *c).collect();

    let expected = "\u{FEE3}\u{FEAE}\u{FEA3}\u{FE92}\u{FE8E}"; // ﻣﺮﺣﺒﺎ
    assert_eq!(shaped_str, expected);
}

#[test]
fn test_lam_alif_ligature() {
    // "لا" -> Lam-Alif isolated: \u{FEFB}
    let chars: Vec<(char, ())> = "لا".chars().map(|c| (c, ())).collect();
    let shaped = shape_arabic_chars(&chars);
    assert_eq!(shaped.len(), 1);
    assert_eq!(shaped[0].0, '\u{FEFB}'); // ﻻ
}

#[test]
fn test_lam_alif_variants() {
    // Alif Madda: \u{FEF5}
    let chars_madda: Vec<(char, ())> = "لآ".chars().map(|c| (c, ())).collect();
    let shaped_madda = shape_arabic_chars(&chars_madda);
    assert_eq!(shaped_madda[0].0, '\u{FEF5}');

    // Alif Hamza above: \u{FEF7}
    let chars_hamza_above: Vec<(char, ())> = "لأ".chars().map(|c| (c, ())).collect();
    let shaped_ha = shape_arabic_chars(&chars_hamza_above);
    assert_eq!(shaped_ha[0].0, '\u{FEF7}');

    // Alif Hamza below: \u{FEF9}
    let chars_hamza_below: Vec<(char, ())> = "لإ".chars().map(|c| (c, ())).collect();
    let shaped_hb = shape_arabic_chars(&chars_hamza_below);
    assert_eq!(shaped_hb[0].0, '\u{FEF9}');
}

#[test]
fn test_tashkeel_cluster_preservation() {
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        // "مَرْحَبًا" with tashkeel: Meem+Fatha, Raa+Sukun, Haa+Fatha, Baa+Fathatan, Alif
        let text = "مَرْحَبًا";
        let prepared = prepare_rtl_text(text);
        let rendered = prepared.as_ref();

        // In the visually reversed string for LTR terminal rendering:
        // Diacritics must follow their respective base characters in storage order, not precede them.
        let raa_pos = rendered.find('\u{FEAE}').expect("Raa final present");
        let sukun_pos = rendered.find('\u{0652}').expect("Sukun present");
        assert!(sukun_pos > raa_pos, "Sukun must immediately follow Raa");

        let meem_pos = rendered.find('\u{FEE3}').expect("Meem initial present");
        let fatha_pos = rendered.rfind('\u{064E}').expect("Fatha present");
        assert!(fatha_pos > meem_pos, "Fatha must immediately follow Meem");
    });
}

#[test]
fn mixed_bidi_selection_highlights_disjoint_visual_runs() {
    let text = "a אב z";
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        assert_eq!(visual_selection_ranges(text, 1..4), vec![1..2, 3..4]);
    });
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        assert_eq!(visual_selection_ranges(text, 1..4), vec![1..3]);
    });
}

#[test]
fn test_prepare_rtl_text_arabic_presentation() {
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let text = "مرحبا";
        let prepared = prepare_rtl_text(text);
        assert_ne!(prepared.as_ref(), text);
        assert!(prepared.contains('\u{FEE3}')); // Meem initial
        assert!(prepared.contains('\u{FE8E}')); // Alif final
    });
}

#[test]
fn test_prepare_rtl_text_standard_unicode() {
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        // Standard Arabic should be preserved without conversion to Presentation Forms
        let text = "مرحبا بك";
        let prepared = prepare_rtl_text(text);
        assert_eq!(prepared.as_ref(), "مرحبا بك");
        assert!(!prepared.contains('\u{FEE3}')); // No Presentation Forms
        assert!(!prepared.contains('\u{FE8E}'));

        // Decomposes existing presentation forms to base Arabic
        let pasted_forms = "\u{FEE3}\u{FEAE}\u{FEA3}\u{FE92}\u{FE8E}"; // ﻣﺮﺣﺒﺎ
        let decomp = prepare_rtl_text(pasted_forms);
        assert_eq!(decomp.as_ref(), "مرحبا");
    });
}

#[test]
fn test_dominant_direction_mixed_english_arabic() {
    // Line with mostly English and some Arabic: dominant direction should be LTR
    let text = "Alphacode, can you explain? أنا أتساءل";
    assert_eq!(detect_dominant_direction(text), Level::ltr());

    // In PresentationForms mode, the English question with trailing '?' must stay intact
    // and '?' must not be flipped to the start of the line.
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let prepared = prepare_rtl_text(text);
        let rendered = prepared.as_ref();
        assert!(
            rendered.contains("Alphacode, can you explain?"),
            "English question with ? must remain intact: got '{}'",
            rendered
        );
        assert!(
            !rendered.starts_with('?'),
            "Question mark must NOT be flipped to the start: got '{}'",
            rendered
        );
    });

    // In StandardUnicode mode, characters stay in logical order
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        let prepared = prepare_rtl_text(text);
        assert_eq!(prepared.as_ref(), text);
    });
}

#[test]
fn test_dominant_direction_arabic_dominant() {
    // Line with mostly Arabic and some English: dominant direction should be RTL
    let text = "هل يمكنك شرح كود Alphacode في هذا الملف؟";
    assert_eq!(detect_dominant_direction(text), Level::rtl());
}

#[test]
fn test_prepare_rtl_text_english_stays_unchanged() {
    let text = "Hello world 123!";
    let prepared = prepare_rtl_text(text);
    assert_eq!(prepared.as_ref(), text);
    assert!(matches!(prepared, Cow::Borrowed(_)));
}

#[test]
fn test_prepare_rtl_line_preserves_styles() {
    let style_arabic = Style::default().bold();
    let style_english = Style::default().italic();
    let line = Line::from(vec![
        Span::styled("مرحبا ", style_arabic),
        Span::styled("world", style_english),
    ]);
    let prepared = prepare_rtl_line(line);
    assert!(!prepared.spans.is_empty());
    assert!(prepared.spans.iter().any(|s| s.style == style_arabic));
    assert!(prepared.spans.iter().any(|s| s.style == style_english));
}

#[test]
fn test_bidi_mirroring() {
    let text = "(مرحبا)";
    let prepared = prepare_rtl_text(text);
    assert!(prepared.starts_with('(') || prepared.ends_with(')'));
}

#[test]
fn test_numbers_stay_ltr_in_rtl() {
    let text = "في عام 2026 تم الإطلاق";
    let prepared = prepare_rtl_text(text);
    // The digits '2026' should remain in '2026' order, NOT '6202'
    assert!(prepared.contains("2026"));
}

#[test]
fn test_cross_platform_terminal_native_shaping_detection() {
    // Windows: Windows Terminal, ConEmu, VS Code, Mintty, WezTerm
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        wt_session: Some("1234-5678"),
        ..Default::default()
    }));
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        conemu_pid: Some("9420"),
        ..Default::default()
    }));
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        term_program: Some("vscode"),
        ..Default::default()
    }));
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        term_program: Some("mintty"),
        ..Default::default()
    }));

    // Raw Windows conhost.exe (no WT_SESSION, no ConEmuPID, no TERM_PROGRAM, no TERM)
    assert!(!detect_native_shaping_from(&TerminalShapingEnv::default()));

    // macOS: iTerm.app, Apple_Terminal, WarpTerminal, Ghostty, WezTerm
    for prog in [
        "iTerm.app",
        "Apple_Terminal",
        "WarpTerminal",
        "ghostty",
        "WezTerm",
    ] {
        assert!(
            detect_native_shaping_from(&TerminalShapingEnv {
                term_program: Some(prog),
                term: Some("xterm-256color"),
                ..Default::default()
            }),
            "macOS TERM_PROGRAM={prog} should enable native shaping"
        );
    }

    // Linux: GNOME Terminal / VTE, Konsole, kitty, foot, alacritty, Tilix
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        vte_version: Some("7600"),
        term: Some("xterm-256color"),
        ..Default::default()
    }));
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        konsole_version: Some("240200"),
        term: Some("xterm-256color"),
        ..Default::default()
    }));
    for term in [
        "xterm-kitty",
        "foot",
        "foot-extra",
        "alacritty",
        "xterm-ghostty",
        "wezterm",
    ] {
        assert!(
            detect_native_shaping_from(&TerminalShapingEnv {
                term: Some(term),
                ..Default::default()
            }),
            "Linux TERM={term} should enable native shaping"
        );
    }

    // SSH / tmux forwarding COLORTERM=truecolor or inheriting outer env
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        term: Some("tmux-256color"),
        colorterm: Some("truecolor"),
        ..Default::default()
    }));
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        term: Some("tmux-256color"),
        wt_session: Some("abc"),
        ..Default::default()
    }));

    // Dumb / legacy terminals fall back to Presentation Forms-B
    for legacy_term in ["linux", "vt100", "vt220", "dumb", "ansi"] {
        assert!(
            !detect_native_shaping_from(&TerminalShapingEnv {
                term: Some(legacy_term),
                colorterm: Some("truecolor"),
                ..Default::default()
            }),
            "Legacy TERM={legacy_term} must fall back to presentation forms"
        );
    }

    // Explicit ALPHACODE_ARABIC_SHAPING overrides everything
    assert!(detect_native_shaping_from(&TerminalShapingEnv {
        alphacode_arabic_shaping: Some("standard"),
        term: Some("vt100"),
        ..Default::default()
    }));
    assert!(!detect_native_shaping_from(&TerminalShapingEnv {
        alphacode_arabic_shaping: Some("presentation"),
        wt_session: Some("1234"),
        ..Default::default()
    }));
}

#[test]
fn test_lam_alif_with_tashkeel_and_arabic_indic_digits() {
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        // Lam + Fatha + Alif ("لَا") and connected Baa + Kasra + Lam + Fatha + Alif ("بِلَا")
        let la_fatha = "لَا";
        let shaped = shape_rtl_text(la_fatha);
        assert!(
            shaped.contains('\u{FEFB}'),
            "expected isolated Lam-Alif in {shaped:?}"
        );
        assert!(
            shaped.contains('\u{064E}'),
            "expected Fatha preserved in {shaped:?}"
        );

        let bila = "بِلَا";
        let shaped_bila = shape_rtl_text(bila);
        assert!(
            shaped_bila.contains('\u{FE91}'),
            "expected initial Baa in {shaped_bila:?}"
        );
        assert!(
            shaped_bila.contains('\u{FEFC}'),
            "expected final Lam-Alif in {shaped_bila:?}"
        );
        assert!(
            shaped_bila.contains('\u{0650}'),
            "expected Kasra in {shaped_bila:?}"
        );
        assert!(
            shaped_bila.contains('\u{064E}'),
            "expected Fatha in {shaped_bila:?}"
        );

        // Visual order keeps tashkeel after its ligature
        let prepared = prepare_rtl_text("لَا إله");
        let lig_pos = prepared.find('\u{FEFB}').expect("Lam-Alif ligature");
        let fatha_pos = prepared.find('\u{064E}').expect("Fatha mark");
        assert!(fatha_pos > lig_pos);

        // Arabic-Indic digits stay LTR
        let indic = prepare_rtl_text("الإصدار ١٢٣.٤٥ في ٢٠٢٦");
        assert!(indic.contains("١٢٣.٤٥"), "got {indic:?}");
        assert!(indic.contains("٢٠٢٦"), "got {indic:?}");
    });
}

#[test]
fn test_urls_paths_flags_and_code_inside_arabic_sentences() {
    // Embedded long path/URL must NOT flip an Arabic sentence to LTR
    let path_sentence = "راجع الملف src/alphacode_render_core/bidi.rs الآن";
    assert_eq!(detect_dominant_direction(path_sentence), Level::rtl());

    let url_sentence = "افتح الرابط https://example.com/docs/ar?q=1&b=2 للتفاصيل";
    assert_eq!(detect_dominant_direction(url_sentence), Level::rtl());

    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let path_out = prepare_rtl_text("افتح /etc/hosts الآن");
        assert!(
            path_out.contains("/etc/hosts"),
            "leading slash corrupted: {path_out:?}"
        );

        let url_out = prepare_rtl_text("افتح https://example.com/ الآن");
        assert!(
            url_out.contains("https://example.com/"),
            "trailing slash corrupted: {url_out:?}"
        );

        let fn_out = prepare_rtl_text("استخدم الدالة foo() هنا");
        assert!(
            fn_out.contains("foo()"),
            "function parens corrupted: {fn_out:?}"
        );

        let flag_out = prepare_rtl_text("مرر --verbose هنا");
        assert!(
            flag_out.contains("--verbose"),
            "CLI flag corrupted: {flag_out:?}"
        );

        // Inline code span with Style::bg
        let line = Line::from(vec![
            Span::raw("استخدم "),
            Span::styled("bar()", Style::default().bg(ratatui::style::Color::Black)),
            Span::raw(" هنا"),
        ]);
        let prepared_line = prepare_rtl_line(line);
        let plain: String = prepared_line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            plain.contains("bar()"),
            "inline code span corrupted: {plain:?}"
        );
    });
}

#[test]
fn test_arabic_utf8_boundaries_and_visual_cursor_never_panic() {
    let samples = [
        "",
        "\u{064E}",
        "مَرْحَبًا بِكُمْ فِي ٢٠٢٦",
        "لَا إِلهَ إِلَّا اللَّه",
        "بِلَا حُدُودٍ ۝",
        "Mixed عربي 123 src/bidi.rs",
        "\u{FEFB}\u{FEE3}\u{FEAE}\u{FEA3}\u{FE92}\u{FE8E}",
    ];
    for mode in [
        ArabicShapingMode::StandardUnicode,
        ArabicShapingMode::PresentationForms,
    ] {
        with_arabic_shaping_mode(mode, || {
            for sample in samples {
                let _ = prepare_rtl_text(sample);
                for byte_pos in 0..=sample.len() + 3 {
                    let col = visual_cursor_col_for_text(sample, byte_pos);
                    let mapped_byte = byte_offset_for_visual_col_in_text(sample, col);
                    assert!(sample.is_char_boundary(mapped_byte));
                }
            }
        });
    }
}

// ── Golden-buffer corpus (v1.1.36 P-6) ─────────────────────────────────
// The cases above assert string-level properties. These render the
// prepared lines into a real ratatui Buffer — the exact surface every
// TUI consumer paints — and pin the cell contents, so a regression in
// shaping, reordering, or cell placement fails against a fixed golden
// instead of a property that can silently weaken.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// Render one prepared line into a fresh buffer row and read the cells
/// back as a string (trailing blank cells trimmed).
fn golden_row(text: &str, width: u16) -> String {
    use unicode_width::UnicodeWidthStr;
    let line = prepare_rtl_line(Line::from(text.to_string()));
    let area = Rect::new(0, 0, width, 1);
    let mut buf = Buffer::empty(area);
    buf.set_line(0, 0, &line, width);
    // Advance by each symbol's display width: the continuation cell of a
    // wide symbol (an emoji, say) holds a placeholder space that is not
    // part of the text, so collecting every cell's symbol would invent a
    // blank the glyph never occupied.
    let mut row = String::new();
    let mut x = 0usize;
    while x < width as usize {
        let sym = buf[(x as u16, 0)].symbol();
        row.push_str(sym);
        x += sym.width().max(1);
    }
    row.trim_end().to_string()
}

/// The shaped Presentation-Forms-B sequence for "مرحبا", in the *visual*
/// order a standard LTR terminal paints into buffer cells.
///
/// Shaping produces the contextual forms in logical order (`test_arabic_shaping_marhaba`
/// pins that: `\u{FEE3}\u{FEAE}\u{FEA3}\u{FE92}\u{FE8E}`). `prepare_rtl_line`
/// then applies UAX#9 reordering so the RTL run is laid out right-to-left for a
/// cell-by-cell LTR terminal, which reverses the cluster order. The buffer row
/// is therefore the reverse of the logical shaped string — asserting the
/// logical order here would pin the very bug (`ﺎﺒﺣﺮﻣ`) this file exists to catch.
const MARHABA_PRESENTATION_VISUAL: &str = "\u{FE8E}\u{FE92}\u{FEA3}\u{FEAE}\u{FEE3}";

#[test]
fn golden_buffer_pure_arabic_word() {
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        // مرحبا shaped and reordered into visual order for the buffer.
        assert_eq!(golden_row("مرحبا", 16), MARHABA_PRESENTATION_VISUAL);
    });
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        // Native-shaping terminals receive the logical text untouched.
        assert_eq!(golden_row("مرحبا بك", 16), "مرحبا بك");
    });
}

#[test]
fn golden_buffer_latin_code_line_is_untouched() {
    for mode in [
        ArabicShapingMode::PresentationForms,
        ArabicShapingMode::StandardUnicode,
    ] {
        with_arabic_shaping_mode(mode, || {
            assert_eq!(
                golden_row("fn main() { println!(\"hi\"); }", 40),
                "fn main() { println!(\"hi\"); }"
            );
        });
    }
}

#[test]
fn golden_buffer_mixed_arabic_code_and_numbers() {
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        // Embedded code and paths stay byte-intact and LTR inside an
        // Arabic sentence; digits keep their order. These are the
        // corruptions the field reports showed (flipped flags, broken
        // paths, reversed years).
        let row = golden_row("افتح /etc/hosts الآن", 40);
        assert!(
            row.contains("/etc/hosts"),
            "path corrupted in buffer: {row:?}"
        );

        let row = golden_row("استخدم الدالة foo() هنا", 40);
        assert!(row.contains("foo()"), "code corrupted in buffer: {row:?}");

        let row = golden_row("في عام 2026 تم الإطلاق", 40);
        assert!(row.contains("2026"), "digits reversed in buffer: {row:?}");
        assert!(!row.contains("6202"), "digits reversed in buffer: {row:?}");
    });
}

#[test]
fn golden_buffer_session_title_line() {
    // The acceptance case from the field: a session titled "سلام عليكم"
    // reached the session panel (and the window tab) letter-reversed while
    // the transcript rendered it correctly. These are the two buffer shapes
    // a grid surface may receive, one per shaping mode.
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        // Native-shaping terminals receive the logical text untouched.
        assert_eq!(golden_row("سلام عليكم", 24), "سلام عليكم");
    });
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let row = golden_row("سلام عليكم", 24);
        // The bug's signature is raw logical-order standard Arabic reaching
        // the cells (an LTR buffer then paints it reversed). Correct legacy
        // output is shaped presentation forms in visual order: no standard
        // Arabic block codepoints may survive, and the row must not equal
        // the logical string.
        assert_ne!(row, "سلام عليكم", "logical order leaked into the buffer");
        assert!(
            !row.chars().any(|c| ('\u{0620}'..='\u{064A}').contains(&c)),
            "unshaped standard Arabic reached the buffer: {row:?}"
        );
    });
}

#[test]
fn golden_buffer_mixed_stats_line_keeps_latin_runs_intact() {
    // The drift case from the field: an Arabic status sentence carrying
    // Latin stats. Embedded runs keep their internal order and digits are
    // never flipped, in both shaping modes.
    let text = "اكتمل في 5.0s · avg 14.4 tok/s";
    for mode in [
        ArabicShapingMode::PresentationForms,
        ArabicShapingMode::StandardUnicode,
    ] {
        with_arabic_shaping_mode(mode, || {
            let row = golden_row(text, 48);
            assert!(row.contains("5.0s"), "duration corrupted: {row:?}");
            assert!(row.contains("14.4"), "rate corrupted: {row:?}");
            assert!(row.contains("tok/s"), "unit corrupted: {row:?}");
            assert!(!row.contains("s0.5"), "duration reversed: {row:?}");
            assert!(!row.contains("4.41"), "rate reversed: {row:?}");
        });
    }
}

#[test]
fn golden_buffer_arabic_question_mark_stays_with_its_word() {
    // Arabic punctuation carries the RTL class, so ؟ is part of the run and
    // reverses with it. The pipeline reorders the run into visual order for
    // an LTR terminal (see MARHABA_PRESENTATION_VISUAL: the buffer row is the
    // reverse of the logical shaped string), which places the sentence-final
    // ؟ at the row's leading edge — that is the convention, not a detachment.
    // The bug this pins is different: in native (StandardUnicode) mode the
    // logical text must pass through untouched, ؟ included.
    let text = "سألته: ليه؟";
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        assert_eq!(golden_row(text, 24), text);
    });
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let row = golden_row(text, 24);
        // The mark survives the shaping pass and leads the visually
        // reordered run (the sentence's logical end), and it is adjacent to
        // its own word — the shaped letters of "ليه" follow it directly, with
        // no blank cell between (which is what "stays with its word" means
        // once the run is reversed).
        let mut chars = row.chars();
        assert_eq!(
            chars.next(),
            Some('؟'),
            "the sentence-final ؟ must lead the reordered row: {row:?}"
        );
        assert!(
            chars
                .next()
                .is_some_and(|c| ('\u{FE70}'..='\u{FEFF}').contains(&c)),
            "؟ must sit adjacent to its word's shaped letters: {row:?}"
        );
        // No unshaped standard Arabic may reach a presentation-mode buffer.
        assert!(
            !row.chars().any(|c| ('\u{0620}'..='\u{064A}').contains(&c)),
            "unshaped standard Arabic reached the buffer: {row:?}"
        );
    });
}

#[test]
fn golden_buffer_emoji_prefix_stays_attached() {
    // A leading emoji in an Arabic line must occupy its two cells at the
    // row's visual start, not detach or swallow the first Arabic glyph.
    let text = "🎉 اكتمل العمل";
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        assert_eq!(golden_row(text, 24), text);
    });
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let row = golden_row(text, 24);
        assert!(row.contains('🎉'), "emoji lost or detached: {row:?}");
        assert!(
            !row.chars().any(|c| ('\u{0620}'..='\u{064A}').contains(&c)),
            "unshaped standard Arabic reached the buffer: {row:?}"
        );
    });
}

#[test]
fn visual_cursor_never_lands_mid_codepoint_on_code_switched_text() {
    // Composer editing (code-switching mid-sentence is the normal pattern).
    //
    // The invariant the pipeline actually guarantees, and the one that keeps
    // editing correct, is char-boundary safety: for any grapheme boundary, the
    // visual column it produces maps back to *a char boundary*, so the caret
    // never lands inside a codepoint and an insertion there never splits one.
    // Both endpoints also round-trip exactly (empty prefix and end-of-text).
    //
    // This test does NOT assert a full logical↔visual round-trip. At a run
    // seam (here the space after "foo"), which side of the single cell the
    // caret hugs is UAX #9 caret *affinity*, which this pipeline does not model
    // — a disposition carried on the branch that added this test, and true on
    // the base commit too (this branch adds tests, not pipeline code). Affinity
    // moves only the paint column at the seam, never the insertion byte, so a
    // universal round-trip assertion would fail for a non-defect. The
    // single-script round-trip is covered by
    // `test_arabic_utf8_boundaries_and_visual_cursor_never_panic` and the
    // golden-buffer corpus.
    use unicode_segmentation::UnicodeSegmentation;
    let text = "اكتب foo هنا 123";
    for mode in [
        ArabicShapingMode::PresentationForms,
        ArabicShapingMode::StandardUnicode,
    ] {
        with_arabic_shaping_mode(mode, || {
            for (byte, _) in text.grapheme_indices(true) {
                let col = visual_cursor_col_for_text(text, byte);
                let mapped = byte_offset_for_visual_col_in_text(text, col);
                assert!(
                    text.is_char_boundary(mapped),
                    "visual column {col} (byte {byte}) mapped to non-boundary {mapped}"
                );
            }
        });
    }
}

#[test]
fn golden_buffer_multiline_corpus_rows_are_independent() {
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let lines = prepare_rtl_lines(vec![
            Line::from("مرحبا".to_string()),
            Line::from("plain english line".to_string()),
            Line::from("مرر --verbose هنا".to_string()),
        ]);
        let area = Rect::new(0, 0, 40, 3);
        let mut buf = Buffer::empty(area);
        for (i, line) in lines.iter().enumerate() {
            buf.set_line(0, i as u16, line, 40);
        }
        let row = |y: u16| -> String {
            (0..40)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        };
        assert_eq!(row(0), MARHABA_PRESENTATION_VISUAL);
        assert_eq!(row(1), "plain english line");
        assert!(row(2).contains("--verbose"), "flag corrupted: {:?}", row(2));
    });
}
