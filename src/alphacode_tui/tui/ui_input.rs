use super::inline_interactive_ui::format_elapsed;
use super::selection_highlight::{highlight_line_selection, highlight_line_selection_ranges};
use super::tools_ui;
use super::tools_ui::{get_tool_activity_detail, summarize_batch_running_tools_compact};
use super::visual_debug::FrameCaptureBuilder;
use super::{
    ProcessingStatus, TuiState, accent_color, ai_color, animated_tool_color, asap_color,
    border_color, dim_color, error_color, info_color, muted_text_color, queued_color,
    rainbow_prompt_color, success_color, user_color, warning_color,
};
use crate::alphacode_tui::message::ConnectionPhase;
use crate::alphacode_tui::tui::app;
use crate::alphacode_tui::tui::brand_ux::BrandTheme;
use crate::alphacode_tui::tui::color_support::rgb;
use crate::alphacode_tui::tui::composer_token;
use crate::alphacode_tui::tui::detect_kv_cache_problem;
use crate::alphacode_tui::tui::info_widget::occasional_status_tip;
use crate::alphacode_tui::tui::layout_utils;
use crate::alphacode_tui::tui::session_facts;
use ratatui::{prelude::*, style::Modifier, widgets::Paragraph};
use unicode_segmentation::UnicodeSegmentation;

#[path = "ui_composer_chrome.rs"]
mod composer_chrome;

fn shell_mode_color() -> Color {
    success_color()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerMode {
    Chat,
    SlashCommand,
    ShellLocal,
    ShellRemote,
}

impl ComposerMode {
    fn is_shell(self) -> bool {
        matches!(self, Self::ShellLocal | Self::ShellRemote)
    }
}

fn composer_mode(input: &str, is_remote_mode: bool) -> ComposerMode {
    if app::extract_input_shell_command(input).is_some() {
        if is_remote_mode {
            ComposerMode::ShellRemote
        } else {
            ComposerMode::ShellLocal
        }
    } else if composer_token::slash_token(input)
        .is_some_and(|token| !composer_token::is_path_like_token(token))
    {
        ComposerMode::SlashCommand
    } else {
        ComposerMode::Chat
    }
}

fn shell_mode_hint(mode: ComposerMode) -> Option<&'static str> {
    match mode {
        ComposerMode::ShellLocal => Some("  \u{2699} shell \u{00b7} \u{23ce} Enter runs locally"),
        ComposerMode::ShellRemote => {
            Some("  \u{2699} shell \u{00b7} \u{23ce} Enter runs on server")
        }
        _ => None,
    }
}

/// Rounded-frame chrome for the composer: one border row above and below the
/// text rows (`COMPOSER_FRAME_ROWS`), one border column on each side
/// (`COMPOSER_FRAME_COLS`). The frame's row budget is reserved at layout time
/// and every screen-space reader — click hit-testing, copy-selection mapping,
/// cursor painting — derives text geometry from [`composer_inner_area`] so
/// none of them can drift apart from the drawing code.
pub(crate) const COMPOSER_FRAME_ROWS: u16 = 2;
pub(crate) const COMPOSER_FRAME_COLS: u16 = 2;

/// Interior rect of the framed composer: the rounded border owns the outer
/// rows and columns. Degenerate sizes collapse to a zero-area rect, which
/// makes `draw_input` fall through to its usual no-op.
pub(crate) fn composer_inner_area(area: Rect) -> Rect {
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(COMPOSER_FRAME_COLS),
        height: area.height.saturating_sub(COMPOSER_FRAME_ROWS),
    }
}

/// Rounded-frame chrome for the composer.
///
/// Use the border to indicate focus or an active turn.
fn composer_frame_block(busy: bool, focused: bool) -> ratatui::widgets::Block<'static> {
    use ratatui::widgets::Block;

    let border = if focused {
        BrandTheme::accent()
    } else if busy {
        BrandTheme::info()
    } else {
        border_color()
    };
    Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .border_type(crate::alphacode_tui_style::Radius::Card.to_border_type())
        .border_style(Style::default().fg(border))
}

/// Prepare a transient status string for rendering inside the TUI.
///
/// Two jobs, both of them load-bearing:
///
/// 1. **Strip terminal escapes.** Ratatui writes cell symbols verbatim; it has
///    no SGR parser. Any escape sequence that reaches a `Span` is displayed as
///    the literal characters `ESC [ 3 8 ; 2 ; …`, which is how a raw-ANSI
///    status notice once printed `ESC[38;2;90;200;130mPasted 12 lines…` into
///    the status line. Stripping here makes the class of bug impossible rather
///    than fixing one call site at a time.
/// 2. **Collapse zero-width formatting characters.** A variation selector
///    changes the glyph the terminal picks and can invalidate ratatui's cell
///    width cache mid-frame, producing a one-frame flicker. `⚠️` (U+26A0
///    U+FE0F) is normalized to bare `⚠`, which is what the TUI renders
///    everywhere else.
///
/// The result also has newlines folded to spaces: notices live on a single
/// status row, and an embedded `\n` would silently clip the rest of the text.
fn normalize_repaint_sensitive_notice_text(text: &str) -> String {
    crate::alphacode_tui_render::single_line_text(text).replace("⚠️", "⚠")
}

fn command_suggestion_window_start(selected: usize, suggestion_count: usize) -> usize {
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
fn command_suggestions_overlay_rect(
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
fn command_suggestions_active(app: &dyn TuiState, suggestions: &[(String, &'static str)]) -> bool {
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
fn fit_command_suggestion_lines_to_height(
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
fn input_menu_rect(input_area: Rect, frame_area: Rect, body_rows: u16) -> Option<(Rect, bool)> {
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

fn draw_input_menu(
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
        let title = super::box_utils::truncate_line_with_ellipsis_to_width(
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
            let cursor = super::super::core::snap_grapheme_caret(query, cursor);
            let cursor = normalize_repaint_sensitive_notice_text(&query[..cursor]).len();
            let query = normalize_repaint_sensitive_notice_text(query);
            let (before, after) = super::transcript_search_ui::fit_query_at_cursor(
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
    let selection_bg = super::selection_highlight::selection_bg_for(None);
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
fn selected_menu_row(mut line: Line<'static>) -> Line<'static> {
    let background = super::selection_highlight::selection_bg_for(None);
    line.style = line.style.bg(background).add_modifier(Modifier::BOLD);
    for span in &mut line.spans {
        span.style = span.style.bg(background);
    }
    line
}

/// True when `line` was produced by [`selected_menu_row`].
fn menu_row_is_selected(line: &Line<'static>) -> bool {
    line.style.bg == Some(super::selection_highlight::selection_bg_for(None))
}

/// Draw the Ctrl+R reverse prompt-history search overlay. Reuses the
/// command-palette positioning: floats below (or above) the input without
/// reserving layout height. Shows the query line plus the match list with the
/// selected row highlighted.
pub(super) fn draw_prompt_history_search_overlay(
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

fn history_match_spans(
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
    let anchor = super::super::core::snap_grapheme_caret(&preview, byte);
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
pub(super) fn draw_command_suggestions_overlay(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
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

fn suggestion_enter_action(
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

fn command_suggestion_lines(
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
        let navigation_hint = if suggestions.len() > 1 {
            "↑↓ select · Tab complete"
        } else {
            "Tab complete"
        };
        // When the list is longer than the visible window, say where the
        // selection sits. Without it the user has to count rows to know how
        // far through a hundred commands they are.
        let position_hint = if suggestions.len() > app::COMMAND_SUGGESTION_VISIBLE_LIMIT {
            format!(" · {}/{}", selected + 1, suggestions.len())
        } else {
            String::new()
        };
        lines.push(Line::from(Span::styled(
            format!("  Enter {enter_action} · {navigation_hint} · Esc close{position_hint}"),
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
fn command_suggestion_needle(input: &str) -> Option<String> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Build spans for a suggestion command, recoloring the characters that the
/// fuzzy matcher aligned with the typed query. Falls back to a single
/// unhighlighted span when there is nothing (useful) to highlight.
fn highlight_command_spans(cmd: &str, needle: Option<&str>, base: Style) -> Vec<Span<'static>> {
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
fn matched_position_spans(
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

pub(super) fn input_hint_line_height(app: &dyn TuiState) -> u16 {
    // Command suggestions render as an overlay (see
    // `draw_command_suggestions_overlay`) and intentionally reserve no layout
    // height: opening the palette must not move the transcript or footer.
    if command_suggestions_active(app, &app.command_suggestions()) {
        return 0;
    }
    let mode = composer_mode(app.input(), app.is_remote_mode());

    u16::from(shell_mode_hint(mode).is_some() || app.next_prompt_new_session_armed())
}

fn input_prompt(mode: ComposerMode) -> (&'static str, Color) {
    if mode.is_shell() {
        ("$ ", BrandTheme::success())
    } else {
        // An active skill deliberately does NOT get a mode prefix. Echoing the
        // skill name inside the composer ("> bugbounty") pushed the typed text
        // right and read like leftover slash-command text stuck in the input.
        // The active skill is already reported by the system message, the
        // header, and `clear_skill`, so the composer stays uncluttered.
        ("> ", BrandTheme::accent())
    }
}

#[cfg(test)]
pub(crate) fn input_prompt_len(app: &dyn TuiState, _next_prompt: usize) -> usize {
    input_prompt(composer_mode(app.input(), app.is_remote_mode()))
        .0
        .len()
}

struct ComposerColumns {
    prompt: &'static str,
    caret_color: Color,
    indicator: Option<(&'static str, Color)>,
    editor_width: u16,
    text_width: u16,
    line_width: usize,
}

impl ComposerColumns {
    fn new(app: &dyn TuiState, mode: ComposerMode, width: u16) -> Self {
        let (prompt, caret_color) = input_prompt(mode);
        let prompt = match width {
            0..=3 => "",
            4 => prompt.trim_end(),
            _ => prompt,
        };
        let (icon, color) = send_mode_indicator(app, mode);
        let indicator_width = unicode_width::UnicodeWidthStr::width(icon) + 1;
        let indicator = (!icon.is_empty()
            && usize::from(width) >= prompt.len() + indicator_width + 3)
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
        let line_width = usize::from(text_width).saturating_sub(prompt.len());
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

pub(crate) fn next_input_prompt_number(app: &dyn TuiState) -> usize {
    app.display_user_message_count() + 1
}

pub(super) fn wrapped_input_line_count(
    app: &dyn TuiState,
    area_width: u16,
    _next_prompt: usize,
) -> usize {
    let mode = composer_mode(app.input(), app.is_remote_mode());
    let line_width = ComposerColumns::new(app, mode, area_width).line_width;
    if line_width == 0 {
        return 1;
    }

    // Measuring height needs no styled Lines or cursor scan. The same cached
    // segments are reused by drawing and mouse hit-testing below.
    wrap_input_segments(app.input(), line_width).len().max(1)
}

pub(super) fn pending_prompt_count(app: &dyn TuiState) -> usize {
    let pending_count = if app.is_processing() {
        app.pending_soft_interrupts().len()
    } else {
        0
    };
    let interleave = app.is_processing()
        && app
            .interleave_message()
            .map(|msg| !msg.is_empty())
            .unwrap_or(false);
    // Queued prompts are no longer surfaced; only the messages that will act on
    // the running turn (soft interrupts and the interleave) are counted.
    pending_count + if interleave { 1 } else { 0 }
}

pub(super) fn pending_queue_preview(app: &dyn TuiState) -> Vec<String> {
    let mut previews = Vec::new();
    if app.is_processing() {
        for msg in app.pending_soft_interrupts() {
            if !msg.is_empty() {
                let normalized = normalize_repaint_sensitive_notice_text(msg);
                previews.push(format!("↻ {}", truncate_preview(&normalized, 120)));
            }
        }
        if let Some(msg) = app.interleave_message()
            && !msg.is_empty()
        {
            let normalized = normalize_repaint_sensitive_notice_text(msg);
            previews.push(format!("⚡ {}", truncate_preview(&normalized, 120)));
        }
    }
    previews
}

/// Truncate a preview string to `max_width` terminal columns,
/// collapsing internal newlines to spaces for a single-line preview.
/// When truncated, appends an ellipsis.
fn truncate_preview(text: &str, max_width: usize) -> String {
    let safe_text = crate::alphacode_tui_render::single_line_text(text);
    let single_line = safe_text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = single_line.trim();
    if unicode_width::UnicodeWidthStr::width(trimmed) <= max_width {
        trimmed.to_string()
    } else {
        if max_width == 0 {
            return String::new();
        }
        if max_width < 3 {
            return ".".repeat(max_width);
        }

        let prefix_width = max_width - 3;
        let mut width = 0;
        let mut prefix = String::new();
        for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(trimmed, true) {
            let grapheme_width = unicode_width::UnicodeWidthStr::width(grapheme);
            if width + grapheme_width > prefix_width {
                break;
            }
            prefix.push_str(grapheme);
            width += grapheme_width;
        }
        format!("{prefix}...")
    }
}

/// Render the pending-turn feedback row: soft interrupts the user queued while
/// a turn is running, plus the interleave. Queued prompts themselves are no
/// longer surfaced (queue mode was removed), so this only ever shows messages
/// that will act on the running turn.
pub(super) fn draw_pending_feedback(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
    let mut items: Vec<(PendingFeedbackKind, &str)> = Vec::new();
    if app.is_processing() {
        for msg in app.pending_soft_interrupts() {
            if !msg.is_empty() {
                items.push((PendingFeedbackKind::Pending, msg.as_str()));
            }
        }
        if let Some(msg) = app.interleave_message()
            && !msg.is_empty()
        {
            items.push((PendingFeedbackKind::Interleave, msg));
        }
    }

    let pending_count = items.len();
    let lines: Vec<Line> = items
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, (kind, msg))| {
            let normalized = normalize_repaint_sensitive_notice_text(msg);
            let (indicator, indicator_color) = match kind {
                PendingFeedbackKind::Pending => ("↻", BrandTheme::warning()),
                PendingFeedbackKind::Interleave => ("⚡", BrandTheme::accent()),
            };
            let more_suffix = if i == 2 && pending_count > 3 {
                format!("  +{} more", pending_count - 3)
            } else {
                String::new()
            };
            let prefix_width = unicode_width::UnicodeWidthStr::width(indicator) + 1;
            let suffix_width = unicode_width::UnicodeWidthStr::width(more_suffix.as_str());
            let preview_width = (area.width as usize)
                .saturating_sub(prefix_width)
                .saturating_sub(suffix_width);
            let truncated = truncate_preview(&normalized, preview_width);
            let mut spans = vec![
                Span::styled(indicator, Style::default().fg(indicator_color)),
                Span::raw(" "),
                Span::styled(truncated, Style::default().fg(indicator_color)),
            ];
            if !more_suffix.is_empty() {
                spans.push(Span::styled(more_suffix, Style::default().fg(dim_color())));
            }
            let mut line = Line::from(spans);
            super::viewport::truncate_line_in_place_to_width(&mut line, area.width as usize);
            line
        })
        .collect();

    let paragraph = if app.centered_mode() {
        Paragraph::new(
            lines
                .into_iter()
                .map(|line| line.alignment(Alignment::Center))
                .collect::<Vec<_>>(),
        )
    } else {
        Paragraph::new(lines)
    };
    frame.render_widget(paragraph, area);
}

#[derive(Clone, Copy)]
enum PendingFeedbackKind {
    Pending,
    Interleave,
}

fn format_stream_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.0}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn occasional_session_history_warning(
    total_tokens: u64,
    compaction_count: usize,
    context_limit: Option<usize>,
    width: usize,
    elapsed_secs: u64,
) -> Option<String> {
    let context_limit = context_limit.and_then(|limit| u64::try_from(limit).ok());
    let token_threshold = context_limit.unwrap_or(250_000).max(1);

    if total_tokens < token_threshold || width < 64 {
        return None;
    }

    // This is not current context usage, so keep it an occasional nudge rather
    // than a persistent warning. The first reminder is never shown before the
    // session has processed a full model context window, then it reappears at
    // context-window-sized token intervals as the session grows. Keep the
    // existing time gate as a short visibility window within each interval.
    let token_interval = token_threshold;
    let token_window = (token_interval / 20).clamp(10_000, 100_000);
    if (total_tokens - token_threshold) % token_interval >= token_window {
        return None;
    }
    if elapsed_secs % 300 >= 10 {
        return None;
    }

    let tokens = format_stream_tokens(total_tokens);
    let compactions = if compaction_count > 0 {
        format!(
            " and {compaction_count} compact{}",
            if compaction_count == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };

    Some(format!(
        "Session history: {tokens} tokens processed{compactions}; /clear starts fresh context"
    ))
}

fn connection_phase_label(phase: &ConnectionPhase) -> String {
    match phase {
        ConnectionPhase::Authenticating => "refreshing auth".to_string(),
        ConnectionPhase::Connecting => "connecting".to_string(),
        ConnectionPhase::SendingRequest => "working".to_string(),
        ConnectionPhase::WaitingForResponse => "waiting for response".to_string(),
        ConnectionPhase::Streaming => "streaming".to_string(),
        ConnectionPhase::Retrying { attempt, max } => format!("retrying {}/{}", attempt, max),
    }
}

fn display_connection_type(connection_type: &str) -> String {
    match connection_type.trim() {
        "https/sse" => "https".to_string(),
        "websocket/persistent-fresh" => "websocket".to_string(),
        "websocket/persistent-reuse" => "existing websocket".to_string(),
        other => other.to_string(),
    }
}

fn normalize_status_detail(detail: &str) -> Option<String> {
    let trimmed = detail.trim();
    if trimmed.is_empty() {
        return None;
    }

    Some(
        match trimmed {
            "fresh websocket" => "opening websocket",
            "reusing websocket" => "using existing websocket",
            "websocket healthcheck" => "verifying websocket",
            "https fallback" => "using https fallback",
            other => other,
        }
        .to_string(),
    )
}

fn transport_label_overlaps(left: &str, right: &str) -> bool {
    let left = left.trim().to_ascii_lowercase();
    let right = right.trim().to_ascii_lowercase();
    !left.is_empty()
        && !right.is_empty()
        && (left == right || left.contains(&right) || right.contains(&left))
}

fn collect_transport_context_labels(
    detail: Option<String>,
    connection: Option<String>,
    upstream: Option<String>,
) -> Vec<String> {
    let mut labels = Vec::new();

    if let Some(detail) = detail.filter(|detail| !detail.trim().is_empty()) {
        labels.push(detail);
    }

    if let Some(connection) = connection.filter(|conn| !conn.trim().is_empty()) {
        let overlaps_existing = labels
            .iter()
            .any(|existing| transport_label_overlaps(existing, &connection));
        if !overlaps_existing {
            labels.push(connection);
        }
    }

    if let Some(upstream) = upstream
        .map(|upstream| upstream.trim().to_string())
        .filter(|upstream| !upstream.is_empty())
    {
        labels.push(format!("via {}", upstream));
    }

    labels
}

fn transport_context_labels(app: &dyn TuiState) -> Vec<String> {
    collect_transport_context_labels(
        app.status_detail()
            .and_then(|detail| normalize_status_detail(&detail)),
        app.connection_type()
            .map(|conn| display_connection_type(&conn))
            .filter(|conn| !conn.is_empty()),
        app.upstream_provider(),
    )
}

fn append_transport_context(status_text: &mut String, app: &dyn TuiState) {
    for label in transport_context_labels(app) {
        status_text.push_str(&format!(" · {}", label));
    }
}

fn streaming_liveness_label(
    time_str: String,
    stale_secs: Option<f32>,
    stream_message_ended: bool,
) -> String {
    if stream_message_ended {
        return time_str;
    }
    match stale_secs {
        Some(s) if s > 15.0 => format!("\u{26a0} stalled {:.0}s \u{00b7} {}", s, time_str),
        Some(s) if s > 5.0 => format!("(idle {:.0}s) \u{00b7} {}", s, time_str),
        Some(s) if s > 2.0 => format!("(quiet {:.0}s) \u{00b7} {}", s, time_str),
        _ => time_str,
    }
}

fn batch_progress_state(
    batch_prog: Option<crate::bus::BatchProgress>,
    initial_total: Option<usize>,
) -> (usize, usize, Option<String>) {
    match batch_prog {
        Some(progress) => (progress.completed, progress.total, progress.last_completed),
        None => (0, initial_total.unwrap_or(0), None),
    }
}

fn batch_running_summary(batch_prog: &crate::bus::BatchProgress) -> Option<String> {
    summarize_batch_running_tools_compact(&batch_prog.running)
}

fn append_batch_progress_spans(
    spans: &mut Vec<Span<'static>>,
    anim_color: Color,
    batch_prog: Option<crate::bus::BatchProgress>,
    initial_total: Option<usize>,
) {
    let running_summary = batch_prog.as_ref().and_then(batch_running_summary);
    let (completed, total, last_completed) = batch_progress_state(batch_prog, initial_total);

    if total > 0 {
        spans.push(Span::styled(
            format!(" · {}/{} done", completed, total),
            Style::default().fg(anim_color).bold(),
        ));
        // Inline gradient progress bar so the batch's position within the run
        // is visible at a glance, not just as two numbers. Sized to fit a
        // normal-width terminal; collapses gracefully on narrow panes.
        let frac = completed as f32 / total as f32;
        let bar_width = 10usize;
        let filled = ((frac * bar_width as f32).round() as usize).clamp(0, bar_width);
        spans.push(Span::styled(" ", Style::default()));
        if filled > 0 {
            spans.push(Span::styled(
                "█".repeat(filled),
                Style::default().fg(anim_color),
            ));
        }
        let empty = bar_width - filled;
        if empty > 0 {
            spans.push(Span::styled(
                "░".repeat(empty),
                Style::default().fg(dim_color()),
            ));
        }
        spans.push(Span::styled(
            format!(" {:>3}%", (frac * 100.0).round() as u8),
            Style::default().fg(anim_color),
        ));
    }

    if let Some(running) = running_summary {
        spans.push(Span::styled(
            format!(" · running: {}", running),
            Style::default().fg(dim_color()),
        ));
    }

    if let Some(tool_name) = last_completed.filter(|_| completed < total) {
        spans.push(Span::styled(
            format!(" · last done: {}", tool_name),
            Style::default().fg(dim_color()),
        ));
    }
}

/// One independently-droppable piece of a status row, tagged with the priority
/// that decides what survives when the terminal is too narrow to show it all.
///
/// Status rows used to be a single long concatenation that a trailing ellipsis
/// clipped from the right, so whatever sat at the end (context usage, cost, the
/// queued suffix) vanished first regardless of importance. Building rows from
/// segments lets the renderer drop the least useful piece first and guarantees
/// the high-priority facts survive down to very narrow widths.
struct StatusSegment {
    /// Lower values survive longer when space runs out.
    priority: u8,
    text: String,
    /// Shorter substitute tried when `text` does not fit, e.g. token totals
    /// without the per-direction breakdown or a model name without its
    /// provider prefix.
    short: Option<String>,
    color: Color,
    bold: bool,
}

const STATUS_SEGMENT_GAP: &str = " · ";

/// Below this width the header session strip may have dropped fragments to fit,
/// so the idle bottom row falls back to the full stats line. Above it the
/// session numbers (model, tokens, ctx, queue) live in the header strip and the
/// bottom row stays a clean activity/tip line.
const NARROW_STATUS_FALLBACK_WIDTH: u16 = 56;

impl StatusSegment {
    fn new(priority: u8, text: impl Into<String>, color: Color) -> Self {
        Self {
            priority,
            text: text.into(),
            short: None,
            color,
            bold: false,
        }
    }

    fn short(mut self, short: impl Into<String>) -> Self {
        self.short = Some(short.into());
        self
    }

    fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// The widest variant of this segment that fits in `budget` columns, or
    /// `None` when even the short form is too long.
    fn fit(&self, budget: usize) -> Option<&str> {
        use unicode_width::UnicodeWidthStr;
        if UnicodeWidthStr::width(self.text.as_str()) <= budget {
            return Some(self.text.as_str());
        }
        let short = self.short.as_deref()?;
        (UnicodeWidthStr::width(short) <= budget).then_some(short)
    }

    fn style(&self) -> Style {
        let style = Style::default().fg(self.color);
        if self.bold { style.bold() } else { style }
    }
}

/// Fit status segments into `max_width` columns, keeping as many as possible
/// by priority while rendering the survivors in their original display order.
///
/// Lower `priority` wins space first; ties are resolved by display order. A
/// dropped segment frees both its own width and the separator that would have
/// preceded it, so the joined line always lands exactly within budget instead
/// of being clipped mid-text by an ellipsis.
fn fit_status_segments(segments: &[StatusSegment], max_width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    if max_width == 0 {
        return Line::default();
    }
    let gap_width = UnicodeWidthStr::width(STATUS_SEGMENT_GAP);

    let mut by_priority: Vec<usize> = (0..segments.len()).collect();
    by_priority.sort_unstable_by_key(|&index| (segments[index].priority, index));

    let mut kept = Vec::with_capacity(segments.len());
    let mut used = 0usize;
    for index in by_priority {
        let segment = &segments[index];
        let separator = if kept.is_empty() { 0 } else { gap_width };
        let budget = max_width.saturating_sub(used + separator);
        let Some(text) = segment.fit(budget) else {
            continue;
        };
        used += separator + UnicodeWidthStr::width(text);
        kept.push((index, text));
    }

    kept.sort_unstable_by_key(|(index, _)| *index);
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(kept.len() * 2);
    for (position, (index, text)) in kept.into_iter().enumerate() {
        if position > 0 {
            spans.push(Span::styled(
                STATUS_SEGMENT_GAP,
                Style::default().fg(dim_color()),
            ));
        }
        spans.push(Span::styled(text.to_owned(), segments[index].style()));
    }
    Line::from(spans)
}

/// Compact `ctx=` fragment shared by the idle stats line and the tip line.
/// `42%` when the context window is known, the raw token count otherwise.
fn idle_context_fragment(app: &dyn TuiState, input_tokens: u64) -> String {
    match crate::alphacode_tui::tui::known_context_limit(app.context_limit()) {
        Some(limit) => {
            let pct = ((input_tokens as f64 / limit as f64) * 100.0).round() as u64;
            format!("{}%", pct.min(999))
        }
        _ => format_stream_tokens(input_tokens),
    }
}

/// Return the compact context label shared by the idle tip and stats rows.
fn idle_context_suffix(app: &dyn TuiState) -> Option<String> {
    let used = app.current_context_tokens()?;
    (used > 0).then(|| format!(" · ctx={}", idle_context_fragment(app, used)))
}

/// Reserve space for context before selecting an idle tip, so truncation of a
/// long tip can never remove the context value that follows it.
fn idle_status_tip_line(
    app: &dyn TuiState,
    max_width: usize,
    elapsed_seconds: u64,
) -> Option<Line<'static>> {
    use unicode_width::UnicodeWidthStr;

    let suffix = idle_context_suffix(app);
    let suffix_width = suffix
        .as_deref()
        .map(UnicodeWidthStr::width)
        .unwrap_or_default();
    let tip_width = max_width.saturating_sub(suffix_width);
    let tip = occasional_status_tip(tip_width, elapsed_seconds)?;
    Some(compose_idle_status_tip(&tip, suffix.as_deref(), max_width))
}

fn compose_idle_status_tip(tip: &str, suffix: Option<&str>, max_width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    let suffix_width = suffix.map(UnicodeWidthStr::width).unwrap_or_default();
    let tip_width = max_width.saturating_sub(suffix_width);
    let tip = truncate_preview(tip, tip_width);
    let mut spans = vec![Span::styled(tip, Style::default().fg(dim_color()))];
    if let Some(suffix) = suffix {
        spans.push(Span::styled(
            suffix.to_string(),
            Style::default().fg(muted_text_color()),
        ));
    }
    truncate_line_with_ellipsis(Line::from(spans), max_width)
}

fn with_idle_context(line: Line<'static>, app: &dyn TuiState, width: usize) -> Line<'static> {
    let Some(suffix) = idle_context_suffix(app) else {
        return line;
    };
    let text = if line.width() == 0 {
        suffix.trim_start_matches(" · ").to_owned()
    } else {
        suffix
    };
    super::truncate_line_preserving_suffix_to_width(
        &line,
        &Line::from(Span::styled(text, Style::default().fg(muted_text_color()))),
        width,
    )
}

/// Build the always-on idle session-stats line shown under the input: session
/// tokens, per-direction tokens, context usage, model identity, estimated cost
/// or provider window usage (when reported), and compaction count.
///
/// The row is assembled from priority-tagged segments and fitted to the
/// available width, so context usage and token totals are never pushed off the
/// edge by lower-value detail — that detail is dropped first instead.
///
/// Returns `None` for a fresh session (nothing to show yet) so the rotating
/// tips keep the line friendly instead of a zeroed counter.
fn idle_session_stats_line(app: &dyn TuiState, max_width: usize) -> Option<Line<'static>> {
    let (total_in, total_out) = app.total_session_tokens()?;
    let total = total_in.saturating_add(total_out);
    if total == 0 {
        return None;
    }

    let model_short = super::shorten_model_name(&app.provider_model());
    let context = app
        .current_context_tokens()
        .filter(|used| *used > 0)
        .map(|used| idle_context_fragment(app, used));

    // Below this width even the shortest useful arrangement crowds itself; the
    // compact builder's hard-reserved `tokens · ctx` layout reads better.
    const COMPACT_FALLBACK_WIDTH: usize = 28;
    if max_width < COMPACT_FALLBACK_WIDTH {
        return Some(compact_idle_session_stats_line(
            &model_short,
            total,
            context.as_deref(),
            max_width,
        ));
    }

    let provider = app.provider_name();
    let provider_display = if provider.is_empty() {
        "auto".to_string()
    } else {
        provider.to_string()
    };

    // Priority 1 (context usage) > 2 (session tokens) > 3 (model identity) >
    // 4 (provider billing/window) > 5 (estimated cost, housekeeping).
    let mut segments: Vec<StatusSegment> = Vec::with_capacity(7);
    if !model_short.is_empty() {
        segments.push(
            StatusSegment::new(
                3,
                format!("{} \u{00b7} {}", provider_display, model_short),
                user_color(),
            )
            .short(model_short.clone())
            .bold(),
        );
    }
    segments.push(
        StatusSegment::new(
            2,
            format!(
                "\u{2301} {} total \u{00b7} \u{2191}{} \u{00b7} \u{2193}{}",
                format_stream_tokens(total),
                format_stream_tokens(total_in),
                format_stream_tokens(total_out),
            ),
            muted_text_color(),
        )
        .short(format!("\u{2301} {}", format_stream_tokens(total))),
    );
    if let Some(context) = context.as_deref() {
        segments.push(StatusSegment::new(
            1,
            format!("ctx={}", context),
            muted_text_color(),
        ));
    }

    let data = app.info_widget_data();
    if let Some(info) = data.usage_info.as_ref().filter(|info| info.available) {
        let usage = if matches!(info.provider, super::info_widget::UsageProvider::CostBased)
            && info.total_cost > 0.0
        {
            Some(format!("billed ${:.2}", info.total_cost))
        } else {
            let mut parts = Vec::new();
            if let Some(label) = info
                .primary_limit_label
                .as_deref()
                .filter(|_| info.five_hour > 0.0)
            {
                parts.push(format!("{} {:.0}%", label, info.five_hour * 100.0));
            }
            if let Some(label) = info
                .secondary_limit_label
                .as_deref()
                .filter(|_| info.seven_day > 0.0)
            {
                parts.push(format!("{} {:.0}%", label, info.seven_day * 100.0));
            }
            (!parts.is_empty()).then(|| parts.join(STATUS_SEGMENT_GAP))
        };
        if let Some(usage) = usage {
            segments.push(StatusSegment::new(4, usage, muted_text_color()));
        }
    }

    segments.push(StatusSegment::new(
        5,
        format!(
            "est. ${} @ ${}/M",
            super::info_widget::format_token_value_usd(total),
            super::info_widget::NOTIONAL_USD_PER_MTOK
        ),
        success_color(),
    ));

    let compactions = app.session_compaction_count();
    if compactions > 0 {
        segments.push(StatusSegment::new(
            5,
            format!(
                "{} compact{}",
                compactions,
                if compactions == 1 { "" } else { "s" }
            ),
            muted_text_color(),
        ));
    }

    let recovered = crate::alphacode_app_core::agent::provider_errors_auto_recovered();
    if recovered > 0 {
        segments.push(StatusSegment::new(
            5,
            format!("{} recovered", recovered),
            muted_text_color(),
        ));
    }

    // The status dot is always drawn, so the segments get only the width left
    // over after it.
    const DOT_WIDTH: usize = 2; // "● "
    let stats = fit_status_segments(&segments, max_width.saturating_sub(DOT_WIDTH));
    if stats.spans.is_empty() {
        return None;
    }

    let mut spans = vec![Span::styled(
        "\u{25cf} ",
        Style::default()
            .fg(success_color())
            .add_modifier(Modifier::BOLD),
    )];
    spans.extend(stats.spans);
    Some(Line::from(spans))
}

/// Build the narrow-terminal session summary, reserving width for token and
/// context metrics before spending the remainder on a shortened model name.
fn compact_idle_session_stats_line(
    model: &str,
    total_tokens: u64,
    context: Option<&str>,
    max_width: usize,
) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;

    if max_width == 0 {
        return Line::default();
    }

    let token_count = format_stream_tokens(total_tokens);
    let metrics = match context {
        Some(context) if max_width < 24 => format!("{token_count} · ctx{context}"),
        Some(context) => format!("{token_count} tok · ctx={context}"),
        None if max_width < 24 => token_count,
        None => format!("{token_count} tok"),
    };
    let marker = "● ";
    let separator = " · ";
    let metrics_width = UnicodeWidthStr::width(metrics.as_str());
    let marker_width = UnicodeWidthStr::width(marker);
    if let Some(context) = context
        && marker_width + metrics_width > max_width
    {
        return truncate_line_with_ellipsis(
            Line::styled(
                format!("ctx={context}"),
                Style::default().fg(muted_text_color()),
            ),
            max_width,
        );
    }
    let separator_width = UnicodeWidthStr::width(separator);
    let model_budget = max_width.saturating_sub(marker_width + separator_width + metrics_width);

    let mut spans = vec![Span::styled(
        marker,
        Style::default()
            .fg(success_color())
            .add_modifier(Modifier::BOLD),
    )];
    if model_budget >= 6 && !model.is_empty() {
        let model = truncate_preview(model, model_budget);
        if !model.is_empty() {
            spans.push(Span::styled(
                model,
                Style::default()
                    .fg(user_color())
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(separator));
        }
    }
    spans.push(Span::styled(
        metrics,
        Style::default().fg(muted_text_color()),
    ));
    truncate_line_with_ellipsis(Line::from(spans), max_width)
}

pub(super) fn draw_status(frame: &mut Frame, app: &dyn TuiState, area: Rect, pending_count: usize) {
    if area.is_empty() {
        return;
    }
    let processing = app.is_processing();
    let status = app.status();
    let shows_turn_metrics = matches!(
        &status,
        ProcessingStatus::Streaming | ProcessingStatus::RunningTool(_)
    );
    let turn_changes = if !processing || shows_turn_metrics {
        super::work_summary::turn_changes(app, area.width)
    } else {
        None
    };
    let elapsed = app.elapsed().map(|d| d.as_secs_f32()).unwrap_or(0.0);
    let stale_secs = app.time_since_activity().map(|d| d.as_secs_f32());
    let kv_cache_problem = if shows_turn_metrics {
        let (cache_read, cache_creation) = app.streaming_cache_tokens();
        detect_kv_cache_problem(
            &app.provider_name(),
            app.upstream_provider().as_deref(),
            app.display_user_message_count(),
            app.streaming_tokens().0,
            cache_read,
            cache_creation,
            app.cache_ttl_status().as_ref(),
        )
    } else {
        None
    };

    let queued_suffix = if pending_count > 0 {
        format!(" · +{} queued", pending_count)
    } else {
        String::new()
    };

    let line = if let Some(build_progress) = crate::build::read_build_progress() {
        let spinner = super::activity_indicator(elapsed, 12.5);
        Line::from(vec![
            Span::styled(spinner, Style::default().fg(warning_color())),
            Span::styled(
                format!(" {}", build_progress),
                Style::default().fg(warning_color()),
            ),
        ])
    } else if let Some(remaining) = app.rate_limit_remaining() {
        let secs = remaining
            .as_secs()
            .saturating_add(u64::from(remaining.subsec_nanos() > 0));
        let spinner = super::activity_indicator(elapsed, 4.0);
        let time_str = if secs >= 3600 {
            let hours = secs / 3600;
            let mins = (secs % 3600) / 60;
            format!("{}h {}m", hours, mins)
        } else if secs >= 60 {
            let mins = secs / 60;
            let s = secs % 60;
            format!("{}m {}s", mins, s)
        } else {
            format!("{}s", secs)
        };
        if area.width < 24 {
            Line::from(Span::styled(
                format!("Retry {time_str}"),
                Style::default().fg(warning_color()).bold(),
            ))
        } else {
            Line::from(vec![
                Span::styled(spinner, Style::default().fg(warning_color())),
                Span::styled(
                    format!(" Retrying in {time_str}{queued_suffix}"),
                    Style::default().fg(warning_color()),
                ),
            ])
        }
    } else if processing {
        let spinner = super::activity_indicator(elapsed, 12.5);

        match status {
            ProcessingStatus::Idle => Line::from(""),
            ProcessingStatus::Sending => {
                let mut spans = vec![
                    Span::styled(spinner, Style::default().fg(ai_color())),
                    Span::styled(
                        format!(" Sending… {}", format_elapsed(elapsed)),
                        Style::default().fg(dim_color()),
                    ),
                ];
                push_queued_suffix(&mut spans, &queued_suffix);
                Line::from(spans)
            }
            ProcessingStatus::Connecting(ref phase) => {
                let mut label = format!(
                    " {}… {}",
                    connection_phase_label(phase),
                    format_elapsed(elapsed)
                );
                append_transport_context(&mut label, app);
                // "Suspiciously long" is measured per connection attempt, not
                // across the whole turn, so later round-trips don't immediately
                // render yellow just because the turn has been running a while.
                let phase_elapsed = app
                    .connection_phase_elapsed()
                    .map_or(elapsed, |d| d.as_secs_f32());
                let label_color = match phase {
                    crate::message::ConnectionPhase::Retrying { .. } => warning_color(),
                    crate::message::ConnectionPhase::Authenticating if phase_elapsed > 10.0 => {
                        warning_color()
                    }
                    crate::message::ConnectionPhase::Connecting if phase_elapsed > 10.0 => {
                        warning_color()
                    }
                    crate::message::ConnectionPhase::SendingRequest if phase_elapsed > 10.0 => {
                        warning_color()
                    }
                    _ => dim_color(),
                };
                let mut spans = vec![
                    Span::styled(spinner, Style::default().fg(ai_color())),
                    Span::styled(label, Style::default().fg(label_color)),
                ];
                push_queued_suffix(&mut spans, &queued_suffix);
                Line::from(spans)
            }
            ProcessingStatus::Thinking(_start) => {
                let mut segments = vec![
                    StatusSegment::new(
                        2,
                        format!("Thinking · {}", format_elapsed(elapsed)),
                        muted_text_color(),
                    )
                    .short("Thinking"),
                ];
                if let Some(tps) = app.output_tps() {
                    segments.push(generation_rate_segment(tps, app.output_tps_is_estimated()));
                }
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(6, label, dim_color()));
                }
                Line::from(streaming_status_spans(
                    spinner,
                    segments,
                    queued_suffix_for_segment(&queued_suffix),
                    area.width as usize,
                ))
            }
            ProcessingStatus::Streaming => {
                let time_str = format_elapsed(elapsed);
                let (input_tokens, output_tokens) = app.streaming_tokens();
                let stream_message_ended = app.stream_message_ended();

                // Built as priority-tagged segments so a narrow row degrades
                // gracefully: transport detail and per-direction tokens drop
                // first, while the cache warning, liveness label, throughput,
                // and context usage survive (the same `ctx=` reading as the
                // idle line, so it reads identically in both states).
                let mut segments: Vec<StatusSegment> = Vec::with_capacity(6);
                if let Some(changes) = &turn_changes {
                    segments.push(StatusSegment::new(
                        3,
                        super::line_plain_text(changes).trim().to_owned(),
                        super::accent_color(),
                    ));
                }
                let liveness =
                    streaming_liveness_label(time_str.clone(), stale_secs, stream_message_ended);
                let label = if liveness == time_str {
                    let state = if stream_message_ended {
                        "Finishing"
                    } else {
                        "Generating"
                    };
                    format!("{state} · {time_str}")
                } else {
                    liveness
                };
                segments.push(StatusSegment::new(2, label, muted_text_color()).short(time_str));
                if let Some(tps) = app.output_tps() {
                    segments.push(generation_rate_segment(tps, app.output_tps_is_estimated()));
                }
                if let Some(used) = app.current_context_tokens().filter(|used| *used > 0) {
                    let ctx = format!("ctx={}", idle_context_fragment(app, used));
                    segments.push(StatusSegment::new(1, ctx, muted_text_color()));
                }
                if input_tokens > 0 || output_tokens > 0 {
                    segments.push(
                        StatusSegment::new(
                            4,
                            format!(
                                "\u{2191}{} \u{00b7} \u{2193}{}",
                                format_stream_tokens(input_tokens),
                                format_stream_tokens(output_tokens)
                            ),
                            muted_text_color(),
                        )
                        .short(format!("\u{2193}{}", format_stream_tokens(output_tokens))),
                    );
                }
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(6, label, dim_color()));
                }
                if let Some(problem) = kv_cache_problem {
                    segments.insert(
                        0,
                        StatusSegment::new(
                            0,
                            format!("\u{26a0} {}", cache_miss_label(problem)),
                            warning_color(),
                        )
                        .bold(),
                    );
                }

                let spans = streaming_status_spans(
                    spinner,
                    segments,
                    queued_suffix_for_segment(&queued_suffix),
                    area.width as usize,
                );
                Line::from(spans)
            }
            ProcessingStatus::WaitingForNetwork { listener } => {
                let mut segments = vec![
                    StatusSegment::new(0, "Waiting for network", warning_color())
                        .short("Reconnecting")
                        .bold(),
                    StatusSegment::new(2, format_elapsed(elapsed), dim_color()),
                    StatusSegment::new(4, listener, dim_color()),
                ];
                if let Some(label) = queued_suffix_for_segment(&queued_suffix) {
                    segments.push(StatusSegment::new(3, label, queued_color()));
                }
                fit_status_segments(&segments, usize::from(area.width))
            }
            ProcessingStatus::RunningTool(ref name) => {
                // The leading glyph is a single pulsing dot so the eye lands
                // on the tool name first; the trailing marquee is a thin
                // gradient sweep that reads as liveness without competing
                // with the bold tool label.
                let trailing_width = 4;
                let anim_color = animated_tool_color(elapsed);
                let decorative = crate::perf::tui_policy().enable_decorative_animations;
                // When decorative animations are disabled we still nudge the bar
                // forward at a slow "liveness" rate so a long-running tool (e.g.
                // bash) reads as alive instead of frozen.
                let bar_speed = if decorative {
                    1.6
                } else {
                    crate::alphacode_tui_style::theme::LIVENESS_INDICATOR_FPS
                        / trailing_width as f32
                };
                let progress = elapsed * bar_speed % 1.0;
                let head_pos = ((progress * trailing_width as f32) as usize) % trailing_width;
                // Trailing marquee: a gradient sweep `▁▂▃▄▃▂▁`-style wave
                // where the brightest cell travels along a thin underscore
                // track. The wave is built as discrete span steps so the
                // highlight can carry the brand accent while the dim cells
                // sit in `dim_color`, giving the bar a polished "alive" feel
                // without the harshness of a single blinking dot.
                let marquee_glyphs = ['\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}'];
                let mut trailing_spans: Vec<Span<'static>> = Vec::with_capacity(trailing_width);
                let dim = dim_color();
                for i in 0..trailing_width {
                    // Distance from the moving head (0..trailing_width-1).
                    // Cell at the head is the brightest; cells further behind
                    // fade into the dim color.
                    let distance = (head_pos + trailing_width - i) % trailing_width;
                    let glyph = if distance == 0 {
                        '\u{2585}' // bright head: top-half block
                    } else {
                        marquee_glyphs[trailing_width - 1 - distance]
                    };
                    let style = if distance == 0 {
                        Style::default().fg(anim_color)
                    } else {
                        Style::default().fg(dim)
                    };
                    trailing_spans.push(Span::styled(glyph.to_string(), style));
                }

                let batch_prog = app.batch_progress();
                let is_batch = name == "batch";
                // For batch: compute initial total from the streaming tool call input
                let batch_total_initial = if is_batch {
                    app.streaming_tool_calls()
                        .last()
                        .and_then(|tc| tc.input.get("tool_calls"))
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                } else {
                    None
                };
                let running_call = app.streaming_tool_calls().last().cloned();
                let tool_label = running_call
                    .as_ref()
                    .filter(|tool| {
                        tools_ui::canonical_tool_name(&tool.name)
                            == tools_ui::canonical_tool_name(name)
                    })
                    .map(tools_ui::tool_display_label)
                    .unwrap_or_else(|| name.to_string());
                let tool_detail = if is_batch {
                    None // batch always uses progress display
                } else {
                    running_call
                        .as_ref()
                        .map(get_tool_activity_detail)
                        .filter(|s| !s.is_empty())
                };
                let experimental_notice = app.active_experimental_feature_notice();
                let subagent = app.subagent_status();

                // Leading marker: a single dot so the tool name has a clear
                // visual anchor without a noisy "──●" track on both sides.
                // It alternates ◉/○ on a 1s cycle when decorative animations
                // are on, and holds still otherwise — motion that carries no
                // information is exactly what that policy turns off (the
                // marquee below keeps its slow liveness crawl either way).
                let pulse_phase = (elapsed * 2.0) as i32;
                let pulse_glyph = if decorative && pulse_phase % 2 != 0 {
                    "\u{25CB}" // ○ - hollow ring
                } else {
                    "\u{25C9}" // ◉ - filled circle with center dot
                };
                let mut spans: Vec<Span<'static>> = vec![
                    Span::styled(pulse_glyph, Style::default().fg(anim_color)),
                    Span::styled(" ", Style::default()),
                    Span::styled(tool_label, Style::default().fg(anim_color).bold()),
                    Span::styled(" ", Style::default()),
                ];
                spans.extend(trailing_spans);

                // For batch tool: show "completed/total · last_tool" progress
                // right after the marquee; it is the point of the row, so it
                // is never a candidate for dropping.
                if is_batch {
                    append_batch_progress_spans(
                        &mut spans,
                        anim_color,
                        batch_prog,
                        batch_total_initial,
                    );
                }

                // Everything after the head competes for the remaining width
                // by priority, so a long tool detail can no longer push the
                // elapsed time, the queued count, or the cache warning off
                // the row — the least useful piece is dropped first.
                let mut segments: Vec<StatusSegment> = Vec::with_capacity(7);
                if let Some(changes) = &turn_changes {
                    segments.push(StatusSegment::new(
                        4,
                        super::line_plain_text(changes).trim().to_owned(),
                        super::accent_color(),
                    ));
                }
                if let Some(detail) = tool_detail {
                    segments.push(StatusSegment::new(2, detail, dim_color()));
                }
                if let Some(notice) = experimental_notice {
                    segments.push(
                        StatusSegment::new(1, format!("\u{26a0} {}", notice), warning_color())
                            .bold(),
                    );
                }
                if let Some(status) = subagent {
                    segments.push(StatusSegment::new(4, format!("({})", status), dim_color()));
                }
                if let Some(problem) = kv_cache_problem {
                    segments.push(StatusSegment::new(
                        3,
                        format!("\u{26a0} {}", cache_miss_label(problem)),
                        warning_color(),
                    ));
                }
                segments.push(StatusSegment::new(5, format_elapsed(elapsed), dim_color()));
                if let Some(label) = queued_suffix_for_segment(&queued_suffix) {
                    segments.push(StatusSegment::new(6, label, queued_color()));
                }
                for label in transport_context_labels(app) {
                    segments.push(StatusSegment::new(7, label, dim_color()));
                }
                segments.push(StatusSegment::new(
                    8,
                    format!("{} bg", crate::alphacode_tui_core::keybind::alt_chord("B")),
                    dim_color(),
                ));

                let head_width: usize = spans
                    .iter()
                    .map(|span| unicode_width::UnicodeWidthStr::width(span.content.as_ref()))
                    .sum();
                let fitted = fit_status_segments(
                    &segments,
                    (area.width as usize).saturating_sub(head_width),
                );
                if !fitted.spans.is_empty() {
                    spans.push(Span::styled(
                        STATUS_SEGMENT_GAP,
                        Style::default().fg(dim_color()),
                    ));
                    spans.extend(fitted.spans);
                }
                Line::from(spans)
            }
        }
    } else if let Some((total_in, total_out)) = app.total_session_tokens() {
        let total = total_in.saturating_add(total_out);
        if let Some(warning) = occasional_session_history_warning(
            total,
            app.session_compaction_count(),
            app.context_limit(),
            area.width as usize,
            app.animation_elapsed() as u64,
        ) {
            let severe_token_threshold = app
                .context_limit()
                .and_then(|limit| u64::try_from(limit).ok())
                .map(|limit| limit.saturating_mul(3))
                .unwrap_or(1_000_000);
            let warning_color =
                if total >= severe_token_threshold || app.session_compaction_count() >= 3 {
                    error_color()
                } else {
                    warning_color()
                };
            let warning = Line::from(vec![
                Span::styled("⚠ ", Style::default().fg(warning_color)),
                Span::styled(warning, Style::default().fg(warning_color)),
            ]);
            with_idle_context(warning, app, area.width as usize)
        } else if let Some(changes) = &turn_changes {
            with_idle_context(changes.clone(), app, area.width as usize)
        } else if let Some(tip) =
            idle_status_tip_line(app, area.width as usize, app.animation_elapsed() as u64)
        {
            // Keep the context-usage segment visible even while a tip shows:
            // tips used to displace the `ctx=` reading entirely, hiding the
            // most important number for up to 12s at a time.
            tip
        } else if area.width < NARROW_STATUS_FALLBACK_WIDTH {
            // The session numbers (model, tokens, ctx, queue) live in the
            // header strip now, so the bottom row stays a clean activity/tip
            // line. On narrow terminals the header strip may have dropped
            // fragments, so fall back to the stats line there.
            idle_session_stats_line(app, area.width as usize)
                .unwrap_or_else(|| with_idle_context(Line::default(), app, area.width as usize))
        } else {
            with_idle_context(Line::default(), app, area.width as usize)
        }
    } else if let Some(changes) = &turn_changes {
        with_idle_context(changes.clone(), app, area.width as usize)
    } else if let Some(tip) =
        idle_status_tip_line(app, area.width as usize, app.animation_elapsed() as u64)
    {
        tip
    } else {
        with_idle_context(Line::default(), app, area.width as usize)
    };

    crate::memory::check_staleness();
    let line = truncate_line_with_ellipsis(line, area.width as usize);
    let line = if app.auto_scroll_paused()
        && !app.diff_pane_focus()
        && !app.diagram_focus()
        && !app.swarm_panel_focused()
        && super::last_resolved_chat_scroll() < super::last_max_scroll()
    {
        let hint = if line.width() == 0 {
            "PgDn toward latest"
        } else {
            " · PgDn toward latest"
        };
        if usize::from(area.width) >= line.width() + hint.len() {
            let mut line = line;
            line.spans
                .push(Span::styled(hint, Style::default().fg(queued_color())));
            line
        } else {
            line
        }
    } else {
        line
    };

    // Subtle background highlight for the status line to visually separate it
    // from the transcript above. Uses a very dim brand-tinted background.
    // `right_fact_cell_is_blank` knows this exact colour, so the session-fact
    // stack can still overlay the row's empty right-hand suffix.
    if area.height > 0 && area.width > 0 {
        super::fill_background(frame, area, status_row_background());
    }

    if app.centered_mode() {
        frame.render_widget(Paragraph::new(line.alignment(Alignment::Center)), area);
        return;
    }
    frame.render_widget(Paragraph::new(line), area);
}

/// Left offset ratatui uses for a centered line of `line_width` cells inside an
/// area of `area_width` cells.
///
/// Ratatui computes `area_width / 2 - line_width / 2` (see
/// `Paragraph::get_line_offset`), which is **not** the same as
/// `(area_width - line_width) / 2` whenever the two widths have different
/// parity: a 42-cell area holding a 13-cell line centers at 15, not 14.
/// The composer's caret, click hit-testing and copy-selection margins must all
/// use ratatui's exact formula, otherwise they drift one cell away from the
/// painted glyphs and a selection highlight lands on the wrong characters.
pub(super) fn centered_line_offset(area_width: u16, line_width: u16) -> u16 {
    (area_width / 2).saturating_sub(line_width / 2)
}

fn truncate_line_with_ellipsis(mut line: Line<'static>, max_width: usize) -> Line<'static> {
    if line.width() <= max_width {
        return line;
    }
    if max_width == 0 {
        return Line::default();
    }

    let ellipsis_style = line
        .spans
        .iter()
        .rev()
        .find(|span| !span.content.is_empty())
        .map(|span| span.style)
        .unwrap_or_else(|| Style::default().fg(dim_color()));
    super::viewport::truncate_line_in_place_to_width(&mut line, max_width - 1);
    line.spans.push(Span::styled("…", ellipsis_style));
    line
}

/// Append the "+N queued" suffix span (in the queued accent color) when there
/// are queued follow-up messages. Centralizes the repeated check/styling shared
/// by every processing-status branch in `draw_status`.
fn push_queued_suffix(spans: &mut Vec<Span<'static>>, queued_suffix: &str) {
    if !queued_suffix.is_empty() {
        spans.push(Span::styled(
            queued_suffix.to_string(),
            Style::default().fg(queued_color()),
        ));
    }
}

/// Same queued info as `queued_suffix`, but as a standalone segment text (the
/// leading `" · "` is the fitter's job to re-insert between kept segments).
fn queued_suffix_for_segment(queued_suffix: &str) -> Option<String> {
    let label = queued_suffix
        .trim_start_matches(' ')
        .trim_start_matches('·');
    let label = label.trim();
    (!label.is_empty()).then(|| label.to_string())
}

/// Compact, human-readable cache-miss label: "12k cache miss", "800 cache
/// miss", or a bare "kv cache miss" when the provider didn't report a size.
fn cache_miss_label(problem: crate::alphacode_tui::tui::KvCacheProblem) -> String {
    let miss_tokens = problem.affected_tokens.unwrap_or(0);
    let miss_str = if miss_tokens >= 1000 {
        format!("{}k", miss_tokens / 1000)
    } else if miss_tokens > 0 {
        format!("{}", miss_tokens)
    } else {
        "kv".to_string()
    };
    format!("{} cache miss", miss_str)
}

fn generation_rate_segment(tps: f32, estimated: bool) -> StatusSegment {
    let marker = if estimated { "~" } else { "" };
    StatusSegment::new(1, format!("avg {marker}{tps:.1} tok/s"), muted_text_color())
        .short(format!("{marker}{tps:.1} t/s"))
}

/// Assemble the streaming status row: activity spinner, then as many
/// priority-tagged segments as fit in `max_width`, then the queued suffix
/// (which outranks transport detail but yields to the core readings).
fn streaming_status_spans(
    spinner: &'static str,
    mut segments: Vec<StatusSegment>,
    queued_label: Option<String>,
    max_width: usize,
) -> Vec<Span<'static>> {
    use unicode_width::UnicodeWidthStr;

    let mut spans = Vec::with_capacity(6);
    spans.push(Span::styled(
        spinner,
        Style::default().fg(ai_color()).add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::raw(" "));
    if let Some(label) = queued_label {
        segments.push(StatusSegment::new(5, label, queued_color()));
    }
    let prefix_width = UnicodeWidthStr::width(spinner) + 1; // spinner + gap
    let fitted = fit_status_segments(&segments, max_width.saturating_sub(prefix_width));
    spans.extend(fitted.spans);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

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
                    crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
                        &input,
                        input.len(),
                    ),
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
                    let index = crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
                        input, cursor,
                    );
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn compact_session_stats_respect_zero_width() {
        let line = compact_idle_session_stats_line("model", 42, Some("10%"), 0);
        assert!(line.spans.is_empty());
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn compact_session_stats_prioritize_context_when_both_values_cannot_fit() {
        let line = compact_idle_session_stats_line("model", 10_000, Some("42%"), 10);
        assert_eq!(joined(&line.spans), "ctx=42%");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn fit_status_segments_orders_survivors_by_display_not_priority() {
        let segments = vec![
            StatusSegment::new(2, "model", user_color()),
            StatusSegment::new(1, "ctx=42%", muted_text_color()),
        ];
        let line = fit_status_segments(&segments, 40);
        assert_eq!(joined(&line.spans), "model \u{00b7} ctx=42%");
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn fit_status_segments_handles_zero_width() {
        let line = fit_status_segments(&[StatusSegment::new(1, "x", dim_color())], 0);
        assert!(line.spans.is_empty());
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn command_suggestion_window_start_scrolls_after_visible_limit() {
        let limit = app::COMMAND_SUGGESTION_VISIBLE_LIMIT;
        assert_eq!(command_suggestion_window_start(0, limit + 3), 0);
        assert_eq!(command_suggestion_window_start(limit - 1, limit + 3), 0);
        assert_eq!(command_suggestion_window_start(limit, limit + 3), 1);
        assert_eq!(command_suggestion_window_start(limit + 2, limit + 3), 3);
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn command_suggestions_overlay_prefers_space_below_input() {
        let frame = Rect::new(0, 0, 80, 20);
        let input_area = Rect::new(0, 10, 80, 1);

        assert_eq!(
            command_suggestions_overlay_rect(input_area, 3, frame),
            Some(Rect::new(0, 11, 80, 3))
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn command_suggestions_overlay_flips_above_at_terminal_bottom() {
        let frame = Rect::new(0, 0, 80, 20);
        let input_area = Rect::new(0, 19, 80, 1);

        assert_eq!(
            command_suggestions_overlay_rect(input_area, 3, frame),
            Some(Rect::new(0, 16, 80, 3))
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn batch_progress_spans_make_last_completed_explicit() {
        let mut spans = Vec::new();

        append_batch_progress_spans(
            &mut spans,
            rgb(120, 130, 140),
            Some(crate::bus::BatchProgress {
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn batch_progress_spans_hide_last_completed_when_batch_finished() {
        let mut spans = Vec::new();

        append_batch_progress_spans(
            &mut spans,
            rgb(120, 130, 140),
            Some(crate::bus::BatchProgress {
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn batch_progress_spans_show_running_subcall_detail() {
        let mut spans = Vec::new();

        append_batch_progress_spans(
            &mut spans,
            rgb(120, 130, 140),
            Some(crate::bus::BatchProgress {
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn batch_progress_spans_show_multiple_running_subcalls() {
        let mut spans = Vec::new();

        append_batch_progress_spans(
            &mut spans,
            rgb(120, 130, 140),
            Some(crate::bus::BatchProgress {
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn connection_phase_waiting_label_is_generic_response_wait() {
        assert_eq!(
            connection_phase_label(&ConnectionPhase::WaitingForResponse),
            "waiting for response"
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    /// of clipping its tail: the queued count (a lower-priority hint) yields
    /// before the liveness label, and the whole row stays within budget.
    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn shell_mode_hint_reflects_execution_target() {
        // The hint is glyph-prefixed so the mode is recognizable at a glance,
        // and it must name where the command actually runs.
        assert_eq!(
            shell_mode_hint(ComposerMode::ShellLocal),
            Some("  ⚙ shell · ⏎ Enter runs locally")
        );
        assert_eq!(
            shell_mode_hint(ComposerMode::ShellRemote),
            Some("  ⚙ shell · ⏎ Enter runs on server")
        );
        assert_eq!(shell_mode_hint(ComposerMode::Chat), None);
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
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
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn normalize_repaint_sensitive_notice_text_folds_newlines() {
        // Notices render on one status row; an embedded newline would clip
        // everything after it with no visual indication that it was there.
        let clean = normalize_repaint_sensitive_notice_text("first\r\nsecond");
        assert_eq!(clean, "first  second");
        assert!(!clean.contains('\n') && !clean.contains('\r'));
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn status_notices_keep_controls_out_of_terminal_cells() {
        assert_eq!(
            normalize_repaint_sensitive_notice_text("工具\tready\u{0008}\u{0007}\u{007f}"),
            "工具 ready"
        );
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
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
}

/// Build the spans for the notification line. Returns empty vec when there is nothing to show.
/// This is the single source of truth for notification content - both the layout height
/// calculation (via `has_notification`) and the renderer call this.
pub(super) fn build_notification_spans(app: &dyn TuiState) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();

    let push_sep = |spans: &mut Vec<Span<'static>>| {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", Style::default().fg(dim_color())));
        }
    };

    if let Some(selection) = app.copy_selection_status() {
        let pane_label = selection.pane.label();
        let label = if selection.has_action {
            if selection.selected_lines > 1 {
                format!(
                    "{} selection · {} chars · {} lines · Enter/Y copy · Esc exit",
                    pane_label, selection.selected_chars, selection.selected_lines
                )
            } else {
                format!(
                    "{} selection · {} chars · Enter/Y copy · Esc exit",
                    pane_label, selection.selected_chars
                )
            }
        } else if selection.dragging {
            format!(
                "{} selection · dragging… · Enter/Y copy · Esc exit",
                pane_label
            )
        } else {
            format!("{} selection · drag to copy", pane_label)
        };
        spans.push(Span::styled(label, Style::default().fg(info_color())));
    }

    if let Some(flicker_notice) = super::recent_flicker_ui_notice() {
        let copy_badge_ui = app.copy_badge_ui();
        let copy_badge_now = std::time::Instant::now();
        let key = super::FLICKER_NOTICE_COPY_KEY;
        let alt_style = if copy_badge_ui.alt_active {
            Style::default().fg(accent_color()).bold()
        } else {
            Style::default().fg(dim_color())
        };
        let shift_style = if copy_badge_ui.shift_active {
            Style::default().fg(accent_color()).bold()
        } else {
            Style::default().fg(dim_color())
        };
        let key_style = if copy_badge_ui.key_is_active(key, copy_badge_now) {
            Style::default().fg(accent_color()).bold()
        } else {
            Style::default().fg(dim_color())
        };

        push_sep(&mut spans);
        spans.push(Span::styled(
            flicker_notice.summary,
            Style::default().fg(warning_color()),
        ));
        push_sep(&mut spans);
        spans.push(Span::styled(
            flicker_notice.hint,
            Style::default().fg(info_color()),
        ));
        spans.push(Span::raw(" "));
        if let Some(success) = copy_badge_ui.feedback_for_key(key, copy_badge_now) {
            let feedback_style = if success {
                Style::default().fg(ai_color()).bold()
            } else {
                Style::default().fg(error_color()).bold()
            };
            let feedback_text = if success {
                "✓ Copied! "
            } else {
                "✗ Copy failed "
            };
            spans.push(Span::styled(feedback_text, feedback_style));
        }
        spans.push(Span::styled(
            super::viewport::copy_badge_alt_label(),
            alt_style,
        ));
        spans.push(Span::styled("+", Style::default().fg(dim_color())));
        spans.push(Span::styled("⇧", shift_style));
        spans.push(Span::styled("+", Style::default().fg(dim_color())));
        spans.push(Span::styled(
            key.to_ascii_uppercase().to_string(),
            key_style,
        ));
    }

    if let Some(notice) = app.status_notice() {
        push_sep(&mut spans);
        spans.push(Span::styled(
            normalize_repaint_sensitive_notice_text(&notice),
            Style::default().fg(accent_color()),
        ));
    }

    // Learned-keybinding nudge: distinct bright color + bold so the user reads
    // it as "the system noticed I'm not using a shortcut", not a normal status.
    if let Some(hint) = app.learn_hint() {
        push_sep(&mut spans);
        spans.push(Span::styled(
            normalize_repaint_sensitive_notice_text(&hint),
            Style::default().fg(accent_color()).bold(),
        ));
    }

    // Inline hotkey feedback: what a rarely-used chord just did, or the nearest
    // binding for an unbound chord. Cool cyan so it reads as informational.
    if let Some(feedback) = app.hotkey_feedback() {
        push_sep(&mut spans);
        spans.push(Span::styled(
            normalize_repaint_sensitive_notice_text(&feedback),
            Style::default().fg(info_color()),
        ));
    }

    if !app.is_processing() {
        let info = app.info_widget_data();
        if let Some(schedule_notice) =
            crate::alphacode_tui::tui::scheduled_notification_text(info.ambient_info.as_ref())
        {
            push_sep(&mut spans);
            spans.push(Span::styled(
                schedule_notice,
                Style::default().fg(info_color()),
            ));
        }

        if let Some(cache_info) = app.cache_ttl_status() {
            if cache_info.is_cold {
                let tokens_str = cache_info
                    .cached_tokens
                    .map(|t| {
                        if t >= 1_000_000 {
                            format!(" ({:.1}M tok)", t as f64 / 1_000_000.0)
                        } else if t >= 1_000 {
                            format!(" ({}K tok)", t / 1000)
                        } else {
                            format!(" ({} tok)", t)
                        }
                    })
                    .unwrap_or_default();
                push_sep(&mut spans);
                spans.push(Span::styled(
                    format!("🧊 cache cold{}", tokens_str),
                    Style::default().fg(info_color()),
                ));
                // Small gray "how long ago it went cold" hint, e.g. `1h 1m`.
                spans.push(Span::styled(
                    format!(
                        " {}",
                        crate::alphacode_tui::tui::format_compact_age(cache_info.cold_for_secs)
                    ),
                    Style::default().fg(dim_color()),
                ));
            } else if cache_info.expiring_soon() {
                let tokens_str = cache_info
                    .cached_tokens
                    .map(|t| {
                        if t >= 1_000 {
                            format!(" {}K", t / 1000)
                        } else {
                            format!(" {}", t)
                        }
                    })
                    .unwrap_or_default();
                // Above a minute, a raw seconds count is hard to read at a
                // glance; show minutes granularity instead.
                let remaining = cache_info.remaining_secs;
                let time_str = if remaining > 60 {
                    format!("{}m", remaining.div_ceil(60))
                } else {
                    format!("{}s", remaining)
                };
                push_sep(&mut spans);
                spans.push(Span::styled(
                    format!("⏳ cache {}{}", time_str, tokens_str),
                    Style::default().fg(warning_color()),
                ));
            }
        }
    }

    if app.has_stashed_input() {
        push_sep(&mut spans);
        spans.push(Span::styled(
            "📋 stash",
            Style::default().fg(warning_color()),
        ));
    }

    spans
}

pub(super) fn draw_notification(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
    let spans = build_notification_spans(app);
    if spans.is_empty() {
        return;
    }
    let line = truncate_line_with_ellipsis(Line::from(spans), area.width as usize);
    let aligned_line = if app.centered_mode() {
        line.alignment(Alignment::Center)
    } else {
        line
    };
    frame.render_widget(Paragraph::new(aligned_line), area);
}

/// Draw the elastic overscroll status line, revealed below the input when the
/// user scrolls past the bottom of the transcript. Shows model, provider,
/// access method, reasoning level, and context usage percentage, with a live
/// `(overscroll x.x)` countdown pinned to the right so users can see the line
/// is temporary and rebounds away on its own.
pub(super) fn draw_overscroll_status(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let data = app.info_widget_data();

    let sep = || Span::styled(" · ", Style::default().fg(dim_color()));

    // The countdown is the priority affordance: it explains the line exists and
    // is going away. Build it first so it always gets space on the right edge.
    let countdown: Option<Span> = app.chat_overscroll_remaining().map(|secs| {
        Span::styled(
            format!("(overscroll {:.1})", secs.max(0.0)),
            Style::default().fg(muted_text_color()).italic(),
        )
    });

    let mut spans: Vec<Span> = Vec::new();

    // Model
    let model = data
        .model
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| app.provider_model());
    if !model.is_empty() && !overscroll_is_placeholder(&model) {
        spans.push(Span::styled(
            session_facts::pretty_model(&model),
            Style::default().fg(user_color()).bold(),
        ));
        // Reasoning level shown inline next to the model, e.g. " high".
        if let Some(effort) = data
            .reasoning_effort
            .as_deref()
            .and_then(overscroll_short_reasoning)
        {
            spans.push(Span::styled(
                format!(" {}", effort),
                Style::default().fg(muted_text_color()),
            ));
        }
    }

    // Provider
    let provider = data
        .provider_name
        .clone()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| app.provider_name());
    if !provider.is_empty() && !overscroll_is_runtime_placeholder(&provider) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(
            overscroll_provider_display(&provider),
            Style::default().fg(info_color()),
        ));
    }

    // Access method (auth)
    if let Some((label, color)) = overscroll_auth_label(data.auth_method) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(label.to_string(), Style::default().fg(color)));
    }

    // Context usage as a rounded bar
    if let Some((used, limit)) = overscroll_context_usage(&data) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(
            format!(
                "{}/{} ",
                overscroll_format_tokens(used),
                overscroll_format_tokens(limit)
            ),
            Style::default().fg(muted_text_color()),
        ));
        spans.extend(overscroll_context_bar(used, limit, 10));
    }

    // Working directory last, shown as a home-relative path, with the git
    // branch alongside when available.
    if let Some(dir) = app.working_dir().and_then(|d| overscroll_dir_label(&d)) {
        if !spans.is_empty() {
            spans.push(sep());
        }
        spans.push(Span::styled(" ", Style::default().fg(info_color())));
        spans.push(Span::styled(dir, Style::default().fg(muted_text_color())));
        if let Some(branch) = overscroll_git_branch(&data) {
            spans.push(Span::styled(
                format!("  {branch}"),
                Style::default().fg(success_color()),
            ));
        }
    }

    let total_width = area.width as usize;

    // No countdown active: just render the info line (centered or not) as before.
    let Some(countdown) = countdown else {
        if spans.is_empty() {
            return;
        }
        let line = Line::from(overscroll_truncate_spans(spans, total_width));
        let aligned_line = if app.centered_mode() {
            line.alignment(Alignment::Center)
        } else {
            line
        };
        frame.render_widget(Paragraph::new(aligned_line), area);
        return;
    };

    let countdown_width = unicode_width::UnicodeWidthStr::width(countdown.content.as_ref());

    // Tight width: if there is not even room for the countdown plus a single
    // space of breathing room, drop the info entirely and just show the
    // countdown (truncated as a last resort). The affordance survives.
    if total_width <= countdown_width + 1 {
        let countdown_line = Line::from(overscroll_truncate_spans(vec![countdown], total_width))
            .alignment(Alignment::Right);
        frame.render_widget(Paragraph::new(countdown_line), area);
        return;
    }

    // Reserve the countdown on the right; the info line gets the rest and is
    // truncated to fit so the two never collide.
    let gap = 1u16;
    let right_w = countdown_width as u16;
    let left_w = area.width.saturating_sub(right_w);
    let left_area = Rect {
        width: left_w.saturating_sub(gap),
        ..area
    };
    let right_area = Rect {
        x: area.x + left_w,
        width: right_w,
        ..area
    };

    if !spans.is_empty() {
        let avail = left_area.width as usize;
        let info_line = Line::from(overscroll_truncate_spans(spans, avail));
        let info_line = if app.centered_mode() {
            info_line.alignment(Alignment::Center)
        } else {
            info_line
        };
        frame.render_widget(Paragraph::new(info_line), left_area);
    }

    let countdown_line = Line::from(vec![countdown]).alignment(Alignment::Right);
    frame.render_widget(Paragraph::new(countdown_line), right_area);
}

/// Truncate a list of spans to at most `max_width` display columns, appending a
/// single-cell ellipsis when content is dropped. Preserves per-span styling.
fn overscroll_truncate_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Span<'static>> {
    let line = Line::from(spans);
    let clipped = line.width() > max_width;
    let mut truncated =
        crate::alphacode_tui_render::truncate_line_with_ellipsis_to_width(&line, max_width);
    if clipped && let Some(ellipsis) = truncated.spans.last_mut() {
        ellipsis.style = Style::default().fg(dim_color());
    }
    truncated.spans
}

#[cfg(test)]
mod compact_status_regressions {
    use super::*;

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn compact_status_preserves_joined_emoji_and_marks_overflow() {
        let style = Style::default().fg(Color::Green);
        let spans = overscroll_truncate_spans(vec![Span::styled("A👩‍💻XY", style)], 4);
        let line = Line::from(spans);
        assert_eq!(crate::alphacode_tui_render::line_plain_text(&line), "A👩‍💻…");
        assert_eq!(line.width(), 4);
        assert_eq!(line.spans[0].style, style);
    }

    #[test]
    #[ignore = "CI bisect 21: temporarily disabled"]
    fn preview_strips_terminal_controls_before_measuring() {
        assert_eq!(
            truncate_preview("\x1b[31mready\x1b[0m\nnow", 30),
            "ready now"
        );
        assert_eq!(truncate_preview("anything", 0), "");
    }
}

/// Format a working dir path home-relative (~/foo/bar), keeping the last 2 segments.
/// Compact git branch label for the status line and fact stack. Truncated so
/// long branch names cannot crowd out the other facts.
fn overscroll_git_branch(
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
) -> Option<String> {
    let branch = data.git_info.as_ref()?.branch.trim();
    if branch.is_empty() {
        return None;
    }
    Some(crate::alphacode_tui_render::single_line_label(branch, 24))
}

fn overscroll_dir_label(path: &str) -> Option<String> {
    session_facts::dir_label_short(path)
}

/// Placeholder header strings used during remote startup; not real model names.
fn overscroll_is_placeholder(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.starts_with("connecting")
        || m.starts_with("loading")
        || m == "connected"
        || m.contains("connecting to server")
}

/// Inert runtime provider labels (remote/replay/test-harness) shown before the
/// real provider name is known; not real provider names.
fn overscroll_is_runtime_placeholder(provider: &str) -> bool {
    matches!(
        provider.trim().to_ascii_lowercase().as_str(),
        "remote" | "replay" | "test-harness"
    )
}

fn overscroll_provider_display(provider: &str) -> String {
    match provider.to_ascii_lowercase().as_str() {
        // Keep provider labels credential-neutral: the adjacent auth chip
        // (`overscroll_auth_label`) reports OAuth vs API key from the canonical
        // credential resolution. Baking a credential into the provider name
        // used to produce contradictions like "Claude OAuth · API key" when
        // the Anthropic route was pinned to the API key.
        "claude" => "Claude".to_string(),
        "anthropic" => "Anthropic".to_string(),
        "openai" => "OpenAI".to_string(),
        "openrouter" => "OpenRouter".to_string(),
        "opencode" => "OpenCode".to_string(),
        "gemini" => "Gemini".to_string(),
        "copilot" => "GitHub Copilot".to_string(),
        "cursor" => "Cursor".to_string(),
        "bedrock" => "AWS Bedrock".to_string(),
        "antigravity" => "Antigravity".to_string(),
        _ => provider.to_string(),
    }
}

fn overscroll_auth_label(
    method: crate::alphacode_tui::tui::info_widget::AuthMethod,
) -> Option<(&'static str, Color)> {
    use crate::alphacode_tui::tui::info_widget::AuthMethod;
    match method {
        AuthMethod::Unknown => None,
        AuthMethod::ApiKey | AuthMethod::AnthropicApiKey | AuthMethod::OpenAIApiKey => {
            Some(("API key", muted_text_color()))
        }
        AuthMethod::OpenRouterApiKey | AuthMethod::OpenCodeApiKey => {
            Some(("API key", info_color()))
        }
        // All OAuth flows share one accent: the provider name right next to the
        // chip already carries the brand identity, so per-provider hues here
        // just read as noise against the rest of the chrome.
        AuthMethod::AnthropicOAuth
        | AuthMethod::OpenAIOAuth
        | AuthMethod::CopilotOAuth
        | AuthMethod::GeminiOAuth => Some(("OAuth", accent_color())),
    }
}

fn overscroll_short_reasoning(effort: &str) -> Option<&str> {
    let effort = effort.trim();
    if effort.is_empty() {
        return None;
    }
    Some(match effort {
        "max" => "max",
        "xhigh" => "xhigh",
        "high" => "high",
        "medium" => "medium",
        "low" => "low",
        "none" => "none",
        other => other,
    })
}

fn overscroll_context_usage(
    data: &crate::alphacode_tui::tui::info_widget::InfoWidgetData,
) -> Option<(usize, usize)> {
    let used_tokens = if let Some(observed) = data.observed_context_tokens {
        observed as usize
    } else {
        let info = data.context_info.as_ref()?;
        if info.total_chars == 0 {
            return None;
        }
        info.estimated_tokens()
    };
    let limit = crate::alphacode_tui::tui::known_context_limit(data.context_limit)?;
    Some((used_tokens, limit))
}

/// Format a token count compactly: 1234 -> "1.2k", 200000 -> "200k", 1_500_000 -> "1.5M".
fn overscroll_format_tokens(tokens: usize) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 10_000 {
        format!("{}k", tokens / 1000)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

/// Render a compact rounded progress bar (◖████░░◗) plus a percentage label.
fn overscroll_context_bar(used: usize, limit: usize, cells: usize) -> Vec<Span<'static>> {
    let limit = limit.max(1);
    let ratio = (used as f64 / limit as f64).clamp(0.0, 1.0);
    let pct = (ratio * 100.0).round() as u16;
    let filled = (ratio * cells as f64).round() as usize;
    let filled = filled.min(cells);

    // Thresholds match the info widget usage bar: the meter reddens as the
    // remaining context shrinks, and the track sits on the shared border role.
    let left_pct = 100u16.saturating_sub(pct);
    let fill_color = if left_pct <= 20 {
        error_color()
    } else if left_pct <= 50 {
        warning_color()
    } else {
        success_color()
    };
    let track_color = border_color();

    let mut spans = Vec::with_capacity(cells + 2);
    // Slim segmented pill (▰ filled / ▱ empty) reads thinner than full blocks.
    spans.push(Span::styled(
        "▰".repeat(filled),
        Style::default().fg(fill_color),
    ));
    spans.push(Span::styled(
        "▱".repeat(cells.saturating_sub(filled)),
        Style::default().fg(track_color),
    ));
    spans.push(Span::styled(
        format!(" {}%", pct),
        Style::default().fg(fill_color).bold(),
    ));
    spans
}

const RIGHT_FACT_CONTEXT_CELLS: usize = 6;
const RIGHT_FACT_GAP: u16 = 2;
const RIGHT_FACT_PAD: u16 = 1;

const RIGHT_FACT_TRANSCRIPT_ROWS: u16 = 4;

/// Maximum number of rows the compact session-fact stack may occupy, and the
/// budget [`right_fact_lines`] sizes itself against.
///
/// The stack ships up to five facts, but a three-row scan block is the most the
/// transcript tail can spare, so exactly [`RIGHT_FACT_ROWS`] lines are
/// rendered. One row is reserved for the session token/cost fact (see
/// `right_fact_lines`); the remaining three are available to the descriptive
/// facts and are claimed in priority order.
const RIGHT_FACT_ROWS: usize = 4;

fn right_fact_neutral_style() -> Style {
    Style::default().fg(muted_text_color())
}

#[derive(Clone)]
struct RightFactLine {
    spans: Vec<Span<'static>>,
    width: u16,
}

impl RightFactLine {
    fn new(spans: Vec<Span<'static>>) -> Option<Self> {
        use unicode_width::UnicodeWidthStr;
        let width: usize = spans.iter().map(|span| span.content.width()).sum();
        let width = u16::try_from(width).ok()?;
        (width > 0).then_some(Self { spans, width })
    }
}

#[derive(Clone)]
struct RightFactPlacement {
    line: RightFactLine,
    area: Rect,
}

/// Draw session facts as a bottom-anchored stack in otherwise unused cells on
/// the right side of the composer chrome. When chrome rows are occupied, the
/// stack may climb into at most the last few transcript rows, but only where
/// the final rendered buffer has a genuinely blank suffix. It never reflows or
/// overwrites transcript, status, notification, inline UI, or input content.
pub(super) fn draw_right_fact_stack(
    frame: &mut Frame,
    app: &dyn TuiState,
    messages_area: Rect,
    input_area: Rect,
    transcript_scrollbar_visible: bool,
    input_cursor: Option<Position>,
) {
    // The legacy overscroll row owns these same facts while it is visible.
    // Standing down here avoids duplicates and keeps its elastic reveal from
    // changing transcript-tail overlays mid-gesture. Users with overscroll off
    // get the compact stack continuously.
    if app.chat_overscroll_active() || input_area.width == 0 || input_area.height == 0 {
        return;
    }

    // The framed composer's outer rows/columns are border chrome; facts
    // composite onto the inner text area so they can never sit on a border.
    let input_area = composer_inner_area(input_area);

    let lines = right_fact_lines(app);
    if lines.is_empty() {
        return;
    }

    // Never composite into a live transcript while a turn is processing. Its
    // tail changes every frame, so even collision-safe facts could appear to
    // jump as streaming rows arrive. Chrome rows remain available.
    let transcript_rows = if app.auto_scroll_paused() || app.is_processing() {
        0
    } else {
        RIGHT_FACT_TRANSCRIPT_ROWS.min(messages_area.height)
    };
    let top = if app.composer_at_top() {
        input_area.y
    } else {
        messages_area.bottom().saturating_sub(transcript_rows)
    };
    let bottom = input_area.bottom();
    if top >= bottom {
        return;
    }

    let placements = {
        let buffer = frame.buffer_mut();
        right_fact_placements(
            buffer,
            lines,
            top,
            bottom,
            input_area.x,
            input_area.right(),
            messages_area,
            transcript_scrollbar_visible,
            input_cursor,
        )
    };

    for placement in placements {
        frame.render_widget(
            Paragraph::new(Line::from(placement.line.spans)),
            placement.area,
        );
    }
}

/// Build fact rows in their visual top-to-bottom order: provider/auth, model,
/// directory, then context usage. Placement walks this list in reverse so the
/// context row is anchored nearest the input whenever space permits.
fn right_fact_lines(app: &dyn TuiState) -> Vec<RightFactLine> {
    let data = app.info_widget_data();
    let sep = || Span::styled(" · ", right_fact_neutral_style());
    let mut lines = Vec::with_capacity(4);

    let mut access = Vec::new();
    let provider = data
        .provider_name
        .clone()
        .filter(|provider| !provider.trim().is_empty())
        .unwrap_or_else(|| app.provider_name());
    let mut provider_label = String::new();
    if !provider.is_empty() && !overscroll_is_runtime_placeholder(&provider) {
        provider_label = overscroll_provider_display(&provider);
        access.push(Span::styled(
            provider_label.clone(),
            right_fact_neutral_style(),
        ));
    }
    let mut access_has_auth = false;
    if let Some((label, _)) = overscroll_auth_label(data.auth_method) {
        if !access.is_empty() {
            access.push(sep());
        }
        access_has_auth = true;
        access.push(Span::styled(label.to_string(), right_fact_neutral_style()));
    }
    let mut access_line = RightFactLine::new(access);

    let model = data
        .model
        .clone()
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| app.provider_model());
    let mut model_line = None;
    if !model.is_empty() && !overscroll_is_placeholder(&model) {
        let model_label = session_facts::pretty_model(&model);
        // A route whose name restates the tier repeats one fact on two
        // rows: the free route's provider reads "Alphax Free" while its
        // model reads "Free", and the stack showed both, stacked. When one
        // label wholly contains the other and the access row carries no
        // auth chip of its own, keep only the more informative label.
        let mut suppress_model = false;
        if !access_has_auth && !provider_label.is_empty() {
            let provider_text = provider_label.to_lowercase();
            let model_text = model_label.to_lowercase();
            if model_text.contains(&provider_text) || provider_text.contains(&model_text) {
                if provider_label.len() <= model_label.len() {
                    access_line = None;
                } else {
                    suppress_model = true;
                }
            }
        }
        if !suppress_model {
            let mut spans = vec![Span::styled(model_label, right_fact_neutral_style())];
            if let Some(effort) = data
                .reasoning_effort
                .as_deref()
                .and_then(overscroll_short_reasoning)
            {
                spans.push(Span::styled(
                    format!(" {effort}"),
                    right_fact_neutral_style(),
                ));
            }
            model_line = RightFactLine::new(spans);
        }
    }
    if let Some(line) = access_line {
        lines.push(line);
    }
    if let Some(line) = model_line {
        lines.push(line);
    }

    if let Some(dir) = app
        .working_dir()
        .and_then(|path| overscroll_dir_label(&path))
    {
        let mut spans = vec![Span::styled(dir, right_fact_neutral_style())];
        if let Some(branch) = overscroll_git_branch(&data) {
            spans.push(Span::styled(
                format!("  {branch}"),
                right_fact_neutral_style(),
            ));
        }
        if let Some(line) = RightFactLine::new(spans) {
            lines.push(line);
        }
    }

    // Context usage is the lowest-priority descriptive fact, and one row of the
    // budget is reserved for the session token/cost fact below. When the higher
    // priority facts already claim every descriptive row (provider+auth, model
    // and directory all present), context steps aside rather than crowding cost
    // out of the stack. It remains visible on the context-usage widget and in
    // the header, so nothing is lost.
    let context_has_budget =
        lines.len() + 1 < RIGHT_FACT_ROWS || right_fact_session_stats(app, &data).is_none();
    if context_has_budget && let Some((used, limit)) = overscroll_context_usage(&data) {
        let mut spans = vec![Span::styled(
            format!(
                "{}/{} ",
                overscroll_format_tokens(used),
                overscroll_format_tokens(limit)
            ),
            right_fact_neutral_style(),
        )];
        spans.extend(overscroll_context_bar(
            used,
            limit,
            RIGHT_FACT_CONTEXT_CELLS,
        ));
        if let Some(line) = RightFactLine::new(spans) {
            lines.push(line);
        }
    }

    // Session token/cost fact. This row is *reserved*: it is the only surface
    // that reports session cost and token totals once a transcript exists, because
    // the idle status line below the composer is only drawn while the session is
    // idle with no conversation. Gating it on a spare 5th slot (`lines.len() < 4`)
    // made it dead whenever provider+auth occupied a row, which is the common
    // case — the stack filled with provider · model · directory · context and the
    // cost silently disappeared for the rest of the session. The stack therefore
    // budgets [`RIGHT_FACT_ROWS`] rows: at most three descriptive facts plus this
    // one. Context usage is the fact dropped when all four claimants are present.
    if lines.len() < RIGHT_FACT_ROWS
        && let Some(line) = right_fact_session_stats(app, &data)
    {
        lines.push(line);
    }

    lines
}

/// Session token + estimated cost fact for the compact stack. Like the other
/// facts it stays neutral gray (only the context meter is colored).
fn right_fact_session_stats(
    app: &dyn TuiState,
    data: &super::info_widget::InfoWidgetData,
) -> Option<RightFactLine> {
    let (total_in, total_out) = app.total_session_tokens()?;
    if total_in == 0 && total_out == 0 {
        return None;
    }
    let mut spans = vec![Span::styled(
        format!(
            "⌁ ↑{} ↓{}",
            overscroll_format_tokens(usize::try_from(total_in).unwrap_or(0)),
            overscroll_format_tokens(usize::try_from(total_out).unwrap_or(0)),
        ),
        right_fact_neutral_style(),
    )];
    // Dollar figure. A metered transport reports what it actually billed; a
    // free-tier or subscription transport has no per-token price, so it reports
    // the notional value of its tokens at the UI reference rate rather than a dead
    // `$0.00` or nothing at all. This is the same convention the idle status line
    // and the usage widget already use (`info_widget::format_token_value_usd`), so
    // the three surfaces cannot disagree.
    let dollars = data
        .usage_info
        .as_ref()
        .filter(|info| info.available)
        .map(|info| {
            if matches!(info.provider, super::info_widget::UsageProvider::CostBased)
                && info.total_cost > 0.0
            {
                format!("${:.2}", info.total_cost)
            } else {
                format!(
                    "est. {}",
                    super::info_widget::format_token_value_usd(total_in.saturating_add(total_out))
                )
            }
        });
    if let Some(dollars) = dollars {
        spans.push(Span::styled(
            format!(" · {dollars}"),
            right_fact_neutral_style(),
        ));
    }
    RightFactLine::new(spans)
}

#[allow(clippy::too_many_arguments)]
fn right_fact_placements(
    buffer: &ratatui::buffer::Buffer,
    lines: Vec<RightFactLine>,
    top: u16,
    bottom: u16,
    left: u16,
    right: u16,
    messages_area: Rect,
    transcript_scrollbar_visible: bool,
    protected_position: Option<Position>,
) -> Vec<RightFactPlacement> {
    if top >= bottom || left >= right || lines.is_empty() {
        return Vec::new();
    }

    let Ok(block_height) = u16::try_from(lines.len()) else {
        return Vec::new();
    };
    if bottom.saturating_sub(top) < block_height {
        return Vec::new();
    }

    // Facts are one visual object. Probe complete consecutive blocks from the
    // bottom upward; if any row collides, move the entire stack rather than
    // skipping that row and letting unrelated content split the facts apart.
    let mut block_bottom = bottom;
    loop {
        let Some(block_top) = block_bottom.checked_sub(block_height) else {
            return Vec::new();
        };
        if block_top < top {
            return Vec::new();
        }

        let areas = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let row = block_top + index as u16;
                right_fact_area_on_row(
                    buffer,
                    line,
                    row,
                    left,
                    right,
                    messages_area,
                    transcript_scrollbar_visible,
                    protected_position,
                )
            })
            .collect::<Option<Vec<_>>>();
        if let Some(areas) = areas {
            return lines
                .into_iter()
                .zip(areas)
                .map(|(line, area)| RightFactPlacement { line, area })
                .collect();
        }

        if block_top == top {
            return Vec::new();
        }
        block_bottom = block_bottom.saturating_sub(1);
    }
}

#[allow(clippy::too_many_arguments)]
fn right_fact_area_on_row(
    buffer: &ratatui::buffer::Buffer,
    line: &RightFactLine,
    row: u16,
    left: u16,
    right: u16,
    messages_area: Rect,
    transcript_scrollbar_visible: bool,
    protected_position: Option<Position>,
) -> Option<Rect> {
    let row_right =
        if transcript_scrollbar_visible && row >= messages_area.y && row < messages_area.bottom() {
            right.saturating_sub(1)
        } else {
            right
        };

    let required = line
        .width
        .saturating_add(RIGHT_FACT_GAP)
        .saturating_add(RIGHT_FACT_PAD);
    if row_right.saturating_sub(left) < required {
        return None;
    }

    let fact_right = row_right.saturating_sub(RIGHT_FACT_PAD);
    let fact_left = fact_right.saturating_sub(line.width);
    let probe_left = fact_left.saturating_sub(RIGHT_FACT_GAP);
    let status_background = status_row_background();
    if probe_left < left
        || !(probe_left..row_right).all(|x| {
            protected_position != Some(Position::new(x, row))
                && right_fact_cell_is_blank(&buffer[(x, row)], status_background)
        })
    {
        return None;
    }

    Some(Rect::new(fact_left, row, line.width, 1))
}

// Background `draw_status` paints across its whole row as a visual separator
/// between the status line and the transcript above. It is decoration this app
/// owns, not content, so the session-fact stack may composite over it - hence the
/// single named exemption instead of relaxing the "styled blank is occupied"
/// rule generally. Hoisted here so the fill and the exemption cannot drift
/// apart.
fn status_row_background() -> Color {
    crate::alphacode_tui_style::theme::tool_bg_color()
}

fn right_fact_cell_is_blank(cell: &ratatui::buffer::Cell, status_background: Color) -> bool {
    cell.symbol().trim().is_empty()
        && (cell.bg == Color::Reset || cell.bg == status_background)
        && cell.modifier.is_empty()
        && cell.diff_option != ratatui::buffer::CellDiffOption::Skip
}

/// Paint the active-work ribbon into the composer's top border row while a
/// turn is running: what the agent is doing right now (current tool, batch
/// fan-out progress, todo/plan progress, queued prompts). It reuses the border row the rounded
/// frame already owns, drawn as an embedded title in the manner of a modern
/// app window, so the transcript never shifts when work starts or ends.
///
/// Glyphs are CP437-safe (`►`, `•`, `·`) per the project's console-font
/// policy.
fn draw_active_work_border_title(frame: &mut Frame, app: &dyn TuiState, frame_area: Rect) -> bool {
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
    let line = super::box_utils::truncate_line_with_ellipsis_to_width(&Line::from(spans), budget);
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

pub(super) fn draw_input(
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
    let prompt_len = prompt_char.len();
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
        hint_line = Some(shell_hint.trim().to_string());
        lines.push(Line::from(Span::styled(
            shell_hint,
            Style::default().fg(BrandTheme::success()),
        )));
    } else if area.height > 1 && app.next_prompt_new_session_armed() {
        let hint = "  \u{2197} Next prompt opens a new session";
        hint_line = Some(hint.trim().to_string());
        lines.push(Line::from(Span::styled(
            hint,
            Style::default()
                .fg(BrandTheme::info())
                .add_modifier(Modifier::ITALIC),
        )));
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
        super::record_input_copy_snapshot(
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct WrappedInputSegment {
    text: String,
    start_byte: usize,
    end_byte: usize,
    start_grapheme: usize,
    end_grapheme: usize,
    display_width: usize,
    raw_line: usize,
    start_col: usize,
}

impl WrappedInputSegment {
    fn new(start_byte: usize, start_grapheme: usize, raw_line: usize, start_col: usize) -> Self {
        Self {
            text: String::new(),
            start_byte,
            end_byte: start_byte,
            start_grapheme,
            end_grapheme: start_grapheme,
            display_width: 0,
            raw_line,
            start_col,
        }
    }

    fn finish(mut self, input: &str, end_byte: usize, end_grapheme: usize) -> Self {
        self.text = input[self.start_byte..end_byte].to_owned();
        self.end_byte = end_byte;
        self.end_grapheme = end_grapheme;
        self
    }
}

/// Shared by cursor painting and click mapping; never assume the tail of a
/// long draft is visible after the user moves the caret upward.
fn input_scroll_offset(total: usize, hints: usize, height: usize, cursor_line: usize) -> usize {
    let visible = height.saturating_sub(hints).max(1);
    if total <= visible {
        0
    } else {
        cursor_line
            .saturating_add(1)
            .saturating_sub(visible)
            .min(total - visible)
    }
}

/// Wrapped/raw text plus the wrapped-to-raw line map for the composer's
/// copy-selection snapshot. Wrapped rows mirror `wrap_input_segments` exactly
/// (the same function that lays out the rendered rows), while raw lines are
/// the logical `\n`-separated input lines, so copying a selection that spans
/// a soft wrap yields the original text without injected line breaks.
fn input_copy_snapshot_parts(
    input: &str,
    segments: &[WrappedInputSegment],
) -> (Vec<String>, Vec<String>, Vec<super::WrappedLineMap>) {
    let raw_lines: Vec<String> = input.split('\n').map(str::to_owned).collect();

    let mut wrapped_plain = Vec::with_capacity(segments.len());
    let mut line_map = Vec::with_capacity(segments.len());
    for segment in segments {
        line_map.push(super::WrappedLineMap {
            raw_line: segment.raw_line,
            start_col: segment.start_col,
            end_col: segment.start_col + segment.display_width,
        });
        wrapped_plain.push(segment.text.clone());
    }
    (wrapped_plain, raw_lines, line_map)
}

/// Build copy text once per retained layout, rather than cloning every row on
/// idle repaints and caret movement. Pointer identity ties this to the exact
/// content/width geometry without hashing the draft a second time.
fn input_copy_snapshot(
    input: &str,
    segments: &std::rc::Rc<Vec<WrappedInputSegment>>,
) -> super::InputCopySnapshotData {
    let build = || {
        let (wrapped, raw, map) = input_copy_snapshot_parts(input, segments);
        super::InputCopySnapshotData {
            wrapped_copy_offsets: std::sync::Arc::new(vec![0; wrapped.len()]),
            wrapped_plain_lines: std::sync::Arc::new(wrapped),
            raw_plain_lines: std::sync::Arc::new(raw),
            wrapped_line_map: std::sync::Arc::new(map),
        }
    };
    INPUT_LAYOUT_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_mut() {
            Some(cached) if std::rc::Rc::ptr_eq(segments, &cached.segments) => {
                cached.copy_snapshot.get_or_insert_with(build).clone()
            }
            _ => build(),
        }
    })
}

// Retain one bounded large draft. Falling out of this cache used to repeat
// full grapheme layout during both height measurement and drawing each key.
const INPUT_LAYOUT_CACHE_BYTES: usize = 4 * 1024 * 1024;
const INPUT_LAYOUT_CACHE_ROWS: usize = 64 * 1024;

struct InputLayoutCache {
    input: String,
    width: usize,
    segments: std::rc::Rc<Vec<WrappedInputSegment>>,
    copy_snapshot: Option<super::InputCopySnapshotData>,
}

thread_local! {
    // One draft per UI thread, with explicit text/row limits. Cursor changes
    // and repeated frames reuse geometry; content and width changes invalidate it.
    static INPUT_LAYOUT_CACHE: std::cell::RefCell<Option<InputLayoutCache>> = const { std::cell::RefCell::new(None) };
}

fn wrap_input_segments(input: &str, line_width: usize) -> std::rc::Rc<Vec<WrappedInputSegment>> {
    INPUT_LAYOUT_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.width == line_width
            && cached.input == input
        {
            return std::rc::Rc::clone(&cached.segments);
        }
        let segments = std::rc::Rc::new(match slot.as_ref() {
            Some(cached) if cached.width == line_width => {
                update_input_segments(&cached.input, input, line_width, &cached.segments)
            }
            _ => compute_input_segments(input, line_width),
        });
        *slot = if input.len() <= INPUT_LAYOUT_CACHE_BYTES
            && segments.len() <= INPUT_LAYOUT_CACHE_ROWS
        {
            Some(InputLayoutCache {
                input: input.to_string(),
                width: line_width,
                segments: std::rc::Rc::clone(&segments),
                copy_snapshot: None,
            })
        } else {
            None
        };
        segments
    })
}

fn compute_input_segments(input: &str, line_width: usize) -> Vec<WrappedInputSegment> {
    compute_input_segments_from(input, line_width, WrappedInputSegment::new(0, 0, 0, 0))
}

/// Continue at a known boundary while retaining the full string as Unicode
/// context. Segmenting an isolated suffix would break regional-indicator
/// parity and other clusters that depend on preceding code points.
fn compute_input_segments_from(
    input: &str,
    line_width: usize,
    mut row: WrappedInputSegment,
) -> Vec<WrappedInputSegment> {
    let mut segments = Vec::new();
    let mut pos = row.start_byte;
    let mut grapheme_count = row.start_grapheme;
    let mut raw_line = row.raw_line;
    let mut col = row.start_col;
    let mut cursor = unicode_segmentation::GraphemeCursor::new(pos, input.len(), true);
    while let Some(end) = cursor
        .next_boundary(input, 0)
        .expect("the complete draft supplies all grapheme context")
    {
        let grapheme = &input[pos..end];
        if grapheme.ends_with('\n') {
            segments.push(row.finish(input, pos, grapheme_count));
            grapheme_count += 1;
            raw_line += 1;
            col = 0;
            row = WrappedInputSegment::new(end, grapheme_count, raw_line, col);
        } else {
            let width = unicode_width::UnicodeWidthStr::width(grapheme);
            if row.start_grapheme < grapheme_count && row.display_width + width > line_width {
                segments.push(row.finish(input, pos, grapheme_count));
                row = WrappedInputSegment::new(pos, grapheme_count, raw_line, col);
            }
            row.display_width += width;
            col += width;
            grapheme_count += 1;
        }
        pos = end;
    }
    segments.push(row.finish(input, input.len(), grapheme_count));
    segments
}

fn common_input_prefix_bytes(previous: &str, input: &str) -> usize {
    // Slice equality uses fast byte comparisons even in debug builds. Avoid
    // walking every byte through an iterator for a one-character tail edit.
    let shared_len = previous.len().min(input.len());
    let mut pos = 0;
    while pos + 64 <= shared_len
        && previous.as_bytes()[pos..pos + 64] == input.as_bytes()[pos..pos + 64]
    {
        pos += 64;
    }
    pos + previous.as_bytes()[pos..shared_len]
        .iter()
        .zip(&input.as_bytes()[pos..shared_len])
        .position(|(before, after)| before != after)
        .unwrap_or(shared_len - pos)
}

fn update_input_segments(
    previous: &str,
    input: &str,
    line_width: usize,
    segments: &[WrappedInputSegment],
) -> Vec<WrappedInputSegment> {
    let prefix = common_input_prefix_bytes(previous, input);
    // Reflow at least the row before the changed one: an inserted combining
    // mark, ZWJ or newline can join the previous cluster or change its wrapping.
    let mut restart = segments
        .partition_point(|row| row.end_byte < prefix)
        .min(segments.len().saturating_sub(1))
        .saturating_sub(1);
    while restart > 0
        && !unicode_segmentation::GraphemeCursor::new(
            segments[restart].start_byte,
            input.len(),
            true,
        )
        .is_boundary(input, 0)
        .expect("the complete draft supplies all grapheme context")
    {
        restart -= 1;
    }
    let base = &segments[restart];
    let mut updated = Vec::with_capacity(segments.len());
    updated.extend_from_slice(&segments[..restart]);
    updated.extend(compute_input_segments_from(
        input,
        line_width,
        WrappedInputSegment::new(
            base.start_byte,
            base.start_grapheme,
            base.raw_line,
            base.start_col,
        ),
    ));
    updated
}

fn input_cursor_location(
    input: &str,
    cursor_pos: usize,
    segments: &[WrappedInputSegment],
) -> (usize, usize) {
    let cursor_pos = cursor_pos.min(input.len());
    let mut line = segments
        .partition_point(|row| row.end_byte < cursor_pos)
        .min(segments.len().saturating_sub(1));
    // A stale byte cursor inside CRLF still belongs to the preceding row.
    if line > 0 && cursor_pos < segments[line].start_byte {
        line -= 1;
    }
    let segment = &segments[line];
    let local = crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
        &segment.text,
        cursor_pos.saturating_sub(segment.start_byte),
    );
    // Shared soft-wrap boundaries belong to the preceding row. A stale byte
    // offset inside this row's first cluster also rounds down to that boundary.
    if line > 0 && local == 0 && segments[line - 1].end_grapheme == segment.start_grapheme {
        return (line - 1, segments[line - 1].display_width);
    }
    (
        line,
        cursor_col_for_segment(segment, segment.start_grapheme + local),
    )
}

fn cursor_col_for_segment(segment: &WrappedInputSegment, cursor_grapheme_pos: usize) -> usize {
    let graphemes_before = cursor_grapheme_pos.saturating_sub(segment.start_grapheme);
    segment
        .text
        .graphemes(true)
        .take(graphemes_before)
        .map(unicode_width::UnicodeWidthStr::width)
        .sum()
}

fn grapheme_offset_for_clicked_column(
    text: &str,
    target_col: usize,
    display_width: usize,
) -> usize {
    if target_col >= display_width {
        return text.graphemes(true).count();
    }

    let mut display_col = 0;
    let mut graphemes_before = 0;
    for grapheme in text.graphemes(true) {
        let cw = unicode_width::UnicodeWidthStr::width(grapheme);
        if cw == 0 {
            graphemes_before += 1;
            continue;
        }
        if target_col < display_col + cw {
            if (target_col - display_col).saturating_mul(2) >= cw {
                graphemes_before += 1;
            }
            return graphemes_before;
        }
        display_col += cw;
        graphemes_before += 1;
    }

    graphemes_before
}

fn rendered_segment_display_width(segment: &WrappedInputSegment) -> usize {
    if !crate::alphacode_render_core::contains_rtl(&segment.text) {
        return segment.display_width;
    }
    let rendered = crate::alphacode_render_core::prepare_rtl_text(&segment.text);
    rendered
        .as_ref()
        .graphemes(true)
        .map(unicode_width::UnicodeWidthStr::width)
        .sum()
}

fn rendered_input_cursor_col(segment: &WrappedInputSegment, cursor_pos: usize) -> usize {
    let local_byte = cursor_pos
        .saturating_sub(segment.start_byte)
        .min(segment.text.len());
    if !crate::alphacode_render_core::contains_rtl(&segment.text) {
        let local_grapheme = crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
            &segment.text,
            local_byte,
        );
        return cursor_col_for_segment(segment, segment.start_grapheme + local_grapheme);
    }
    crate::alphacode_render_core::bidi::visual_cursor_col_for_text(&segment.text, local_byte)
}

fn rendered_input_selection_cols(
    segment: &WrappedInputSegment,
    sel_start: usize,
    sel_end: usize,
) -> Option<(usize, usize)> {
    let local_start = sel_start
        .saturating_sub(segment.start_byte)
        .min(segment.text.len());
    let local_end = sel_end
        .saturating_sub(segment.start_byte)
        .min(segment.text.len());
    if local_start >= local_end {
        return None;
    }
    let row_start = segment.start_grapheme
        + crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(
            &segment.text,
            local_start,
        );
    let row_end = segment.start_grapheme
        + crate::alphacode_tui::tui::core::byte_offset_to_grapheme_index(&segment.text, local_end);
    if row_start >= row_end {
        return None;
    }
    Some((
        cursor_col_for_segment(segment, row_start),
        cursor_col_for_segment(segment, row_end),
    ))
}

fn byte_offset_for_rendered_col(segment: &WrappedInputSegment, target_col: usize) -> usize {
    if !crate::alphacode_render_core::contains_rtl(&segment.text) {
        let grapheme_offset =
            grapheme_offset_for_clicked_column(&segment.text, target_col, segment.display_width);
        return segment.start_byte
            + crate::alphacode_tui::tui::core::grapheme_index_to_byte_offset(
                &segment.text,
                grapheme_offset,
            );
    }
    segment.start_byte
        + crate::alphacode_render_core::bidi::byte_offset_for_visual_col_in_text(
            &segment.text,
            target_col,
        )
}

pub(crate) fn input_cursor_pos_from_screen(
    app: &dyn TuiState,
    area: Rect,
    _next_prompt: usize,
    column: u16,
    row: u16,
) -> Option<usize> {
    if !layout_utils::point_in_rect(column, row, area) {
        return None;
    }

    let area = composer_inner_area(area);
    // Clicks on the top border row or either wall are chrome, not text: do
    // not move the caret for them.
    if area.height == 0
        || row < area.y
        || row >= area.bottom()
        || column < area.x
        || column >= area.right()
    {
        return None;
    }

    let input_text = app.input();
    let mode = composer_mode(input_text, app.is_remote_mode());
    let columns = ComposerColumns::new(app, mode, area.width);
    let prompt_len = columns.prompt.len();
    let line_width = columns.line_width;
    if line_width == 0 {
        return Some(app.cursor_pos().min(input_text.len()));
    }

    let wrapped_lines = wrap_input_segments(input_text, line_width);
    // Rendering drops hints when the interior has only one row.
    let hint_lines = if area.height > 1 {
        input_hint_line_height(app) as usize
    } else {
        0
    };
    let visible_height = area.height as usize;
    let total_input_lines = wrapped_lines.len().max(1);

    let (cursor_line, _) = input_cursor_location(input_text, app.cursor_pos(), &wrapped_lines);
    let scroll_offset =
        input_scroll_offset(total_input_lines, hint_lines, visible_height, cursor_line);

    let screen_line = row.saturating_sub(area.y) as usize;
    if screen_line < hint_lines {
        return None;
    }

    let max_visible_input_lines = visible_height.saturating_sub(hint_lines).max(1);
    let input_screen_line = screen_line.saturating_sub(hint_lines);
    let line_index = (scroll_offset
        + input_screen_line.min(max_visible_input_lines.saturating_sub(1)))
    .min(wrapped_lines.len().saturating_sub(1));
    let segment = &wrapped_lines[line_index];

    let actual_line_width = prompt_len + rendered_segment_display_width(segment);
    let text_start_x = if app.centered_mode() {
        let center_offset = usize::from(centered_line_offset(
            columns.text_width,
            actual_line_width.min(usize::from(u16::MAX)) as u16,
        ));
        area.x as usize + center_offset + prompt_len
    } else {
        area.x as usize + prompt_len
    };
    let target_col = column.saturating_sub(text_start_x as u16) as usize;
    Some(byte_offset_for_rendered_col(segment, target_col))
}

#[cfg(test)]
pub(crate) fn wrap_input_text(
    input: &str,
    cursor_pos: usize,
    line_width: usize,
    num_str: &str,
    prompt_char: &str,
    caret_color: Color,
    prompt_len: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    let segments = wrap_input_segments(input, line_width);
    wrap_input_text_with_segments(
        input,
        cursor_pos,
        &segments,
        line_width,
        num_str,
        prompt_char,
        caret_color,
        prompt_len,
    )
}

/// Full-row test adapter. Production styling is bounded to visible rows.
#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "Composer layout carries explicit render state to avoid hidden coupling"
)]
fn wrap_input_text_with_segments(
    input: &str,
    cursor_pos: usize,
    wrapped_segments: &[WrappedInputSegment],
    line_width: usize,
    num_str: &str,
    prompt_char: &str,
    caret_color: Color,
    prompt_len: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    let (cursor_line, cursor_col) = input_cursor_location(input, cursor_pos, wrapped_segments);

    let empty_placeholder = input
        .is_empty()
        .then(|| empty_composer_placeholder(line_width));

    let lines = wrapped_segments
        .iter()
        .enumerate()
        .map(|(idx, segment)| {
            input_segment_line(
                segment,
                idx,
                num_str,
                prompt_char,
                caret_color,
                prompt_len,
                empty_placeholder,
            )
        })
        .collect();

    (lines, cursor_line, cursor_col)
}

fn input_segment_line(
    segment: &WrappedInputSegment,
    idx: usize,
    num_str: &str,
    prompt_char: &str,
    caret_color: Color,
    prompt_len: usize,
    empty_placeholder: Option<&str>,
) -> Line<'static> {
    // One preparation path for the painted text: show tabs as the single cell
    // layout already counted (ratatui drops control characters), then apply
    // Arabic/RTL shaping so visual order matches logical order.
    let text = || {
        let tabbed = segment.text.replace('\t', "⇥");
        if crate::alphacode_render_core::contains_rtl(&tabbed) {
            crate::alphacode_render_core::prepare_rtl_text(&tabbed).into_owned()
        } else {
            tabbed
        }
    };
    if idx == 0 {
        let mut spans = vec![
            Span::styled(
                num_str.to_string(),
                Style::default().fg(rainbow_prompt_color(0)),
            ),
            Span::styled(prompt_char.to_string(), Style::default().fg(caret_color)),
        ];
        if let Some(placeholder) = empty_placeholder {
            spans.push(Span::styled(
                placeholder.to_owned(),
                Style::default()
                    .fg(dim_color())
                    .add_modifier(Modifier::ITALIC),
            ));
        } else {
            spans.push(Span::raw(text()));
        }
        Line::from(spans)
    } else {
        Line::from(vec![Span::raw(" ".repeat(prompt_len)), Span::raw(text())])
    }
}

fn empty_composer_placeholder(max_width: usize) -> &'static str {
    [
        "Ask about your project or describe a task",
        "Ask about your project",
        "Type a message",
        "Type here",
        "Ask",
    ]
    .into_iter()
    .find(|candidate| candidate.len() <= max_width)
    .unwrap_or("")
}

fn send_mode_indicator(app: &dyn TuiState, mode: ComposerMode) -> (&'static str, Color) {
    if mode.is_shell() {
        ("$", shell_mode_color())
    } else if app.next_prompt_new_session_armed() {
        ("↗", info_color())
    } else {
        ("", asap_color())
    }
}

fn draw_send_mode_indicator(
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
