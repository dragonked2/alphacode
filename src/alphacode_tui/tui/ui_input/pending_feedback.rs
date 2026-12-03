//! Pending feedback.
use super::*;

pub(in crate::alphacode_tui::tui::ui) fn pending_prompt_count(app: &dyn TuiState) -> usize {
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

pub(in crate::alphacode_tui::tui::ui) fn pending_queue_preview(app: &dyn TuiState) -> Vec<String> {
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
pub(super) fn truncate_preview(text: &str, max_width: usize) -> String {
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
pub(in crate::alphacode_tui::tui::ui) fn draw_pending_feedback(
    frame: &mut Frame,
    app: &dyn TuiState,
    area: Rect,
) {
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
            super::super::viewport::truncate_line_in_place_to_width(&mut line, area.width as usize);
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
