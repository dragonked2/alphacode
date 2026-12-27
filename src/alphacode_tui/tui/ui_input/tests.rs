use super::*;
use ratatui::style::Modifier;

#[test]
fn stream_token_summary_switches_scale_before_rounding_to_1000k() {
    assert_eq!(format_stream_tokens(999_499), "999k");
    assert_eq!(format_stream_tokens(999_500), "1.0M");
    assert_eq!(format_stream_tokens(1_000_000), "1.0M");
}

/// Isolates CPU work behind the headless key-to-paint benchmark. Kept out
/// of normal test runs: timings are observations, not correctness budgets.
#[test]
#[ignore = "explicit composer phase measurement"]
fn input_latency_phase_benchmark() {
    use std::hint::black_box;
    use std::time::Instant;

    fn median_ms(mut run: impl FnMut()) -> f64 {
        let mut samples = Vec::new();
        for _ in 0..12 {
            let started = Instant::now();
            run();
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }

    for draft_bytes in [128, 64 * 1024, 512 * 1024] {
        let input = "A draft line to edit with unicode support. ".repeat(draft_bytes / 42 + 1);
        let segments = wrap_input_segments(&input, 116);
        let geometry_cold = median_ms(|| {
            black_box(compute_input_segments(&input, 116));
        });
        let geometry_repeat = median_ms(|| {
            black_box(wrap_input_segments(&input, 116));
        });
        let styled_rows = median_ms(|| {
            black_box(wrap_input_text_with_segments(
                &input,
                input.len(),
                &segments,
                116,
                "",
                "> ",
                user_color(),
                2,
            ));
        });
        let copy_snapshot_cold = median_ms(|| {
            black_box(input_copy_snapshot_parts(&input, &segments));
        });
        black_box(input_copy_snapshot(&input, &segments));
        let copy_snapshot_repeat = median_ms(|| {
            black_box(input_copy_snapshot(&input, &segments));
        });
        let cursor_index = median_ms(|| {
            black_box(
                crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(&input, input.len()),
            );
        });
        let backspace_boundary = median_ms(|| {
            black_box(crate::alphacode_tui::tui::core::prev_grapheme_boundary(
                &input,
                input.len(),
            ));
        });
        eprintln!(
            "TUI_INPUT_CPU_PHASES {}",
            serde_json::json!({
                "draft_bytes": input.len(), "rows": segments.len(), "width": 116,
                "median_ms": { "geometry_cold": geometry_cold, "geometry_repeat": geometry_repeat,
                    "styled_rows": styled_rows, "copy_snapshot_cold": copy_snapshot_cold,
                    "copy_snapshot_repeat": copy_snapshot_repeat,
                    "cursor_index": cursor_index, "backspace_boundary": backspace_boundary },
            })
        );
    }
}

#[test]
fn input_layout_cache_reuses_geometry_and_invalidates_content_and_width() {
    let input = "a\u{754c}e\u{301}\u{1f469}\u{200d}\u{1f4bb}\nsecond line";
    let first = wrap_input_segments(input, 8);
    let again = wrap_input_segments(input, 8);
    assert!(std::rc::Rc::ptr_eq(&first, &again));
    assert_eq!(*first, compute_input_segments(input, 8));
    let resized = wrap_input_segments(input, 12);
    assert!(!std::rc::Rc::ptr_eq(&first, &resized));
    assert_eq!(*resized, compute_input_segments(input, 12));
    let edited = wrap_input_segments("different draft", 12);
    assert_eq!(*edited, compute_input_segments("different draft", 12));
    let long_draft = "x".repeat(512 * 1024);
    let large = wrap_input_segments(&long_draft, 80);
    let large_again = wrap_input_segments(&long_draft, 80);
    assert!(std::rc::Rc::ptr_eq(&large, &large_again));
    let oversized = "x".repeat(INPUT_LAYOUT_CACHE_BYTES + 1);
    let large = wrap_input_segments(&oversized, 80);
    let large_again = wrap_input_segments(&oversized, 80);
    assert!(!std::rc::Rc::ptr_eq(&large, &large_again));
    INPUT_LAYOUT_CACHE.with(|slot| assert!(slot.borrow().is_none()));
}

/// Independent full-layout oracle, retaining the old grapheme-vector
/// wrapping rules so an incremental cache cannot validate itself.
fn reference_input_segments(input: &str, width: usize) -> Vec<WrappedInputSegment> {
    let graphemes: Vec<_> = input.grapheme_indices(true).collect();
    let mut rows = Vec::new();
    let mut pos = 0;
    let mut raw_line = 0;
    let mut col = 0;
    loop {
        let newline = graphemes[pos..]
            .iter()
            .position(|(_, text)| text.ends_with('\n'));
        let line_end = newline.map_or(graphemes.len(), |relative| pos + relative);
        let mut row_start = pos;
        loop {
            let mut row_end = row_start;
            let mut display_width = 0;
            while row_end < line_end {
                let next_width = unicode_width::UnicodeWidthStr::width(graphemes[row_end].1);
                if display_width + next_width > width {
                    break;
                }
                display_width += next_width;
                row_end += 1;
            }
            if row_end == row_start && row_start < line_end {
                row_end += 1;
                display_width = unicode_width::UnicodeWidthStr::width(graphemes[row_start].1);
            }
            let start_byte = graphemes
                .get(row_start)
                .map_or(input.len(), |(start, _)| *start);
            let end_byte = graphemes
                .get(row_end)
                .map_or(input.len(), |(start, _)| *start);
            rows.push(WrappedInputSegment {
                text: graphemes[row_start..row_end]
                    .iter()
                    .map(|(_, text)| *text)
                    .collect(),
                start_byte,
                end_byte,
                start_grapheme: row_start,
                end_grapheme: row_end,
                display_width,
                raw_line,
                start_col: col,
            });
            col += display_width;
            if row_end == line_end {
                break;
            }
            row_start = row_end;
        }
        if newline.is_none() {
            break;
        }
        pos = line_end + 1;
        raw_line += 1;
        col = 0;
    }
    rows
}

#[test]
fn input_incremental_layout_matches_full_oracle_for_unicode_and_edits() {
    let inputs = [
        "",
        "abcdef\n\nxyz\n",
        "a\r\nb\rc\n",
        "a\u{754c}e\u{301}z",
        "ab👩🏽‍💻👨‍👩‍👧‍👦xy",
        "🇦🇧🇨🇩🇪🇫🇬",
        "\u{600}ab\u{600}cd",
        "\u{915}\u{94d}\u{915}\u{94d}\u{937}abcdef",
        "\u{301}\u{308}abcdef\u{200d}ghi",
    ];
    for input in inputs {
        for width in [0, 1, 2, 4, 8, 80] {
            let original = compute_input_segments(input, width);
            assert_eq!(
                original,
                reference_input_segments(input, width),
                "{input:?} width {width}"
            );
            for start in input
                .char_indices()
                .map(|(start, _)| start)
                .chain(std::iter::once(input.len()))
            {
                for insertion in ["x", "\u{301}", "\u{200d}💻", "🇭", "\r\n", "\n", ""] {
                    let mut edited = input.to_owned();
                    edited.insert_str(start, insertion);
                    let incremental = update_input_segments(input, &edited, width, &original);
                    assert_eq!(
                        incremental,
                        reference_input_segments(&edited, width),
                        "insert {insertion:?} at {start} in {input:?}, width {width}"
                    );
                    assert_eq!(
                        update_input_segments(&edited, input, width, &incremental),
                        original,
                        "delete inserted text"
                    );
                }
                if start < input.len() {
                    let end = start + input[start..].chars().next().unwrap().len_utf8();
                    let mut edited = input.to_owned();
                    edited.replace_range(start..end, "");
                    assert_eq!(
                        update_input_segments(input, &edited, width, &original),
                        reference_input_segments(&edited, width),
                        "delete at {start} in {input:?}, width {width}"
                    );
                }
            }
            for cursor in 0..=input.len() + 1 {
                let index =
                    crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(input, cursor);
                let row = original
                    .iter()
                    .position(|row| index >= row.start_grapheme && index <= row.end_grapheme)
                    .unwrap();
                let expected = (row, cursor_col_for_segment(&original[row], index));
                assert_eq!(
                    input_cursor_location(input, cursor, &original),
                    expected,
                    "cursor {cursor} in {input:?}, width {width}"
                );
            }
        }
    }
}

#[test]
fn input_copy_geometry_matches_full_grapheme_boundary_mapping() {
    let input = "a\u{754c}e\u{301}👩🏽‍💻\r\n🇦🇧🇨x\n\nlast\n";
    for width in [0, 1, 2, 4, 80] {
        let segments = compute_input_segments(input, width);
        let (wrapped, raw, maps) = input_copy_snapshot_parts(input, &segments);
        assert_eq!(
            raw,
            input.split('\n').map(str::to_owned).collect::<Vec<_>>()
        );
        let mut boundaries = vec![(0, 0)];
        let (mut line, mut col) = (0, 0);
        for cluster in input.graphemes(true) {
            if cluster.ends_with('\n') {
                line += 1;
                col = 0;
            } else {
                col += unicode_width::UnicodeWidthStr::width(cluster);
            }
            boundaries.push((line, col));
        }
        for ((segment, text), map) in segments.iter().zip(wrapped).zip(maps) {
            let (line, col) = boundaries[segment.start_grapheme];
            assert_eq!(text, segment.text);
            assert_eq!(
                (map.raw_line, map.start_col, map.end_col),
                (line, col, col + segment.display_width)
            );
        }
    }
}

#[test]
fn input_copy_snapshot_reuses_storage_and_invalidates_with_layout() {
    use std::sync::Arc;

    let input = "a界e\u{301}👩🏽‍💻\r\nnext line\n";
    let segments = wrap_input_segments(input, 8);
    let first = input_copy_snapshot(input, &segments);
    let repeat = input_copy_snapshot(input, &wrap_input_segments(input, 8));
    assert!(Arc::ptr_eq(
        &first.wrapped_plain_lines,
        &repeat.wrapped_plain_lines
    ));
    assert!(Arc::ptr_eq(&first.raw_plain_lines, &repeat.raw_plain_lines));
    assert!(Arc::ptr_eq(
        &first.wrapped_copy_offsets,
        &repeat.wrapped_copy_offsets
    ));
    assert!(Arc::ptr_eq(
        &first.wrapped_line_map,
        &repeat.wrapped_line_map
    ));

    for (text, width) in [(input, 4), ("same-width edit\n界", 4)] {
        let segments = wrap_input_segments(text, width);
        let updated = input_copy_snapshot(text, &segments);
        let (wrapped, raw, maps) = input_copy_snapshot_parts(text, &segments);
        assert!(!Arc::ptr_eq(
            &first.wrapped_plain_lines,
            &updated.wrapped_plain_lines
        ));
        assert_eq!(updated.wrapped_plain_lines.as_ref(), &wrapped);
        assert_eq!(updated.raw_plain_lines.as_ref(), &raw);
        assert_eq!(updated.wrapped_line_map.as_ref(), &maps);
    }
    // A retained old layout cannot pick up the latest draft's copy text.
    let old = input_copy_snapshot(input, &segments);
    assert_eq!(old.raw_plain_lines.as_ref(), first.raw_plain_lines.as_ref());
}

#[test]
fn arabic_input_cursor_width_wrapping_and_click_mapping_stay_aligned() {
    use crate::alphacode_render_core::{ArabicShapingMode, with_arabic_shaping_mode};

    // 1. StandardUnicode (modern terminals): progressive typing, tashkeel, mixed text, wrapping
    with_arabic_shaping_mode(ArabicShapingMode::StandardUnicode, || {
        let text = "مَرْحَبًا src/main.rs بك";
        let segments = wrap_input_segments(text, 12);
        assert!(segments.len() >= 2, "expected wrapped Arabic segments");

        // Every grapheme boundary's cursor column must match rendered prefix width
        for (byte_idx, _) in text.char_indices() {
            if !text.is_char_boundary(byte_idx) {
                continue;
            }
            let (line_idx, _) = input_cursor_location(text, byte_idx, &segments);
            let seg = &segments[line_idx];
            let col = rendered_input_cursor_col(seg, byte_idx);
            let rendered_w = rendered_segment_display_width(seg);
            assert!(
                col <= rendered_w,
                "cursor col {col} exceeded rendered width {rendered_w} at byte {byte_idx}"
            );
        }

        // End of text cursor sits at rendered width of the last wrapped row
        let (last_line, _) = input_cursor_location(text, text.len(), &segments);
        let last_seg = &segments[last_line];
        assert_eq!(
            rendered_input_cursor_col(last_seg, text.len()),
            rendered_segment_display_width(last_seg)
        );

        // Pasted Presentation Forms-B Lam-Alif (\u{FEFB}) expands to "لا" (width 2) in StandardUnicode
        let pasted = "\u{FEFB}";
        let pasted_segs = wrap_input_segments(pasted, 20);
        assert_eq!(rendered_segment_display_width(&pasted_segs[0]), 2);
        assert_eq!(rendered_input_cursor_col(&pasted_segs[0], pasted.len()), 2);
    });

    // 2. PresentationForms (legacy terminals): visual RTL cursor, Lam-Alif, mixed click hit-testing
    with_arabic_shaping_mode(ArabicShapingMode::PresentationForms, || {
        let arabic = "مرحبا";
        let segs = wrap_input_segments(arabic, 20);
        // Rendered visually reversed: "ﺎﺒﺣﺮﻣ" (width 5).
        // Start of RTL string (byte 0) is at the right (col 5); end (byte 10) is at the left (col 0).
        assert_eq!(rendered_segment_display_width(&segs[0]), 5);
        assert_eq!(rendered_input_cursor_col(&segs[0], 0), 5);
        assert_eq!(rendered_input_cursor_col(&segs[0], arabic.len()), 0);

        // Lam-Alif ("لا") collapses from 2 codepoints to 1 cell in PresentationForms
        let lam_alif = "سلام";
        let la_segs = wrap_input_segments(lam_alif, 20);
        assert_eq!(rendered_segment_display_width(&la_segs[0]), 3);
        assert_eq!(rendered_input_cursor_col(&la_segs[0], lam_alif.len()), 0);
        assert_eq!(rendered_input_cursor_col(&la_segs[0], 0), 3);

        // Clicking past the right edge of an RTL line lands at logical byte 0
        assert_eq!(byte_offset_for_rendered_col(&segs[0], 10), 0);
        // Clicking at column 0 of an RTL line lands near the logical end
        let click_left = byte_offset_for_rendered_col(&segs[0], 0);
        assert!(click_left >= arabic.len() - 2);
    });
}

#[test]
fn session_fact_blank_exemption_uses_the_resolved_surface_only() {
    for background in [
        Color::Rgb(18, 20, 28),
        Color::Rgb(240, 244, 250),
        Color::Indexed(236),
    ] {
        let mut cell = ratatui::buffer::Cell::default();
        cell.set_bg(background);
        assert!(right_fact_cell_is_blank(&cell, background));
        assert!(!right_fact_cell_is_blank(&cell, Color::Green));
        cell.set_symbol("x");
        assert!(!right_fact_cell_is_blank(&cell, background));
        cell.set_symbol(" ")
            .set_style(Style::default().add_modifier(Modifier::REVERSED));
        assert!(!right_fact_cell_is_blank(&cell, background));
    }
}

#[test]
fn right_fact_stack_shifts_up_as_a_unit_when_bottom_row_is_occupied() {
    let area = Rect::new(0, 0, 40, 5);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    for x in 12..40 {
        buffer[(x, 4)].set_symbol("x");
    }
    let lines = ["oauth", "model", "dir", "context"]
        .into_iter()
        .map(|text| RightFactLine::new(vec![Span::raw(text)]).expect("fact line"))
        .collect();

    let placements = right_fact_placements(
        &buffer,
        lines,
        0,
        5,
        0,
        40,
        Rect::new(0, 0, 40, 3),
        false,
        None,
    );
    let rows = placements
        .iter()
        .map(|placement| placement.area.y)
        .collect::<Vec<_>>();
    assert_eq!(rows, vec![0, 1, 2, 3]);
    assert!(placements.iter().all(|placement| placement.area.y != 4));
}

#[test]
fn right_fact_stack_never_leaves_an_occupied_row_between_facts() {
    let area = Rect::new(0, 0, 40, 7);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    buffer[(39, 4)].set_symbol("x");
    let lines = ["oauth", "model", "dir", "context"]
        .into_iter()
        .map(|text| RightFactLine::new(vec![Span::raw(text)]).expect("fact line"))
        .collect();

    let placements = right_fact_placements(
        &buffer,
        lines,
        0,
        7,
        0,
        40,
        Rect::new(0, 0, 40, 5),
        false,
        None,
    );
    let rows = placements
        .iter()
        .map(|placement| placement.area.y)
        .collect::<Vec<_>>();
    assert_eq!(rows, vec![0, 1, 2, 3]);
    assert_eq!(
        placements
            .iter()
            .map(|placement| placement.line.spans[0].content.as_ref())
            .collect::<Vec<_>>(),
        vec!["oauth", "model", "dir", "context"]
    );
}

#[test]
fn right_fact_stack_collision_state_space_is_contiguous_or_hidden() {
    const HEIGHT: u16 = 8;
    const STACK_HEIGHT: u16 = 4;

    for occupied_mask in 0_u16..(1 << HEIGHT) {
        let area = Rect::new(0, 0, 40, HEIGHT);
        let mut buffer = ratatui::buffer::Buffer::empty(area);
        for row in 0..HEIGHT {
            if occupied_mask & (1 << row) != 0 {
                buffer[(39, row)].set_symbol("x");
            }
        }
        let lines = ["oauth", "model", "dir", "context"]
            .into_iter()
            .map(|text| RightFactLine::new(vec![Span::raw(text)]).expect("fact line"))
            .collect();

        let placements = right_fact_placements(
            &buffer,
            lines,
            0,
            HEIGHT,
            0,
            40,
            Rect::new(0, 0, 40, HEIGHT),
            false,
            None,
        );
        let expected_top = (0..=HEIGHT - STACK_HEIGHT).rev().find(|&start| {
            (start..start + STACK_HEIGHT).all(|row| occupied_mask & (1 << row) == 0)
        });

        match expected_top {
            Some(start) => {
                assert_eq!(
                    placements.len(),
                    STACK_HEIGHT as usize,
                    "mask {occupied_mask:08b}"
                );
                assert_eq!(
                    placements
                        .iter()
                        .map(|placement| placement.area.y)
                        .collect::<Vec<_>>(),
                    (start..start + STACK_HEIGHT).collect::<Vec<_>>(),
                    "mask {occupied_mask:08b}"
                );
                assert_eq!(
                    placements
                        .iter()
                        .map(|placement| placement.line.spans[0].content.as_ref())
                        .collect::<Vec<_>>(),
                    vec!["oauth", "model", "dir", "context"],
                    "mask {occupied_mask:08b}"
                );
            }
            None => assert!(placements.is_empty(), "mask {occupied_mask:08b}"),
        }
    }
}

#[test]
fn right_fact_stack_treats_styled_blank_cells_as_occupied() {
    let area = Rect::new(0, 0, 32, 2);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    for x in 12..32 {
        buffer[(x, 1)].set_bg(Color::Blue);
    }
    let line = RightFactLine::new(vec![Span::raw("context")]).expect("fact line");
    let placements = right_fact_placements(
        &buffer,
        vec![line],
        0,
        2,
        0,
        32,
        Rect::new(0, 0, 32, 1),
        false,
        None,
    );
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].area.y, 0);
}

#[test]
fn right_fact_stack_never_draws_over_the_input_cursor() {
    let area = Rect::new(0, 0, 32, 2);
    let buffer = ratatui::buffer::Buffer::empty(area);
    let line = RightFactLine::new(vec![Span::raw("context")]).expect("fact line");
    let placements = right_fact_placements(
        &buffer,
        vec![line],
        0,
        2,
        0,
        32,
        Rect::new(0, 0, 32, 1),
        false,
        Some(Position::new(28, 1)),
    );
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].area.y, 0);
}

#[test]
fn overscroll_provider_display_is_credential_neutral() {
    // The credential (OAuth vs API key) is reported by the adjacent auth
    // chip from canonical resolution; the provider name must not bake in a
    // credential or the two can contradict (e.g. "Claude OAuth · API key").
    assert_eq!(overscroll_provider_display("claude"), "Claude");
    assert_eq!(overscroll_provider_display("anthropic"), "Anthropic");
    assert!(!overscroll_provider_display("claude").contains("OAuth"));
    assert!(!overscroll_provider_display("anthropic").contains("API"));
}

#[test]
fn session_history_warning_is_clear_and_occasional() {
    assert!(occasional_session_history_warning(249_999, 0, None, 100, 0).is_none());
    assert!(occasional_session_history_warning(300_000, 0, None, 63, 0).is_none());
    assert!(occasional_session_history_warning(300_000, 0, None, 100, 10).is_none());
    assert!(occasional_session_history_warning(199_999, 0, Some(200_000), 100, 0).is_none());
    assert!(occasional_session_history_warning(300_000, 0, Some(400_000), 100, 0).is_none());
    assert!(occasional_session_history_warning(450_000, 0, Some(400_000), 100, 0).is_none());

    let warning = occasional_session_history_warning(2_500_000, 4, Some(500_000), 100, 0)
        .expect("large sessions should get a brief reminder");
    assert!(warning.contains("Session history: 2.5M tokens processed and 4 compacts"));
    assert!(warning.contains("/clear starts fresh context"));
    assert!(!warning.contains("Context usage"));
}

#[test]
fn compact_session_stats_preserve_context_and_fit_narrow_widths() {
    for width in [20, 32, 48, 80] {
        let line = compact_idle_session_stats_line(
            "claude-sonnet-long-model-name",
            10_000,
            Some("42%"),
            width,
        );
        let text = joined(&line.spans);

        assert!(
            line.width() <= width,
            "line exceeded {width} columns: {text:?}"
        );
        assert!(
            text.contains("42%"),
            "context was clipped at {width}: {text:?}"
        );
        assert!(
            text.contains("10k"),
            "token total was clipped at {width}: {text:?}"
        );
    }
}

#[test]
fn compact_session_stats_respect_zero_width() {
    let line = compact_idle_session_stats_line("model", 42, Some("10%"), 0);
    assert!(line.spans.is_empty());
}

#[test]
fn compact_session_stats_prioritize_context_when_both_values_cannot_fit() {
    let line = compact_idle_session_stats_line("model", 10_000, Some("42%"), 10);
    assert_eq!(joined(&line.spans), "ctx=42%");
}

#[test]
fn fit_status_segments_keeps_high_priority_fragments_at_narrow_widths() {
    let segments = vec![
        StatusSegment::new(3, "claude \u{00b7} sonnet", user_color()).short("sonnet"),
        StatusSegment::new(
            2,
            "\u{2301} 24k total \u{00b7} \u{2191}18k \u{00b7} \u{2193}6k",
            muted_text_color(),
        )
        .short("\u{2301} 24k"),
        StatusSegment::new(1, "ctx=42%", muted_text_color()),
    ];

    for width in 1..=48 {
        let line = fit_status_segments(&segments, width);
        assert!(
            line.width() <= width,
            "width {width}: {:?}",
            joined(&line.spans)
        );
    }

    let narrow = joined(&fit_status_segments(&segments, 10).spans);
    assert!(narrow.contains("ctx=42%"), "{narrow}");
    assert!(!narrow.contains("24k total"), "{narrow}");

    // 48 columns is not enough for the provider-prefixed model name *and*
    // the full token breakdown, so the fitter shortens the model first.
    let squeezed = joined(&fit_status_segments(&segments, 48).spans);
    assert!(squeezed.contains("sonnet"), "{squeezed}");
    assert!(squeezed.contains("\u{2191}18k"), "{squeezed}");
    assert!(squeezed.contains("ctx=42%"), "{squeezed}");

    // With room to spare, every segment renders in its full form.
    let wide = joined(&fit_status_segments(&segments, 60).spans);
    assert!(wide.contains("claude \u{00b7} sonnet"), "{wide}");
    assert!(wide.contains("\u{2191}18k"), "{wide}");
    assert!(wide.contains("ctx=42%"), "{wide}");
}

#[test]
fn fit_status_segments_prefers_short_forms_before_dropping() {
    let segments = vec![
        StatusSegment::new(
            2,
            "\u{2301} 24k total \u{00b7} \u{2191}18k \u{00b7} \u{2193}6k",
            muted_text_color(),
        )
        .short("\u{2301} 24k"),
        StatusSegment::new(1, "ctx=42%", muted_text_color()),
    ];

    // The long token form needs 24 columns, the short one 5; with 16 the
    // fitter must fall back to the short form rather than drop the tokens.
    let line = fit_status_segments(&segments, 16);
    assert_eq!(joined(&line.spans), "\u{2301} 24k \u{00b7} ctx=42%");
    assert!(line.width() <= 16);
}

#[test]
fn fit_status_segments_orders_survivors_by_display_not_priority() {
    let segments = vec![
        StatusSegment::new(2, "model", user_color()),
        StatusSegment::new(1, "ctx=42%", muted_text_color()),
    ];
    let line = fit_status_segments(&segments, 40);
    assert_eq!(joined(&line.spans), "model \u{00b7} ctx=42%");
}

#[test]
fn fit_status_segments_compacts_existing_readings_before_hiding_model() {
    let segments = vec![
        StatusSegment::new(2, "sonnet", user_color()),
        StatusSegment::new(1, "context 42%", muted_text_color()).short("42%"),
    ];
    let line = fit_status_segments(&segments, 12);
    assert_eq!(joined(&line.spans), "sonnet · 42%");
    assert!(line.width() <= 12);
    let area = Rect::new(0, 0, 12, 1);
    let mut buffer = ratatui::buffer::Buffer::empty(area);
    ratatui::widgets::Widget::render(Paragraph::new(line), area, &mut buffer);
    let painted: String = (0..12).map(|x| buffer[(x, 0)].symbol()).collect();
    assert_eq!(painted, "sonnet · 42%");

    // Do not shorten a reading when reclaiming space cannot rescue the next.
    let line = fit_status_segments(&segments, 11);
    assert_eq!(joined(&line.spans), "context 42%");
}

#[test]
fn fit_status_segments_compacts_using_unicode_cell_widths() {
    let segments = vec![
        StatusSegment::new(1, "context 42%", muted_text_color()).short("42%"),
        StatusSegment::new(2, "模型", user_color()),
    ];
    let line = fit_status_segments(&segments, 11);
    assert_eq!(joined(&line.spans), "42% · 模型");
    assert_eq!(line.width(), 10);
}

#[test]
fn fit_status_segments_handles_zero_width() {
    let line = fit_status_segments(&[StatusSegment::new(1, "x", dim_color())], 0);
    assert!(line.spans.is_empty());
}

#[test]
fn idle_status_tip_truncates_before_the_context_suffix() {
    let line = compose_idle_status_tip(
        "A long tip that should leave room for session context",
        Some(" · ctx=42%"),
        36,
    );
    let text = joined(&line.spans);

    assert!(line.width() <= 36, "line exceeded its width: {text:?}");
    assert!(
        text.ends_with(" · ctx=42%"),
        "context was clipped: {text:?}"
    );
    assert!(
        text.contains("..."),
        "long tip should be shortened: {text:?}"
    );
}

#[test]
fn command_suggestion_window_start_scrolls_after_visible_limit() {
    let limit = app::COMMAND_SUGGESTION_VISIBLE_LIMIT;
    assert_eq!(command_suggestion_window_start(0, limit + 3), 0);
    assert_eq!(command_suggestion_window_start(limit - 1, limit + 3), 0);
    assert_eq!(command_suggestion_window_start(limit, limit + 3), 1);
    assert_eq!(command_suggestion_window_start(limit + 2, limit + 3), 3);
}

#[test]
fn command_suggestions_overlay_prefers_space_below_input() {
    let frame = Rect::new(0, 0, 80, 20);
    let input_area = Rect::new(0, 10, 80, 1);

    assert_eq!(
        command_suggestions_overlay_rect(input_area, 3, frame),
        Some(Rect::new(0, 11, 80, 3))
    );
}

#[test]
fn command_suggestions_overlay_flips_above_at_terminal_bottom() {
    let frame = Rect::new(0, 0, 80, 20);
    let input_area = Rect::new(0, 19, 80, 1);

    assert_eq!(
        command_suggestions_overlay_rect(input_area, 3, frame),
        Some(Rect::new(0, 16, 80, 3))
    );
}

#[test]
fn command_suggestions_overlay_handles_zero_lines_and_no_space() {
    let frame = Rect::new(0, 0, 80, 20);
    let input_area = Rect::new(0, 10, 80, 1);
    assert_eq!(command_suggestions_overlay_rect(input_area, 0, frame), None);

    // Input fills the whole frame: nowhere to float, so no popover.
    let full = Rect::new(0, 0, 80, 20);
    assert_eq!(command_suggestions_overlay_rect(full, 3, frame), None);
}

/// Concatenated text of a span list. The batch progress row is assembled
/// from several styled fragments (count, bar, percentage, status), so tests
/// assert the rendered text rather than an internal span count.
fn joined(spans: &[Span<'static>]) -> String {
    spans.iter().map(|span| span.content.as_ref()).collect()
}

/// `rgb()` quantizes on 256-color terminals; normalize so color assertions
/// work on every host.
fn as_rgb_triple(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(index) => crate::alphacode_tui_style::color::indexed_to_rgb(index),
        other => panic!("expected an RGB-mappable color, got {other:?}"),
    }
}

#[test]
fn batch_progress_spans_use_batch_chroma_for_initial_count() {
    let mut spans = Vec::new();
    let anim_color = rgb(12, 34, 56);

    append_batch_progress_spans(&mut spans, anim_color, None, Some(3));

    assert_eq!(joined(&spans), " · 0/3 done ░░░░░░░░░░   0%");
    let count = spans
        .iter()
        .find(|span| span.content.as_ref().contains("0/3 done"))
        .expect("count span");
    assert_eq!(count.style.fg, Some(anim_color));
    assert!(count.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn batch_progress_spans_make_last_completed_explicit() {
    let mut spans = Vec::new();

    append_batch_progress_spans(
        &mut spans,
        rgb(120, 130, 140),
        Some(&crate::bus::BatchProgress {
            session_id: "s".to_string(),
            tool_call_id: "tc".to_string(),
            total: 3,
            completed: 1,
            last_completed: Some("read".to_string()),
            running: Vec::new(),
            subcalls: Vec::new(),
        }),
        Some(3),
    );

    assert_eq!(
        joined(&spans),
        " · 1/3 done ███░░░░░░░  33% · last done: read"
    );
}

#[test]
fn batch_progress_spans_hide_last_completed_when_batch_finished() {
    let mut spans = Vec::new();

    append_batch_progress_spans(
        &mut spans,
        rgb(120, 130, 140),
        Some(&crate::bus::BatchProgress {
            session_id: "s".to_string(),
            tool_call_id: "tc".to_string(),
            total: 3,
            completed: 3,
            last_completed: Some("read".to_string()),
            running: Vec::new(),
            subcalls: Vec::new(),
        }),
        Some(3),
    );

    // A finished batch reports only its position; "last done" would be
    // redundant once the bar already reads 100%.
    assert_eq!(joined(&spans), " · 3/3 done ██████████ 100%");
}

#[test]
fn batch_progress_spans_show_running_subcall_detail() {
    let mut spans = Vec::new();

    append_batch_progress_spans(
        &mut spans,
        rgb(120, 130, 140),
        Some(&crate::bus::BatchProgress {
            session_id: "s".to_string(),
            tool_call_id: "tc".to_string(),
            total: 2,
            completed: 0,
            last_completed: None,
            running: vec![crate::message::ToolCall {
                id: "batch-1-bash".to_string(),
                name: "bash".to_string(),
                input: serde_json::json!({"command": "cargo test -p alphacode"}),
                intent: None,
                thought_signature: None,
            }],
            subcalls: Vec::new(),
        }),
        Some(2),
    );

    assert_eq!(
        joined(&spans),
        " · 0/2 done ░░░░░░░░░░   0% · running: #1 bash"
    );
}

#[test]
fn batch_progress_spans_show_multiple_running_subcalls() {
    let mut spans = Vec::new();

    append_batch_progress_spans(
        &mut spans,
        rgb(120, 130, 140),
        Some(&crate::bus::BatchProgress {
            session_id: "s".to_string(),
            tool_call_id: "tc".to_string(),
            total: 3,
            completed: 0,
            last_completed: None,
            running: vec![
                crate::message::ToolCall {
                    id: "batch-2-grep".to_string(),
                    name: "grep".to_string(),
                    input: serde_json::json!({"pattern": "foo", "path": "src"}),
                    intent: None,
                    thought_signature: None,
                },
                crate::message::ToolCall {
                    id: "batch-1-bash".to_string(),
                    name: "bash".to_string(),
                    input: serde_json::json!({"command": "cargo build --release --workspace"}),
                    intent: None,
                    thought_signature: None,
                },
                crate::message::ToolCall {
                    id: "batch-3-read".to_string(),
                    name: "read".to_string(),
                    input: serde_json::json!({"file_path": "README.md"}),
                    intent: None,
                    thought_signature: None,
                },
            ],
            subcalls: Vec::new(),
        }),
        Some(3),
    );

    assert_eq!(
        joined(&spans),
        " · 0/3 done ░░░░░░░░░░   0% · running: #1 bash +2"
    );
}

#[test]
fn connection_phase_waiting_label_is_generic_response_wait() {
    assert_eq!(
        connection_phase_label(&ConnectionPhase::WaitingForResponse),
        "waiting for response"
    );
}

#[test]
fn streaming_liveness_label_shows_quiet_stream_warning_before_message_end() {
    assert_eq!(
        streaming_liveness_label("4.2s".to_string(), Some(3.4), false),
        "(quiet 3s) · 4.2s"
    );
    assert_eq!(
        streaming_liveness_label("12.0s".to_string(), Some(12.1), false),
        "(idle 12s) · 12.0s"
    );
    // Past the stall threshold the warning escalates with a ⚠ marker.
    assert_eq!(
        streaming_liveness_label("20.0s".to_string(), Some(16.2), false),
        "⚠ stalled 16s · 20.0s"
    );
}

#[test]
fn streaming_liveness_label_suppresses_quiet_stream_warning_after_message_end() {
    assert_eq!(
        streaming_liveness_label("4.2s".to_string(), Some(3.4), true),
        "4.2s"
    );
    assert_eq!(
        streaming_liveness_label("12.0s".to_string(), Some(12.1), true),
        "12.0s"
    );
}

#[test]
fn streaming_status_spans_fit_tiny_terminal_widths() {
    for spinner in ["⠋", "🧠"] {
        for width in 0..=4 {
            let spans = streaming_status_spans(
                spinner,
                vec![StatusSegment::new(1, "finalizing", muted_text_color())],
                Some("+1 queued".to_string()),
                width,
            );
            let rendered = Line::from(spans);
            assert!(rendered.width() <= width);
            if width > 0 {
                assert!(!rendered.spans.is_empty());
            }
        }
    }
}

#[test]
fn streaming_status_spans_keep_spinner_while_finalizing() {
    let spans = streaming_status_spans(
        "⠋",
        vec![StatusSegment::new(2, "4.2s", muted_text_color())],
        Some("+1 queued".to_string()),
        80,
    );

    assert_eq!(spans[0].content.as_ref(), "⠋");
    assert_eq!(spans[1].content.as_ref(), " ");
    let joined = joined(&spans);
    assert_eq!(joined, "⠋ 4.2s · +1 queued");
}

#[test]
fn streaming_status_shortens_queued_prompt_before_dropping_it() {
    let spans = streaming_status_spans("⠋", Vec::new(), Some("+3 queued".to_string()), 4);
    assert_eq!(joined(&spans), "⠋ +3");
}

#[test]
fn streaming_status_spans_keep_spinner_after_message_end_while_finalizing() {
    let spans = streaming_status_spans(
        "⠋",
        vec![StatusSegment::new(2, "finalizing", muted_text_color())],
        None,
        80,
    );

    assert_eq!(spans[0].content.as_ref(), "⠋");
    let joined = joined(&spans);
    assert_eq!(joined, "⠋ finalizing");
}

/// On a narrow row the streaming status must degrade by priority instead
/// of clipping its tail: queued work survives after the core context reading,
/// while transport detail yields first.
#[test]
fn streaming_status_spans_drop_low_priority_segments_before_clipping() {
    let build = |width: usize| {
        streaming_status_spans(
            "⠋",
            vec![
                StatusSegment::new(1, "ctx=42%", muted_text_color()),
                StatusSegment::new(6, "localhost:8080", dim_color()),
            ],
            Some("+3 queued".to_string()),
            width,
        )
    };

    let wide = joined(&build(80));
    assert!(wide.contains("ctx=42%"), "{wide}");
    assert!(wide.contains("localhost:8080"), "{wide}");
    assert!(wide.contains("+3 queued"), "{wide}");

    // Just enough for the context reading and the queued count: the
    // transport detail must be the one that yields, and nothing may
    // overflow into an ellipsis clip.
    let narrow = build(24);
    let text = joined(&narrow);
    assert!(text.contains("ctx=42%"), "{text}");
    assert!(text.contains("+3 queued"), "{text}");
    assert!(!text.contains("localhost:8080"), "{text}");
    assert!(
        narrow
            .iter()
            .map(|span| unicode_width::UnicodeWidthStr::width(span.content.as_ref()))
            .sum::<usize>()
            <= 24,
        "{text}"
    );
}

#[test]
fn push_queued_suffix_appends_only_when_present() {
    let mut spans: Vec<Span<'static>> = Vec::new();
    push_queued_suffix(&mut spans, "");
    assert!(spans.is_empty(), "empty suffix should add no span");

    push_queued_suffix(&mut spans, " · +2 queued");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].content.as_ref(), " · +2 queued");
    assert_eq!(spans[0].style.fg, Some(queued_color()));
}

#[test]
fn display_connection_type_uses_reader_friendly_labels() {
    assert_eq!(display_connection_type("https/sse"), "https");
    assert_eq!(
        display_connection_type("websocket/persistent-fresh"),
        "websocket"
    );
    assert_eq!(
        display_connection_type("websocket/persistent-reuse"),
        "existing websocket"
    );
}

#[test]
fn normalize_status_detail_uses_reader_friendly_labels() {
    assert_eq!(
        normalize_status_detail("fresh websocket").as_deref(),
        Some("opening websocket")
    );
    assert_eq!(
        normalize_status_detail("reusing websocket").as_deref(),
        Some("using existing websocket")
    );
    assert_eq!(
        normalize_status_detail("websocket healthcheck").as_deref(),
        Some("verifying websocket")
    );
    assert_eq!(
        normalize_status_detail("https fallback").as_deref(),
        Some("using https fallback")
    );
}

#[test]
fn collect_transport_context_labels_dedupes_overlapping_transport_text() {
    assert_eq!(
        collect_transport_context_labels(
            normalize_status_detail("reusing websocket"),
            Some(display_connection_type("websocket/persistent-reuse")),
            Some("OpenRouter".to_string())
        ),
        vec![
            "using existing websocket".to_string(),
            "via OpenRouter".to_string()
        ]
    );

    assert_eq!(
        collect_transport_context_labels(
            normalize_status_detail("https fallback"),
            Some(display_connection_type("https/sse")),
            None,
        ),
        vec!["using https fallback".to_string()]
    );
}

#[test]
fn composer_mode_detects_shell_input_before_commands() {
    assert_eq!(
        composer_mode(" ! cargo test ", false),
        ComposerMode::ShellLocal
    );
    assert_eq!(
        composer_mode("! cargo test", true),
        ComposerMode::ShellRemote
    );
    assert_eq!(composer_mode(" /help", false), ComposerMode::SlashCommand);
    assert_eq!(composer_mode("hello", false), ComposerMode::Chat);
    assert_eq!(composer_mode(" /usr/bin/env", false), ComposerMode::Chat);
    assert_eq!(composer_mode("/c/Users/me", true), ComposerMode::Chat);
}

#[test]
fn shell_mode_hint_reflects_execution_target() {
    // The hint is glyph-prefixed so the mode is recognizable at a glance,
    // and it must name where the command actually runs.
    assert_eq!(
        shell_mode_hint(ComposerMode::ShellLocal),
        Some("  ⚙ Shell mode · Enter runs this command on your machine")
    );
    assert_eq!(
        shell_mode_hint(ComposerMode::ShellRemote),
        Some("  ⚙ Shell mode · Enter runs this command on the connected server")
    );
    assert_eq!(shell_mode_hint(ComposerMode::Chat), None);
}

#[test]
fn empty_composer_placeholder_fits_narrow_widths() {
    assert_eq!(
        empty_composer_placeholder(80),
        "Ask about your project or describe a task"
    );
    assert_eq!(empty_composer_placeholder(14), "Type a message");
    for width in 0..=80 {
        let placeholder = empty_composer_placeholder(width);
        assert!(
            unicode_width::UnicodeWidthStr::width(placeholder) <= width,
            "placeholder {placeholder:?} exceeds {width} columns"
        );
    }
    assert!(empty_composer_placeholder(0).is_empty());
}

/// The shell color must read as a deliberate accent, distinct from the
/// default composer text. Asserting the semantic property (not one exact
/// RGB triple) keeps the test meaningful when the palette is retuned.
#[test]
fn shell_mode_color_is_distinct() {
    let shell = as_rgb_triple(shell_mode_color());
    let text = as_rgb_triple(rgb(180, 180, 190));
    let distance = (shell.0 as f32 - text.0 as f32).powi(2)
        + (shell.1 as f32 - text.1 as f32).powi(2)
        + (shell.2 as f32 - text.2 as f32).powi(2);
    assert!(
        distance.sqrt() > 40.0,
        "shell color {shell:?} is too close to composer text {text:?}"
    );
    // It is a green: shell mode reads as "terminal", not as an error.
    assert!(
        shell.1 > shell.0 && shell.1 > shell.2,
        "shell color {shell:?} should read green"
    );
}

#[test]
fn normalize_repaint_sensitive_notice_text_drops_warning_variation_selector() {
    assert_eq!(
        normalize_repaint_sensitive_notice_text("⚠️ File activity: read lines 1-9"),
        "⚠ File activity: read lines 1-9"
    );
    assert_eq!(
        normalize_repaint_sensitive_notice_text("all clear"),
        "all clear"
    );
}

#[test]
fn normalize_repaint_sensitive_notice_text_strips_terminal_escapes() {
    // The regression that motivated this: a paste notice used to embed a
    // raw SGR sequence, and ratatui — which has no escape parser — drew the
    // escape itself as text.
    let raw = "\u{1b}[38;2;90;200;130mPasted 12 lines (3.0 KB)\u{1b}[0m";
    let clean = normalize_repaint_sensitive_notice_text(raw);
    assert_eq!(clean, "Pasted 12 lines (3.0 KB)");
    assert!(!clean.contains('\u{1b}'));

    // OSC hyperlinks, DCS, and 8-bit CSI forms all have to go too.
    for raw in [
        "\u{1b}]8;;https://example.com\u{7}link\u{1b}]8;;\u{7}",
        "\u{9b}31mred",
        "\u{1b}Pignored\u{1b}\\done",
    ] {
        let clean = normalize_repaint_sensitive_notice_text(raw);
        assert!(
            !clean.contains('\u{1b}') && !clean.contains('\u{9b}'),
            "escape survived: {raw:?} -> {clean:?}"
        );
    }
}

#[test]
fn normalize_repaint_sensitive_notice_text_folds_newlines() {
    // Notices render on one status row; an embedded newline would clip
    // everything after it with no visual indication that it was there.
    let clean = normalize_repaint_sensitive_notice_text("first\r\nsecond");
    assert_eq!(clean, "first  second");
    assert!(!clean.contains('\n') && !clean.contains('\r'));
}

#[test]
fn status_notices_keep_controls_out_of_terminal_cells() {
    assert_eq!(
        normalize_repaint_sensitive_notice_text("工具\tready\u{0008}\u{0007}\u{007f}"),
        "工具 ready"
    );
}

#[test]
fn normalize_repaint_sensitive_notice_text_preserves_ordinary_text() {
    // Stripping must not eat content the user actually meant to see.
    for text in [
        "Login: waiting...",
        "Copied selection",
        "Fast mode: on",
        "Account: switched to work",
        "model=claude-opus-4-5 (1,204 tokens in / 88 out)",
        "emoji stays: 🚀",
    ] {
        assert_eq!(normalize_repaint_sensitive_notice_text(text), text);
    }
}

#[test]
fn editing_an_unshared_layout_retains_prefix_rows_and_refreshes_copy_data() {
    let prefix = "unchanged line\n".repeat(50);
    let initial = format!("{prefix}cafè");
    let rows = wrap_input_segments(&initial, 20);
    let first_row = rows[0].text.as_ptr();
    let old_copy = input_copy_snapshot(&initial, &rows);
    drop(rows);
    for suffix in ["café", "café\u{301}", "👩‍💻", "界\r\nnext", ""] {
        let edited = format!("{prefix}{suffix}");
        let rows = wrap_input_segments(&edited, 20);
        assert_eq!(first_row, rows[0].text.as_ptr());
        assert_eq!(*rows, reference_input_segments(&edited, 20));
        let copy = input_copy_snapshot(&edited, &rows);
        assert_eq!(copy.raw_plain_lines.join("\n"), edited);
        assert_eq!(old_copy.raw_plain_lines.join("\n"), initial);
    }
}

#[test]
fn context_meter_fills_proportionally_and_clamps() {
    assert_eq!(
        context_meter(0, 200_000),
        "\u{25b1}\u{25b1}\u{25b1}\u{25b1}\u{25b1}"
    );
    assert_eq!(
        context_meter(84_000, 200_000),
        "\u{25b0}\u{25b0}\u{25b1}\u{25b1}\u{25b1}"
    );
    assert_eq!(
        context_meter(200_000, 200_000),
        "\u{25b0}\u{25b0}\u{25b0}\u{25b0}\u{25b0}"
    );
    // Over-limit clamps to full; the exact percentage still shows overage.
    assert_eq!(
        context_meter(400_000, 200_000),
        "\u{25b0}\u{25b0}\u{25b0}\u{25b0}\u{25b0}"
    );
    assert_eq!(
        context_meter(10, 0),
        "\u{25b1}\u{25b1}\u{25b1}\u{25b1}\u{25b1}"
    );
}
