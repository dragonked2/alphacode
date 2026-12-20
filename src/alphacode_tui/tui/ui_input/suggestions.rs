//! Suggestions.
use super::*;
use unicode_width::UnicodeWidthStr;

pub(crate) fn command_suggestion_window_start(selected: usize, suggestion_count: usize) -> usize {
    if suggestion_count <= app::COMMAND_SUGGESTION_VISIBLE_LIMIT {
        0
    } else {
        selected
            .saturating_add(1)
            .saturating_sub(app::COMMAND_SUGGESTION_VISIBLE_LIMIT)
            .min(suggestion_count.saturating_sub(app::COMMAND_SUGGESTION_VISIBLE_LIMIT))
    }
}

/// Where the command-suggestion popover should render, given the input chunk.
///
/// Suggestions are an overlay: they never participate in the vertical layout,
/// so opening the palette never moves the transcript, the status line, or the
/// pinned footer. Preferred position is directly below the input (over blank
/// rows / the pinned footer); when the input sits at the bottom of the screen
/// the popover flips above the input, covering the last transcript rows
/// instead of reflowing them.
pub(crate) fn command_suggestions_overlay_rect(
    input_area: Rect,
    line_count: u16,
    frame_area: Rect,
) -> Option<Rect> {
    let input_area = input_area.intersection(frame_area);
    if line_count == 0 || input_area.width == 0 || input_area.height == 0 {
        return None;
    }
    let below_start = input_area.y.saturating_add(input_area.height);
    let space_below = frame_area.bottom().saturating_sub(below_start);
    if space_below >= line_count {
        return Some(Rect::new(
            input_area.x,
            below_start,
            input_area.width,
            line_count,
        ));
    }
    let space_above = input_area.y.saturating_sub(frame_area.y);
    let above_rows = line_count.min(space_above);
    if above_rows >= line_count.min(space_below.max(1)) && above_rows > 0 {
        return Some(Rect::new(
            input_area.x,
            input_area.y - above_rows,
            input_area.width,
            above_rows,
        ));
    }
    if space_below > 0 {
        return Some(Rect::new(
            input_area.x,
            below_start,
            input_area.width,
            space_below,
        ));
    }
    None
}

/// Whether the command palette is active for the current composer state.
pub(super) fn command_suggestions_active(
    app: &dyn TuiState,
    suggestions: &[(String, &'static str)],
) -> bool {
    if suggestions.is_empty() {
        return false;
    }
    // An `@`-mention is an explicit composer mode, like a slash command: the
    // path palette stays usable while a turn runs, because a queued prompt
    // can still reference a file.
    if app.has_active_mention() {
        return true;
    }
    let mode = composer_mode(app.input(), app.is_remote_mode());
    matches!(mode, ComposerMode::SlashCommand | ComposerMode::Chat)
        && (matches!(mode, ComposerMode::SlashCommand) || !app.is_processing())
}

/// Keep the selected command visible when a small terminal cannot fit the
/// whole palette. The keyboard hint gets the last row whenever there is room.
pub(super) fn fit_command_suggestion_lines_to_height(
    mut lines: Vec<Line<'static>>,
    max_height: usize,
) -> Vec<Line<'static>> {
    if lines.len() <= max_height || max_height == 0 {
        lines.truncate(max_height);
        return lines;
    }

    let footer = lines.pop();
    let footer_rows = usize::from(max_height > 1);
    let content_height = max_height.saturating_sub(footer_rows);
    let selected = lines.iter().position(|line| {
        line.spans
            .first()
            .is_some_and(|span| span.content.as_ref().starts_with('▸'))
    });
    let max_start = lines.len().saturating_sub(content_height);
    let start = selected
        .unwrap_or(0)
        .saturating_sub(content_height.saturating_sub(1))
        .min(max_start);
    let visible: Vec<Line<'static>> = lines.into_iter().skip(start).take(content_height).collect();
    let mut fitted = visible;
    if footer_rows > 0
        && let Some(footer) = footer
    {
        fitted.push(footer);
    }
    fitted
}

/// Request the menu rectangle for the chrome we will actually draw.
///
/// A framed menu needs two extra rows for its border, an unframed one needs
/// none. Asking for the bordered height and then drawing without borders would
/// leave two blank rows at the bottom of the overlay and could push a menu that
/// would have fit below the input into the flip-above branch instead. So this
/// tries the framed geometry first and falls back to the exact unframed height.
pub(super) fn input_menu_rect(
    input_area: Rect,
    frame_area: Rect,
    body_rows: u16,
) -> Option<(Rect, bool)> {
    let framed_rows = body_rows.saturating_add(2);
    if let Some(rect) = command_suggestions_overlay_rect(input_area, framed_rows, frame_area) {
        // The overlay rect may be clipped by the frame; only call it framed
        // when both border rows and usable inner columns actually survive.
        let inner = ratatui::widgets::Block::default()
            .borders(ratatui::widgets::Borders::ALL)
            .inner(rect);
        if rect.width >= 20 && rect.height >= 5 && inner.height >= body_rows {
            return Some((rect, true));
        }
    }
    command_suggestions_overlay_rect(input_area, body_rows, frame_area).map(|rect| (rect, false))
}

pub(super) fn draw_input_menu(
    frame: &mut Frame,
    input_area: Rect,
    title: &str,
    mut lines: Vec<Line<'static>>,
    query: Option<(&str, usize)>,
) {
    let body_rows = u16::try_from(lines.len() + usize::from(query.is_some())).unwrap_or(u16::MAX);
    let Some((rect, framed)) = input_menu_rect(input_area, frame.area(), body_rows) else {
        return;
    };
    let background = crate::alphacode_tui_style::theme::tool_bg_color();
    let mut block = ratatui::widgets::Block::default().style(Style::default().bg(background));
    if framed {
        let title = super::super::box_utils::truncate_line_with_ellipsis_to_width(
            &Line::from(format!(" {title} ")),
            usize::from(rect.width.saturating_sub(4)),
        );
        block = block
            .borders(ratatui::widgets::Borders::ALL)
            .border_type(crate::alphacode_tui_style::Radius::Card.to_border_type())
            .border_style(Style::default().fg(BrandTheme::accent()))
            .title(title.style(Style::default().fg(BrandTheme::accent()).bold()));
    }
    let content = block.inner(rect);
    let width = usize::from(content.width);
    let height = usize::from(content.height);
    lines = fit_command_suggestion_lines_to_height(
        lines,
        height.saturating_sub(usize::from(query.is_some())),
    );
    let query_cursor = query
        .filter(|_| width > 0 && height > 0)
        .map(|(query, cursor)| {
            let label = if width >= 26 {
                "History search  "
            } else if width >= 12 {
                "Find  "
            } else {
                ""
            };
            let cursor = super::super::super::core::snap_grapheme_caret(query, cursor);
            let cursor = normalize_repaint_sensitive_notice_text(&query[..cursor]).len();
            let query = normalize_repaint_sensitive_notice_text(query);
            let (before, after) = super::super::transcript_search_ui::fit_query_at_cursor(
                &query,
                cursor,
                width - label.len(),
            );
            let cursor_col = label.len() + unicode_width::UnicodeWidthStr::width(before.as_str());
            let header = Line::from(vec![
                Span::styled(label, Style::default().fg(BrandTheme::dim_bright())),
                Span::styled(before, Style::default().fg(BrandTheme::accent())),
                Span::styled(after, Style::default().fg(BrandTheme::accent())),
            ]);
            let cursor = Position::new(content.x + cursor_col as u16, content.y);
            lines.insert(0, header);
            cursor
        });
    let selection_bg = super::super::selection_highlight::selection_bg_for(None);
    lines = lines
        .into_iter()
        .map(|line| {
            let mut line = truncate_line_with_ellipsis(line, usize::from(content.width))
                .alignment(Alignment::Left);
            // Pad the selected row so its highlight is one continuous bar
            // across the menu instead of a few colored words. Done after
            // truncation because that is the first point where the painted
            // width of the row is final.
            if menu_row_is_selected(&line) {
                let painted = line.width();
                if let Some(padding) = usize::from(content.width).checked_sub(painted)
                    && padding > 0
                {
                    line.spans.push(Span::styled(
                        " ".repeat(padding),
                        Style::default().bg(selection_bg),
                    ));
                }
            }
            line
        })
        .collect();
    frame.render_widget(ratatui::widgets::Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), content);
    if let Some(cursor) = query_cursor {
        frame.set_cursor_position(cursor);
    }
}

/// Mark a menu row as the selected one: bold text on the selection surface.
///
/// The full-width bar is added later by [`draw_input_menu`], which is the first
/// place that knows the final inner width after truncation. Padding here would
/// be truncated away or, worse, turn into an ellipsis.
pub(super) fn selected_menu_row(mut line: Line<'static>) -> Line<'static> {
    let background = super::super::selection_highlight::selection_bg_for(None);
    line.style = line.style.bg(background).add_modifier(Modifier::BOLD);
    for span in &mut line.spans {
        span.style = span.style.bg(background);
    }
    line
}

/// True when `line` was produced by [`selected_menu_row`].
pub(super) fn menu_row_is_selected(line: &Line<'static>) -> bool {
    line.style.bg == Some(super::super::selection_highlight::selection_bg_for(None))
}

/// Draw the Ctrl+R reverse prompt-history search overlay. Reuses the
/// command-palette positioning: floats below (or above) the input without
/// reserving layout height. Shows the query line plus the match list with the
/// selected row highlighted.
pub(in crate::alphacode_tui::tui::ui) fn draw_prompt_history_search_overlay(
    frame: &mut Frame,
    app: &dyn TuiState,
    area: Rect,
) {
    let Some(view) = app.prompt_history_search() else {
        return;
    };
    const VISIBLE_LIMIT: usize = 8;

    let accent = Style::default().fg(BrandTheme::accent());
    let dim = Style::default().fg(BrandTheme::dim());
    let normal = Style::default().fg(BrandTheme::info());
    let selected = view.selected.min(view.matches.len().saturating_sub(1));
    let width = usize::from(area.intersection(frame.area()).width.saturating_sub(4));

    let mut lines: Vec<Line<'static>> = Vec::new();

    if view.matches.is_empty() {
        if view.query.trim().is_empty() {
            lines.push(Line::from(Span::styled("  Type to search prompts", dim)));
        } else {
            lines.push(Line::from(Span::styled("  No matching prompts", dim)));
        }
    } else {
        // Keep the selected row inside the visible window.
        let window_start = selected
            .saturating_sub(VISIBLE_LIMIT.saturating_sub(1))
            .min(
                view.matches
                    .len()
                    .saturating_sub(VISIBLE_LIMIT.min(view.matches.len())),
            );
        let visible = view
            .matches
            .iter()
            .enumerate()
            .skip(window_start)
            .take(VISIBLE_LIMIT);
        for (index, preview) in visible {
            let is_selected = index == selected;
            let marker = if is_selected { "▸ " } else { "  " };
            let style = if is_selected { accent } else { normal };
            let mut spans = vec![Span::styled(marker, style)];
            spans.extend(history_match_spans(preview, &view.query, width, style));
            let line = Line::from(spans);
            lines.push(if is_selected {
                selected_menu_row(line)
            } else {
                line
            });
        }
    }

    let hint = if view.matches.is_empty() {
        "  Esc close".to_owned()
    } else {
        format!(
            "  {}/{} · ↑↓ select · Enter insert · Esc close",
            selected + 1,
            view.matches.len()
        )
    };
    lines.push(Line::from(Span::styled(hint, dim)));
    let cursor = app
        .prompt_history_search_cursor()
        .unwrap_or(view.query.len());
    draw_input_menu(
        frame,
        area,
        "Prompt history",
        lines,
        Some((&view.query, cursor)),
    );
}

pub(super) fn history_match_spans(
    preview: &str,
    query: &str,
    width: usize,
    base: Style,
) -> Vec<Span<'static>> {
    use crate::alphacode_fuzzy::fuzzy_match_positions;
    use unicode_width::UnicodeWidthStr;

    let preview = normalize_repaint_sensitive_notice_text(preview);
    let query = query.trim();
    let mut positions = fuzzy_match_positions(query, &preview);
    if positions.is_empty() {
        positions.extend(
            query
                .split_whitespace()
                .flat_map(|word| fuzzy_match_positions(word, &preview)),
        );
        positions.sort_unstable();
        positions.dedup();
    }
    let Some(first_hit) = positions.first().copied() else {
        return vec![Span::styled(preview, base)];
    };
    let byte = preview
        .char_indices()
        .nth(first_hit)
        .map_or(0, |(byte, _)| byte);
    let anchor = super::super::super::core::snap_grapheme_caret(&preview, byte);
    let mut start = 0;
    let mut spans = Vec::new();
    if preview.width() > width && preview[..anchor].width() > width / 2 {
        start = anchor;
        let mut context = width / 4;
        for (byte, grapheme) in preview[..anchor].grapheme_indices(true).rev() {
            let Some(remaining) = context.checked_sub(grapheme.width()) else {
                break;
            };
            start = byte;
            context = remaining;
        }
        if start > 0 {
            spans.push(Span::styled("…", base));
        }
    }
    let offset = preview[..start].chars().count();
    let positions: Vec<_> = positions
        .into_iter()
        .filter_map(|position| position.checked_sub(offset))
        .collect();
    spans.extend(matched_position_spans(
        &preview[start..],
        &positions,
        base,
        Style::default()
            .fg(BrandTheme::accent())
            .underlined()
            .bold(),
    ));
    spans
}

/// Draw the command-suggestion popover as a late overlay pass.
///
/// Called after the chunked layout (and info widgets) have rendered so the
/// palette floats over existing rows instead of reserving layout height.
pub(in crate::alphacode_tui::tui::ui) fn draw_command_suggestions_overlay(
    frame: &mut Frame,
    app: &dyn TuiState,
    area: Rect,
) {
    if app.prompt_history_search_cursor().is_some() {
        return;
    }
    let suggestions = app.command_suggestions();
    if !command_suggestions_active(app, &suggestions) {
        return;
    }
    let lines =
        command_suggestion_lines(app, &suggestions, usize::from(area.width.saturating_sub(2)));
    let title = if app.has_active_mention() {
        "Files"
    } else {
        "Commands"
    };
    draw_input_menu(frame, area, title, lines, None);
}

pub(super) fn suggestion_enter_action(
    app: &dyn TuiState,
    suggestions: &[(String, &'static str)],
) -> &'static str {
    if app.has_active_mention() {
        "insert"
    } else if suggestions
        .get(
            app.command_suggestion_selected()
                .min(suggestions.len().saturating_sub(1)),
        )
        .is_some_and(|(cmd, _)| cmd == app.input().trim())
    {
        "run"
    } else {
        "complete"
    }
}

pub(super) fn command_suggestion_lines(
    app: &dyn TuiState,
    suggestions: &[(String, &'static str)],
    width: usize,
) -> Vec<Line<'static>> {
    // Highlight the characters of each command that the typed query matched.
    // We only highlight the command token itself (the part before the first
    // space), matched against the corresponding leading token of the input.
    let needle = command_suggestion_needle(app.input());
    let highlight = |cmd: &str, base: Style| -> Vec<Span<'static>> {
        highlight_command_spans(cmd, needle.as_deref(), base)
    };

    let mut lines = Vec::new();
    let accent_style = Style::default().fg(BrandTheme::accent());
    let selected_style = Style::default()
        .fg(BrandTheme::accent())
        .add_modifier(Modifier::BOLD);
    let unselected_style = Style::default().fg(BrandTheme::info());
    let desc_selected_style = Style::default().fg(BrandTheme::dim_bright());
    let desc_unselected_style = Style::default().fg(BrandTheme::dim_bright());

    if suggestions.len() == 1 {
        let (cmd, desc) = &suggestions[0];
        let mut spans = vec![Span::styled("▸ ", selected_style)];
        let command_width = unicode_width::UnicodeWidthStr::width(cmd.as_str());
        let label_budget = if command_width + 4 <= width {
            command_width
        } else {
            width.saturating_sub(2)
        };
        let command =
            truncate_line_with_ellipsis(Line::from(highlight(cmd, accent_style)), label_budget);
        spans.extend(command.spans);
        spans.push(Span::styled(format!("  {}", desc), desc_selected_style));
        lines.push(selected_menu_row(truncate_line_with_ellipsis(
            Line::from(spans),
            width,
        )));
    } else if !suggestions.is_empty() {
        let selected = app
            .command_suggestion_selected()
            .min(suggestions.len().saturating_sub(1));
        let window_start = command_suggestion_window_start(selected, suggestions.len());
        let limited: Vec<_> = suggestions
            .iter()
            .skip(window_start)
            .take(app::COMMAND_SUGGESTION_VISIBLE_LIMIT)
            .collect();
        let window_end = window_start + limited.len();
        let more_count = suggestions.len().saturating_sub(window_end);
        let selected_visible = selected.saturating_sub(window_start);

        // Align the descriptions in a column. A palette whose descriptions
        // start at a different column on every row is much harder to scan
        // than a table, and the palette is a *list of options* — the reader is
        // usually looking for the description, not the name.
        let label_width = limited
            .iter()
            .map(|(cmd, _)| unicode_width::UnicodeWidthStr::width(cmd.as_str()))
            .max()
            .unwrap_or(0)
            .min(width.saturating_sub(2));

        for (i, (cmd, desc)) in limited.iter().enumerate() {
            let is_selected = i == selected_visible;
            let command_style = if is_selected {
                selected_style
            } else {
                unselected_style
            };
            let description_style = if is_selected {
                desc_selected_style
            } else {
                desc_unselected_style
            };
            let mut row = vec![Span::styled(
                if is_selected { "▸ " } else { "  " },
                command_style,
            )];
            let command =
                truncate_line_with_ellipsis(Line::from(highlight(cmd, command_style)), label_width);
            let cmd_width = command.width();
            row.extend(command.spans);
            if cmd_width < label_width {
                row.push(Span::raw(" ".repeat(label_width - cmd_width)));
            }
            if label_width + 4 < width {
                row.push(Span::styled(format!("  {}", desc), description_style));
            }
            if i == 0 && window_start > 0 {
                row.push(Span::styled(
                    format!("  ↑{}", window_start),
                    Style::default().fg(BrandTheme::dim()),
                ));
            }
            if i + 1 == limited.len() && more_count > 0 {
                row.push(Span::styled(
                    format!("  +{} more", more_count),
                    Style::default().fg(BrandTheme::dim()),
                ));
            }
            let mut line = Line::from(row);
            if is_selected {
                line = selected_menu_row(line);
            }
            lines.push(line);
        }
    }
    if !suggestions.is_empty() {
        let selected = app
            .command_suggestion_selected()
            .min(suggestions.len().saturating_sub(1));
        let enter_action = suggestion_enter_action(app, suggestions);
        // When the list is longer than the visible window, say where the
        // selection sits. Without it the user has to count rows to know how
        // far through a hundred commands they are.
        let position_hint = (suggestions.len() > app::COMMAND_SUGGESTION_VISIBLE_LIMIT)
            .then(|| format!(" · {}/{}", selected + 1, suggestions.len()));
        let navigation_hint = if suggestions.len() > 1 {
            " · ↑↓ select · Tab complete"
        } else {
            " · Tab complete"
        };
        let full_hint = format!(
            "  Enter {enter_action}{navigation_hint} · Esc close{}",
            position_hint.as_deref().unwrap_or_default(),
        );
        let hint = if full_hint.width() <= width {
            full_hint
        } else {
            let compact = if suggestions.len() > 1 {
                format!("  Enter {enter_action} · ↑↓ · Tab · Esc")
            } else {
                format!("  Enter {enter_action} · Tab · Esc")
            };
            if compact.width() <= width {
                compact
            } else if format!("  Enter {enter_action}").width() <= width {
                format!("  Enter {enter_action}")
            } else {
                "  Enter".to_string()
            }
        };
        lines.push(Line::from(Span::styled(
            hint,
            Style::default().fg(BrandTheme::dim()),
        )));
    }
    lines
        .into_iter()
        .map(|line| truncate_line_with_ellipsis(line, width))
        .collect()
}

/// Extract the slash-command portion of the typed input that should be matched
/// against suggestion command tokens for highlighting purposes.
pub(super) fn command_suggestion_needle(input: &str) -> Option<String> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Build spans for a suggestion command, recoloring the characters that the
/// fuzzy matcher aligned with the typed query. Falls back to a single
/// unhighlighted span when there is nothing (useful) to highlight.
pub(super) fn highlight_command_spans(
    cmd: &str,
    needle: Option<&str>,
    base: Style,
) -> Vec<Span<'static>> {
    let positions: Vec<usize> = match needle {
        Some(n) if !n.is_empty() && n != "/" => {
            let mut positions = crate::alphacode_tui::tui::fuzzy::fuzzy_match_positions(n, cmd);
            // The leading '/' of a command token is structurally part of the
            // decoration, never part of the matched keyword — render it dimmed
            // like the rest of the command chrome, not brightened.
            positions.retain(|pos| *pos != 0);
            positions
        }
        _ => Vec::new(),
    };
    if positions.is_empty() {
        return vec![Span::styled(cmd.to_string(), base)];
    }

    // Recolor (rather than underline) the matched characters so they stay in
    // the command palette's own hue: matched chars are a brighter version of
    // the line's base color, while unmatched chars are dimmed so the match
    // visually pops.
    let highlight_style = base
        .fg(brighten_command_color(base.fg))
        .add_modifier(Modifier::BOLD);
    let rest_style = base.fg(dim_command_color(base.fg));
    matched_position_spans(cmd, &positions, rest_style, highlight_style)
}

/// Keep a styled run on grapheme boundaries even when the scorer matches
/// individual Unicode scalars within one glyph.
pub(super) fn matched_position_spans(
    text: &str,
    positions: &[usize],
    rest_style: Style,
    highlight_style: Style,
) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut char_start = 0;
    let mut run_start = 0;
    let mut run_style = rest_style;
    for (byte, grapheme) in text.grapheme_indices(true) {
        let char_end = char_start + grapheme.chars().count();
        let index = positions.partition_point(|position| *position < char_start);
        let style = if positions
            .get(index)
            .is_some_and(|position| *position < char_end)
        {
            highlight_style
        } else {
            rest_style
        };
        if style != run_style {
            if byte > run_start {
                spans.push(Span::styled(text[run_start..byte].to_owned(), run_style));
            }
            run_start = byte;
            run_style = style;
        }
        char_start = char_end;
    }
    if run_start < text.len() {
        spans.push(Span::styled(text[run_start..].to_owned(), run_style));
    }
    spans
}

/// Blend a palette color toward white to emphasize a matched character while
/// keeping its original hue.
pub(crate) fn brighten_command_color(color: Option<Color>) -> Color {
    match color {
        Some(Color::Rgb(r, g, b)) => {
            let lift = |c: u8| -> u8 { c.saturating_add((255 - c) / 2) };
            rgb(lift(r), lift(g), lift(b))
        }
        _ => rgb(255, 255, 255),
    }
}

/// Blend a palette color toward black so unmatched characters recede.
pub(crate) fn dim_command_color(color: Option<Color>) -> Color {
    match color {
        Some(Color::Rgb(r, g, b)) => rgb(r / 2, g / 2, b / 2),
        other => other.unwrap_or_else(dim_color),
    }
}
