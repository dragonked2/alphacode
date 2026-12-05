use super::*;
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use unicode_width::UnicodeWidthStr;

fn inline_view_display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Extra rows reserved so the inline picker can render with one blank
/// breathing row above and below its box (see `picker_spacing`). Granted
/// only when the whole picker fits inside the height cap with room to
/// spare; long lists keep every row for entries.
fn picker_breathing_rows(filtered_len: usize) -> u16 {
    let visible_rows = filtered_len.min(20) as u16;
    let rows_needed = visible_rows.saturating_add(3); // header + rounded border
    if rows_needed.saturating_add(2) <= 20 {
        2
    } else {
        0
    }
}

pub(super) fn inline_ui_height(app: &dyn TuiState) -> u16 {
    match app.inline_ui_state() {
        Some(crate::alphacode_tui::tui::InlineUiStateRef::Interactive(picker)) => {
            let visible_rows = picker.filtered.len().min(20) as u16;
            let rows_needed = visible_rows.saturating_add(3); // header + rounded border
            // Reserve one extra row for the model-picker hotkey hint that is
            // rendered ABOVE the box (outside its border). Shown for runtime model
            // pickers in both focused and preview modes.
            let hint_rows: u16 = if picker.kind == crate::alphacode_tui::tui::PickerKind::Model
                && picker.entries.iter().any(|entry| {
                    matches!(entry.action, crate::alphacode_tui::tui::PickerAction::Model)
                }) {
                1
            } else {
                0
            };
            rows_needed.min(20) + hint_rows + picker_breathing_rows(picker.filtered.len())
        }
        Some(crate::alphacode_tui::tui::InlineUiStateRef::View(view)) => {
            let visible_rows = view.lines.len().clamp(1, 10) as u16;
            let rows_needed = visible_rows.saturating_add(3); // header + rounded border
            rows_needed.min(10)
        }
        None => 0,
    }
}

pub(super) fn draw_inline_ui(frame: &mut Frame, app: &dyn TuiState, area: Rect) {
    match app.inline_ui_state() {
        Some(crate::alphacode_tui::tui::InlineUiStateRef::Interactive(picker)) => {
            // Spend the breathing rows reserved by `inline_ui_height`, but
            // only when the layout actually granted the full requested
            // height: on short terminals the area is already clamped and
            // every row belongs to the picker itself.
            let area = if picker_breathing_rows(picker.filtered.len()) > 0
                && area.height >= inline_ui_height(app)
            {
                crate::alphacode_tui::tui::picker_spacing::with_picker_breathing(area).0
            } else {
                area
            };
            super::inline_interactive_ui::draw_inline_interactive(frame, app, area)
        }
        Some(crate::alphacode_tui::tui::InlineUiStateRef::View(view)) => {
            draw_inline_view(frame, app, view, area)
        }
        None => {}
    }
}

fn draw_inline_view(
    frame: &mut Frame,
    app: &dyn TuiState,
    view: &crate::alphacode_tui::tui::InlineViewState,
    area: Rect,
) {
    let height = area.height as usize;
    let width = area.width as usize;
    if height <= 2 || width <= 2 {
        return;
    }

    let mut content_width = inline_view_display_width(view.title.as_str());
    if let Some(status) = view.status.as_ref() {
        content_width = content_width.max(inline_view_display_width(status.as_str()) + 2);
    }
    for line in &view.lines {
        content_width = content_width.max(inline_view_display_width(line.as_str()));
    }
    let content_width = content_width.min(width.saturating_sub(2)).max(1);
    let outer_width = content_width.saturating_add(2).min(width);
    let horizontal_offset = if app.centered_mode() {
        area.width.saturating_sub(outer_width as u16) / 2
    } else {
        0
    };
    let render_area = Rect {
        x: area.x + horizontal_offset,
        y: area.y,
        width: outer_width as u16,
        height: area.height,
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(
            Style::default().fg(crate::alphacode_tui_style::palette::role_color(
                crate::alphacode_tui_style::palette::Role::PanelBorder,
            )),
        )
        .style(Style::default().bg(crate::alphacode_tui_style::theme::code_bg_color()));
    frame.render_widget(block.clone(), render_area);

    let inner = block.inner(render_area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let mut lines: Vec<Line> = Vec::new();
    let mut header_spans = vec![Span::styled(
        view.title.clone(),
        Style::default()
            .fg(crate::alphacode_tui_style::theme::ai_text())
            .bold(),
    )];
    if let Some(status) = view.status.as_ref() {
        header_spans.push(Span::styled(
            format!("  {}", status),
            Style::default().fg(dim_color()).italic(),
        ));
    }
    lines.push(Line::from(header_spans));

    for line in &view.lines {
        lines.push(Line::from(Span::styled(
            line.clone(),
            Style::default().fg(crate::alphacode_tui_style::theme::muted_text_color()),
        )));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}
