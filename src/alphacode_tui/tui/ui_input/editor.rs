//! Editor.
use super::*;

pub(super) struct ComposerColumns {
    pub(super) prompt: &'static str,
    pub(super) caret_color: Color,
    pub(super) indicator: Option<(&'static str, Color)>,
    pub(super) editor_width: u16,
    pub(super) text_width: u16,
    pub(super) line_width: usize,
}

impl ComposerColumns {
    pub(super) fn new(app: &dyn TuiState, mode: ComposerMode, width: u16) -> Self {
        let (prompt, caret_color) = input_prompt(mode);
        let prompt = match width {
            0..=3 => "",
            4 => prompt.trim_end(),
            _ => prompt,
        };
        let prompt_width = unicode_width::UnicodeWidthStr::width(prompt);
        let (icon, color) = send_mode_indicator(app, mode);
        let indicator_width = unicode_width::UnicodeWidthStr::width(icon) + 1;
        let indicator = (!icon.is_empty()
            && usize::from(width) >= prompt_width + indicator_width + 3)
            .then_some((icon, color));
        let editor_width = width
            - if indicator.is_some() {
                indicator_width as u16
            } else {
                0
            };
        // Keep the insertion cell outside the Paragraph's alignment area.
        // Centering can put all of a row's single spare cell on the left.
        let text_width = editor_width - u16::from(editor_width >= 3);
        let line_width = usize::from(text_width).saturating_sub(prompt_width);
        Self {
            prompt,
            caret_color,
            indicator,
            editor_width,
            text_width,
            line_width,
        }
    }
}

/// Paint the active-work ribbon into the composer's top border row while a
/// turn is running: what the agent is doing right now (current tool, batch
/// fan-out progress, queued prompts). It reuses the border row the rounded
/// frame already owns, drawn as an embedded title in the manner of a modern
/// app window, so the transcript never shifts when work starts or ends.
///
/// Glyphs are CP437-safe (`►`, `•`, `·`) per the project's console-font
/// policy.
pub(super) fn draw_active_work_border_title(
    frame: &mut Frame,
    app: &dyn TuiState,
    frame_area: Rect,
) -> bool {
    if frame_area.width < 16 {
        return false;
    }
    let mut tasks = app.active_work_tasks();
    if tasks.is_empty() {
        return false;
    }
    tasks.truncate(3);
    fn state_style(state: &str) -> ratatui::style::Style {
        use crate::alphacode_tui::tui::brand_ux::BrandTheme;
        match state {
            "running" => Style::default().fg(BrandTheme::tool()),
            "queued" => Style::default().fg(BrandTheme::warning()),
            "info" => Style::default()
                .fg(BrandTheme::dim_bright())
                .add_modifier(Modifier::ITALIC),
            _ => Style::default().fg(BrandTheme::info()),
        }
    }

    fn state_marker(state: &str) -> &'static str {
        match state {
            "running" => "\u{25BA} ", // ►
            "info" => "",
            _ => "\u{2022} ", // •
        }
    }

    let budget = usize::from(frame_area.width.saturating_sub(6));
    let mut spans = Vec::new();
    for (index, (label, state)) in tasks.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(BrandTheme::dim())));
        }
        spans.push(Span::styled(
            format!(
                "{}{}",
                state_marker(state),
                normalize_repaint_sensitive_notice_text(label)
            ),
            state_style(state),
        ));
    }
    let line =
        super::super::box_utils::truncate_line_with_ellipsis_to_width(&Line::from(spans), budget);
    frame.render_widget(
        Paragraph::new(line),
        Rect::new(
            frame_area.x.saturating_add(3),
            frame_area.y,
            budget as u16,
            1,
        ),
    );
    true
}

pub(in crate::alphacode_tui::tui::ui) fn draw_input(
    frame: &mut Frame,
    app: &dyn TuiState,
    area: Rect,
    _next_prompt: usize,
    debug_capture: &mut Option<FrameCaptureBuilder>,
) -> Option<Position> {
    let input_text = app.input();
    let cursor_pos = app.cursor_pos();

    // The rounded frame owns the outer rows/columns; all line geometry, the
    // cursor and the copy-selection snapshot below live in the interior.
    let frame_area = area;
    let area = composer_inner_area(area);

    let mode = composer_mode(input_text, app.is_remote_mode());
    let columns = ComposerColumns::new(app, mode, area.width);
    let indicator_area = area;
    let editor_right = area.x.saturating_add(columns.editor_width);
    let area = Rect {
        width: columns.text_width,
        ..area
    };
    let prompt_char = columns.prompt;
    let prompt_len = unicode_width::UnicodeWidthStr::width(prompt_char);
    let caret_color = columns.caret_color;
    let line_width = columns.line_width;
    // Command suggestions render later as an overlay pass
    // (`draw_command_suggestions_overlay`), never inline: they must not shift
    // the input rows or anything below them.
    let history_search_open = app.prompt_history_search_cursor().is_some();
    let suggestions = app.command_suggestions();
    let has_suggestions = command_suggestions_active(app, &suggestions);

    if line_width == 0 || area.height == 0 {
        return None;
    }

    // The wrapped segments are needed twice this frame — for the rendered rows
    // and for the copy-selection snapshot — so they are computed once here.
    let wrapped_segments = wrap_input_segments(input_text, line_width);

    let (cursor_line, _logical_cursor_col) =
        input_cursor_location(input_text, cursor_pos, &wrapped_segments);
    let cursor_col = wrapped_segments
        .get(cursor_line)
        .map_or(0, |segment| rendered_input_cursor_col(segment, cursor_pos));

    let mut lines: Vec<Line> = Vec::new();
    let mut hint_line: Option<String> = None;
    if has_suggestions {
        // Overlay pass owns the palette rows; no inline hint line competes
        // with it.
    } else if area.height > 1
        && let Some(shell_hint) = shell_mode_hint(mode)
    {
        let compact_hint = compact_shell_mode_hint(mode).unwrap_or(shell_hint);
        let visible_hint = if unicode_width::UnicodeWidthStr::width(shell_hint) > line_width {
            compact_hint
        } else {
            shell_hint
        };
        hint_line = Some(visible_hint.trim().to_string());
        let mut line = truncate_line_with_ellipsis(Line::from(visible_hint), line_width);
        line.style = Style::default().fg(BrandTheme::success());
        lines.push(line);
    } else if area.height > 1 && app.next_prompt_new_session_armed() {
        let hint = "  \u{2197} Next prompt opens a new session";
        hint_line = Some(hint.trim().to_string());
        let mut line = truncate_line_with_ellipsis(Line::from(hint), line_width);
        line.style = Style::default()
            .fg(BrandTheme::info())
            .add_modifier(Modifier::ITALIC);
        lines.push(line);
    }

    if let Some(capture) = debug_capture {
        capture.rendered_text.input_area = input_text.to_string();
        if let Some(hint) = &hint_line {
            capture.rendered_text.input_hint = Some(hint.clone());
        }
    }

    let suggestions_offset = lines.len();
    let total_input_lines = wrapped_segments.len();
    let visible_height = area.height as usize;

    // Scroll offset for the input. We do NOT render an internal
    // scrollbar here: the chat viewport's main scrollbar (rendered
    // by `ui_viewport::render_messages_with_scrollbar`) is the ONE
    // scroll control the user sees. The input's only job is to keep
    // the cursor on screen.
    //
    // Keep the cursor visible even when it moves up into a long draft.
    let scroll_offset = input_scroll_offset(
        total_input_lines,
        suggestions_offset,
        visible_height,
        cursor_line,
    );

    let empty_placeholder = input_text
        .is_empty()
        .then(|| empty_composer_placeholder(line_width));
    for (idx, segment) in wrapped_segments
        .iter()
        .enumerate()
        .skip(scroll_offset)
        .take(visible_height.saturating_sub(suggestions_offset))
    {
        lines.push(input_segment_line(
            segment,
            idx,
            "",
            prompt_char,
            caret_color,
            prompt_len,
            empty_placeholder,
        ));
    }
    let visible_input_rows = lines.len().saturating_sub(suggestions_offset);

    let centered = app.centered_mode();

    // Register the composer's visible rows with the shared copy-selection
    // machinery so mouse drags can select and copy the text being typed
    // (issue #430). The prompt prefix / continuation indent is excluded via
    // per-row left margins, so hit-testing and the copied text only ever
    // cover the typed text, never the prompt decoration.
    if visible_input_rows > 0 {
        let copy_data = input_copy_snapshot(input_text, &wrapped_segments);
        let left_margins: Vec<u16> = (0..visible_input_rows)
            .map(|rel| {
                let abs = scroll_offset + rel;
                let text_width = wrapped_segments
                    .get(abs)
                    .map(rendered_segment_display_width)
                    .unwrap_or(0);
                let _ = text_width;
                let mut margin = prompt_len;
                if centered {
                    let row_width = if let Some(placeholder) = empty_placeholder {
                        prompt_len + unicode_width::UnicodeWidthStr::width(placeholder)
                    } else {
                        prompt_len + wrapped_segments[scroll_offset + rel].display_width
                    };
                    margin += usize::from(centered_line_offset(
                        area.width,
                        u16::try_from(row_width).unwrap_or(u16::MAX),
                    ));
                }
                margin.min(area.width as usize) as u16
            })
            .collect();
        let input_rows_area = Rect::new(
            area.x,
            area.y.saturating_add(suggestions_offset as u16),
            columns.editor_width,
            visible_input_rows as u16,
        );
        super::super::record_input_copy_snapshot(
            copy_data,
            scroll_offset,
            scroll_offset + visible_input_rows,
            input_rows_area,
            &left_margins,
        );
    }

    // Highlight an active copy selection over the composer text, mirroring the
    // chat/side-pane selection rendering. Columns are selection-space (typed
    // text only), so shift them right by the prompt width for display.
    if let Some(range) = app.copy_selection_range().filter(|range| {
        range.start.pane == crate::alphacode_tui::tui::CopySelectionPane::Input
            && range.end.pane == crate::alphacode_tui::tui::CopySelectionPane::Input
    }) {
        let (start, end) = if (range.start.abs_line, range.start.column)
            <= (range.end.abs_line, range.end.column)
        {
            (range.start, range.end)
        } else {
            (range.end, range.start)
        };
        for rel in 0..visible_input_rows {
            let abs = scroll_offset + rel;
            if abs < start.abs_line || abs > end.abs_line {
                continue;
            }
            if let Some(line) = lines.get_mut(suggestions_offset + rel) {
                let start_col = if abs == start.abs_line {
                    prompt_len + start.column
                } else {
                    prompt_len
                };
                let end_col = if abs == end.abs_line {
                    prompt_len + end.column
                } else {
                    line.width()
                };
                *line = highlight_line_selection(line, start_col, end_col);
            }
        }
    }

    // Paint the keyboard text selection over the composer text. The range is
    // a byte range in the draft; the rendered rows are wrapped segments, so
    // the range is mapped through the segment grapheme spans and then into
    // display columns. The style matches the mouse-driven copy selection so
    // both ways of selecting look identical.
    if let Some((sel_start, sel_end)) = app.input_selection_range() {
        // A live mouse copy-selection owns the highlight while it is active;
        // painting both at once would fight over the same cells.
        let mouse_selection_active = app.copy_selection_range().is_some_and(|range| {
            range.start.pane == crate::alphacode_tui::tui::CopySelectionPane::Input
                && range.end.pane == crate::alphacode_tui::tui::CopySelectionPane::Input
        });
        if !mouse_selection_active {
            for rel in 0..visible_input_rows {
                let abs = scroll_offset + rel;
                let Some(segment) = wrapped_segments.get(abs) else {
                    continue;
                };
                // Resolve only the visible row using its cached byte offset.
                if sel_end <= segment.start_byte || sel_start >= segment.end_byte {
                    continue;
                }
                let Some(line) = lines.get_mut(suggestions_offset + rel) else {
                    continue;
                };
                let local_selection = sel_start.saturating_sub(segment.start_byte)
                    ..sel_end
                        .saturating_sub(segment.start_byte)
                        .min(segment.text.len());
                if crate::alphacode_render_core::contains_rtl(&segment.text) {
                    let ranges = crate::alphacode_render_core::bidi::visual_selection_ranges(
                        &segment.text,
                        local_selection,
                    );
                    *line = highlight_line_selection_ranges(
                        line,
                        ranges
                            .into_iter()
                            .map(|range| prompt_len + range.start..prompt_len + range.end),
                    );
                } else if let Some((start_col, end_col)) =
                    rendered_input_selection_cols(segment, sel_start, sel_end)
                {
                    *line = highlight_line_selection(
                        line,
                        prompt_len + start_col,
                        prompt_len + end_col,
                    );
                }
            }
        }
    }

    // Preview is painted separately from the draft after selection painting,
    // so it is never copied, selected, or included in centering geometry.
    let side_pane_focused = app.diff_pane_focus() || app.diagram_focus();
    let composer_focused = !side_pane_focused && !history_search_open;
    let cursor_row_rendered_width = wrapped_segments
        .get(cursor_line)
        .map_or(0, rendered_segment_display_width);
    let history_preview = if composer_focused
        && !has_suggestions
        && !mode.is_shell()
        && !app.is_processing()
        && cursor_col < line_width
        && cursor_pos == input_text.len()
        && cursor_col == cursor_row_rendered_width
        && app.copy_selection_range().is_none()
        && app.input_selection_range().is_none()
        && lines
            .get(suggestions_offset + cursor_line.saturating_sub(scroll_offset))
            .is_some()
    {
        app.input_history_completion_suffix(line_width.saturating_sub(cursor_col))
    } else {
        None
    };

    // Rounded frame: walls first, then the paragraph paints its rows into the
    // interior so text and hints never ride on the border cells. Static (not
    // animated): the idle-animation partial repaint only patches animated rows
    // and would freeze a breathing border mid-breath between full frames.
    frame.render_widget(
        composer_frame_block(app.is_processing(), composer_focused),
        frame_area,
    );
    // Active-work ribbon paints the live task summary into the top border row
    // while a turn runs; drawn after the block so it owns those border cells.
    let has_work_title = draw_active_work_border_title(frame, app, frame_area);
    if !has_work_title {
        let label = match mode {
            ComposerMode::Chat if side_pane_focused => " Message · Esc to focus ",
            ComposerMode::Chat if app.next_prompt_new_session_armed() => " New chat ",
            ComposerMode::Chat => " Message ",
            ComposerMode::SlashCommand => " Command ",
            ComposerMode::ShellLocal => " Local shell ",
            ComposerMode::ShellRemote => " Server shell ",
        };
        let budget = usize::from(frame_area.width.saturating_sub(6));
        let label_width = unicode_width::UnicodeWidthStr::width(label);
        if label_width <= budget {
            frame.render_widget(
                Paragraph::new(label).style(
                    Style::default()
                        .fg(caret_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Rect::new(frame_area.x + 3, frame_area.y, label_width as u16, 1),
            );
        }
    }
    let guidance = if history_search_open {
        composer_chrome::Guidance::History
    } else if side_pane_focused {
        composer_chrome::Guidance::SidePane
    } else if has_suggestions {
        composer_chrome::Guidance::Suggestions(suggestion_enter_action(app, &suggestions))
    } else {
        composer_chrome::Guidance::Draft {
            mode,
            history_preview: history_preview.is_some(),
        }
    };
    composer_chrome::draw_footer(
        frame,
        app,
        guidance,
        frame_area,
        scroll_offset..scroll_offset + visible_input_rows,
        total_input_lines,
    );

    let cursor_screen_line = cursor_line.saturating_sub(scroll_offset) + suggestions_offset;
    let cursor_y = area.y + (cursor_screen_line as u16).min(area.height.saturating_sub(1));

    let cursor_offset = if centered {
        let actual_line_width = if lines.get(cursor_screen_line).is_some() {
            prompt_len
                + empty_placeholder.map_or_else(
                    || {
                        wrapped_segments
                            .get(cursor_line)
                            .map_or(0, rendered_segment_display_width)
                    },
                    unicode_width::UnicodeWidthStr::width,
                )
        } else {
            prompt_len
        };
        let center_offset = usize::from(centered_line_offset(
            area.width,
            actual_line_width.min(usize::from(u16::MAX)) as u16,
        ));
        center_offset + prompt_len + cursor_col
    } else {
        prompt_len + cursor_col
    };

    if centered {
        for line in &mut lines {
            line.alignment = Some(Alignment::Center);
        }
    }
    frame.render_widget(Paragraph::new(lines), area);

    let cursor = Position::new(
        area.x
            .saturating_add(u16::try_from(cursor_offset).unwrap_or(u16::MAX))
            .min(editor_right.saturating_sub(1)),
        cursor_y.min(area.bottom().saturating_sub(1)),
    );
    // Ghost text is a separate paint layer, not part of the editable Line.
    // It must never recenter the draft or change click/copy/caret geometry.
    if let Some(suffix) = history_preview {
        let preview_width = editor_right.saturating_sub(cursor.x);
        frame.render_widget(
            Paragraph::new(suffix.replace('\t', "⇥")).style(
                Style::default()
                    .fg(dim_color())
                    .add_modifier(Modifier::ITALIC),
            ),
            Rect::new(cursor.x, cursor.y, preview_width, 1),
        );
    }
    draw_send_mode_indicator(frame, columns.indicator, indicator_area);
    composer_focused.then(|| {
        frame.set_cursor_position(cursor);
        cursor
    })
}

pub(super) fn send_mode_indicator(app: &dyn TuiState, mode: ComposerMode) -> (&'static str, Color) {
    if mode.is_shell() {
        ("$", shell_mode_color())
    } else if app.next_prompt_new_session_armed() {
        ("↗", info_color())
    } else {
        ("", asap_color())
    }
}

pub(super) fn draw_send_mode_indicator(
    frame: &mut Frame,
    indicator: Option<(&'static str, Color)>,
    area: Rect,
) {
    let Some((icon, color)) = indicator else {
        return;
    };
    let indicator_area = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(1),
        width: area.width,
        height: 1,
    };

    let line = Line::from(Span::styled(icon, Style::default().fg(color)));
    let paragraph = Paragraph::new(line).alignment(Alignment::Right);
    frame.render_widget(paragraph, indicator_area);
}
