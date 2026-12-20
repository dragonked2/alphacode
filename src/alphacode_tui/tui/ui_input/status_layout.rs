//! Status layout.
use super::*;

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
pub(in crate::alphacode_tui::tui::ui) fn centered_line_offset(
    area_width: u16,
    line_width: u16,
) -> u16 {
    (area_width / 2).saturating_sub(line_width / 2)
}

pub(super) fn truncate_line_with_ellipsis(
    mut line: Line<'static>,
    max_width: usize,
) -> Line<'static> {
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
    super::super::viewport::truncate_line_in_place_to_width(&mut line, max_width - 1);
    line.spans.push(Span::styled("…", ellipsis_style));
    line
}

/// Append the "+N queued" suffix span (in the queued accent color) when there
/// are queued follow-up messages. Centralizes the repeated check/styling shared
/// by every processing-status branch in `draw_status`.
#[cfg(test)]
pub(super) fn push_queued_suffix(spans: &mut Vec<Span<'static>>, queued_suffix: &str) {
    if !queued_suffix.is_empty() {
        spans.push(Span::styled(
            queued_suffix.to_string(),
            Style::default().fg(queued_color()),
        ));
    }
}

/// Same queued info as `queued_suffix`, but as a standalone segment text (the
/// leading `" · "` is the fitter's job to re-insert between kept segments).
pub(super) fn queued_suffix_for_segment(queued_suffix: &str) -> Option<String> {
    let label = queued_suffix
        .trim_start_matches(' ')
        .trim_start_matches('·');
    let label = label.trim();
    (!label.is_empty()).then(|| label.to_string())
}

/// Compact, human-readable cache-miss label: "12k cache miss", "800 cache
/// miss", or a bare "kv cache miss" when the provider didn't report a size.
pub(super) fn cache_miss_label(problem: crate::alphacode_tui::tui::KvCacheProblem) -> String {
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

pub(super) fn generation_rate_segment(tps: f32, estimated: bool) -> StatusSegment {
    let marker = if estimated { "~" } else { "" };
    StatusSegment::new(1, format!("avg {marker}{tps:.1} tok/s"), muted_text_color())
        .short(format!("{marker}{tps:.1} t/s"))
}

/// Assemble the streaming status row: activity spinner, then as many
/// priority-tagged segments as fit in `max_width`, then the queued suffix
/// (which outranks transport detail and remains ahead of optional telemetry).
pub(super) fn streaming_status_spans(
    spinner: &'static str,
    mut segments: Vec<StatusSegment>,
    queued_label: Option<String>,
    max_width: usize,
) -> Vec<Span<'static>> {
    use unicode_width::UnicodeWidthStr;

    if max_width == 0 {
        return Vec::new();
    }
    let spinner_width = UnicodeWidthStr::width(spinner);
    if spinner_width > max_width {
        return vec![Span::styled("·", Style::default().fg(ai_color()))];
    }
    let mut spans = Vec::with_capacity(6);
    spans.push(Span::styled(
        spinner,
        Style::default().fg(ai_color()).add_modifier(Modifier::BOLD),
    ));
    if spinner_width == max_width {
        return spans;
    }
    spans.push(Span::raw(" "));
    if let Some(label) = queued_label {
        // A queued prompt is a user action waiting to be handled. Keep it
        // above throughput, transport, and other optional telemetry so it is
        // still visible when the terminal narrows.
        let short = label
            .strip_suffix(" queued")
            .map(str::to_owned)
            .unwrap_or_else(|| label.clone());
        segments.push(
            StatusSegment::new(1, label, queued_color())
                .short(short)
                .bold(),
        );
    }
    let prefix_width = spinner_width + 1; // spinner + gap
    let fitted = fit_status_segments(&segments, max_width.saturating_sub(prefix_width));
    spans.extend(fitted.spans);
    spans
}
