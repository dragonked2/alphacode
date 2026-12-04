//! Assistant content.
use super::*;

pub(crate) fn render_assistant_message(
    msg: &DisplayMessage,
    width: u16,
    _diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    let centered = markdown::center_code_blocks();
    let wrap_width = centered_wrap_width(width, centered, 96);
    let mut lines = if let Some(segments) = split_plan_segments(&msg.content) {
        render_assistant_segments(&segments, width, wrap_width)
    } else {
        markdown::render_markdown_with_width(&msg.content, Some(wrap_width))
    };
    if centered {
        markdown::recenter_structured_blocks_for_display(&mut lines, width as usize);
    }
    if !msg.tool_calls.is_empty() {
        if lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|span| !span.content.trim().is_empty())
        }) {
            lines.push(Line::default().alignment(ratatui::layout::Alignment::Left));
        }
        lines.extend(render_assistant_tool_call_lines(
            &msg.tool_calls,
            wrap_width,
            centered,
        ));
    }
    lines
}

/// One piece of an assistant message that contains ```plan fenced blocks:
/// either ordinary markdown text or the inner markdown of a plan block.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AssistantSegment {
    Markdown(String),
    Plan(String),
}

/// Split assistant content into markdown/plan segments when it contains at
/// least one ```plan fenced block. Returns `None` when there is no plan block
/// so the common path stays on the plain markdown renderer.
pub(crate) fn split_plan_segments(content: &str) -> Option<Vec<AssistantSegment>> {
    if !content.contains("```plan") {
        return None;
    }

    let mut segments: Vec<AssistantSegment> = Vec::new();
    let mut current = String::new();
    let mut plan_body: Option<String> = None;
    let mut plan_nested_fence = false;
    let mut in_other_fence = false;
    let mut saw_plan = false;

    for line in content.split('\n') {
        let trimmed = line.trim_start();
        if let Some(body) = plan_body.as_mut() {
            let is_fence_line = trimmed.starts_with("```");
            let is_bare_fence = is_fence_line && trimmed.trim_end() == "```";
            if is_bare_fence && !plan_nested_fence {
                let body = plan_body.take().unwrap_or_default();
                plan_nested_fence = false;
                segments.push(AssistantSegment::Plan(body));
            } else {
                if is_fence_line {
                    // A nested fenced block inside the plan (e.g. ```bash ...
                    // ```). Its closing bare fence must not end the plan.
                    plan_nested_fence = !plan_nested_fence;
                }
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(line);
            }
            continue;
        }

        if !in_other_fence
            && trimmed
                .strip_prefix("```plan")
                .is_some_and(|rest| rest.trim().is_empty())
        {
            saw_plan = true;
            plan_nested_fence = false;
            if !current.trim().is_empty() {
                segments.push(AssistantSegment::Markdown(std::mem::take(&mut current)));
            } else {
                current.clear();
            }
            plan_body = Some(String::new());
            continue;
        }

        if trimmed.starts_with("```") {
            in_other_fence = !in_other_fence;
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }

    // Unterminated plan fence (e.g. mid-stream): render what we have as a card.
    if let Some(body) = plan_body.take() {
        segments.push(AssistantSegment::Plan(body));
    }
    if !current.trim().is_empty() {
        segments.push(AssistantSegment::Markdown(current));
    }

    saw_plan.then_some(segments)
}

pub(super) fn render_assistant_segments(
    segments: &[AssistantSegment],
    width: u16,
    wrap_width: usize,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    for segment in segments {
        match segment {
            AssistantSegment::Markdown(text) => {
                if !lines.is_empty() {
                    lines.push(Line::from(""));
                }
                lines.extend(markdown::render_markdown_with_width(text, Some(wrap_width)));
            }
            AssistantSegment::Plan(body) => {
                if !lines.is_empty() {
                    lines.push(Line::from(""));
                }
                lines.extend(render_plan_card(body, width));
            }
        }
    }
    lines
}

/// Render the inner markdown of a ```plan block as a bordered plan card.
pub(crate) fn render_plan_card(body: &str, width: u16) -> Vec<Line<'static>> {
    // A fixed-width box cannot fit a narrow viewport. Keep the whole plan
    // readable as wrapped markdown rather than clipping its border and text.
    if width < 32 {
        let inner_width = usize::from(width.max(1));
        return markdown::wrap_lines(
            markdown::render_markdown_with_width(body, Some(inner_width)),
            inner_width,
        );
    }
    let border_style = Style::default().fg(crate::alphacode_tui_style::theme::border_color());
    let max_box_width = (width.saturating_sub(4) as usize).clamp(28, 100);
    let inner_width = max_box_width.saturating_sub(4).max(8);

    let title = plan_card_title(body);
    let body_without_title = plan_card_body_without_title(body, &title);

    // `render_markdown_with_width` sizes block elements (code, tables, rules)
    // but does not hard-wrap paragraph text; the normal message path wraps
    // later in the pipeline. The card boxes its content immediately and
    // `render_rounded_box` truncates over-long lines, so wrap here to avoid
    // cutting plan text off at the border.
    let rendered = markdown::render_markdown_with_width(&body_without_title, Some(inner_width));
    let mut content: Vec<Line<'static>> = markdown::wrap_lines(rendered, inner_width);
    // Trim leading/trailing blank rows inside the card.
    while content.first().is_some_and(|line| line.width() == 0) {
        content.remove(0);
    }
    while content.last().is_some_and(|line| line.width() == 0) {
        content.pop();
    }
    if content.is_empty() {
        content.push(Line::from(Span::styled(
            "(empty plan)",
            Style::default().fg(dim_color()),
        )));
    }

    render_rounded_box(&title, content, max_box_width, border_style)
}

/// Title for the plan card: the first markdown heading in the body, else "Plan".
pub(super) fn plan_card_title(body: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed
            .strip_prefix("# ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("### "))
        {
            let heading = heading.trim();
            if !heading.is_empty() {
                return format!("📋 {}", heading);
            }
        }
        if !trimmed.is_empty() {
            break;
        }
    }
    "📋 Plan".to_string()
}

/// Remove the first heading line when it was promoted to the card title.
pub(super) fn plan_card_body_without_title(body: &str, title: &str) -> String {
    if title == "📋 Plan" {
        return body.to_string();
    }
    let mut removed = false;
    body.lines()
        .filter(|line| {
            if removed {
                return true;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return true;
            }
            if trimmed.starts_with('#') {
                removed = true;
                return false;
            }
            true
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Render a collapsed/collapsing reasoning trace ("current" mode). The content is
/// sentinel-wrapped dim+italic markup (reasoning lines and/or a `▸ thought for Xs`
/// summary), so it reuses the standard markdown path that styles those runs dim.
pub(crate) fn render_reasoning_message(
    msg: &DisplayMessage,
    width: u16,
    _diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    let centered = markdown::center_code_blocks();
    let wrap_width = centered_wrap_width(width, centered, 96);
    let mut lines = markdown::render_markdown_with_width(&msg.content, Some(wrap_width));
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    lines
}

pub(super) fn render_assistant_tool_call_lines(
    tool_calls: &[String],
    width: usize,
    centered: bool,
) -> Vec<Line<'static>> {
    if tool_calls.is_empty() {
        return Vec::new();
    }

    const TOOL_SEPARATOR: &str = " · ";

    let label = if tool_calls.len() == 1 {
        "tool:"
    } else {
        "tools:"
    };
    let prefix = format!("  {} ", label);
    let prefix_width = prefix.width();
    let available_width = width.max(prefix_width.saturating_add(1));

    let prefix_style = Style::default().fg(tool_color()).dim();
    let separator_style = Style::default().fg(dim_color()).dim();
    let name_style = Style::default().fg(accent_color()).dim();

    let max_width = available_width.saturating_sub(1).max(prefix_width + 1);
    let mut spans = vec![Span::styled(prefix.clone(), prefix_style)];
    let mut current_width = prefix_width;
    let mut shown = 0usize;

    for (idx, tool_name) in tool_calls.iter().enumerate() {
        let separator_width = if shown == 0 {
            0
        } else {
            TOOL_SEPARATOR.width()
        };
        let more_remaining = tool_calls.len().saturating_sub(idx + 1);
        let more_label = if more_remaining > 0 {
            format!("{}+{} more", TOOL_SEPARATOR, more_remaining)
        } else {
            String::new()
        };
        let required = separator_width + tool_name.width() + more_label.width();

        if current_width.saturating_add(required) <= max_width {
            if shown > 0 {
                spans.push(Span::styled(TOOL_SEPARATOR, separator_style));
                current_width = current_width.saturating_add(separator_width);
            }
            spans.push(Span::styled(tool_name.clone(), name_style));
            current_width = current_width.saturating_add(tool_name.width());
            shown += 1;
        } else {
            break;
        }
    }

    if shown < tool_calls.len() {
        let remaining = tool_calls.len() - shown;
        let more_text = if shown == 0 {
            format!("+{} more", remaining)
        } else {
            format!("{}+{} more", TOOL_SEPARATOR, remaining)
        };
        spans.push(Span::styled(more_text, separator_style));
    }

    let mut lines = vec![super::super::truncate_line_with_ellipsis_to_width(
        &Line::from(spans),
        max_width,
    )];

    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width as u16);
        if let Some(line) = lines.first_mut() {
            *line = super::super::truncate_line_with_ellipsis_to_width(line, max_width);
        }
    }

    lines
}

/// Wrap plaintext content into lines without any markdown interpretation.
///
/// System messages are status/notice text and must render verbatim (no bold,
/// headings, list bullets, code fences, etc.). This word-wraps on whitespace
/// and hard-splits tokens that are wider than `wrap_width`, preserving the
/// author's own line breaks and leading indentation. Wrapped continuation
/// lines are hang-indented to match the original line's indentation so that
/// authored plaintext layout (indented commands, aligned blocks) survives.
pub(super) fn render_plaintext_lines(content: &str, wrap_width: usize) -> Vec<Line<'static>> {
    let wrap_width = wrap_width.max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();

    for raw_line in content.split('\n') {
        let raw_line = raw_line.trim_end_matches('\r');
        if raw_line.trim().is_empty() {
            lines.push(Line::from(String::new()));
            continue;
        }

        // Preserve the line's leading indentation (tabs normalized to spaces).
        // Wrapped continuation lines reuse this indent so authored plaintext
        // layout (indented commands, aligned blocks) survives. If the indent
        // leaves no room for content, fall back to no continuation indent.
        let indent: String = raw_line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| if c == '\t' { ' ' } else { c })
            .collect();
        let indent_width = indent.width();
        let cont_indent = if indent_width < wrap_width {
            indent.as_str()
        } else {
            ""
        };
        let body = raw_line.trim_start_matches([' ', '\t']);

        // Width available to content on each wrapped line.
        let avail = wrap_width.saturating_sub(cont_indent.width()).max(1);

        // `current` always begins with the active indent; `content_width`
        // tracks how much real content sits after that indent on this visual
        // line (so we know whether to insert a separating space and when to
        // wrap).
        let mut current = indent.clone();
        let mut content_width = 0usize;

        for word in body.split_whitespace() {
            let word_width = word.width();

            // Hard-split a token wider than the available content width.
            if word_width > avail {
                if content_width > 0 {
                    lines.push(Line::from(std::mem::take(&mut current)));
                }
                for chunk in split_by_display_width(word, avail) {
                    lines.push(Line::from(format!("{}{}", cont_indent, chunk)));
                }
                current = cont_indent.to_string();
                content_width = 0;
                continue;
            }

            let sep = if content_width > 0 { 1 } else { 0 };
            if content_width > 0 && content_width + sep + word_width > avail {
                lines.push(Line::from(std::mem::take(&mut current)));
                current = cont_indent.to_string();
                content_width = 0;
            }
            if content_width > 0 {
                current.push(' ');
                content_width += 1;
            }
            current.push_str(word);
            content_width += word_width;
        }

        lines.push(Line::from(current));
    }

    if lines.is_empty() {
        lines.push(Line::from(String::new()));
    }
    lines
}

/// Render the full alphagrep tool output inline beneath the tool summary line.
/// Each output line is prefixed with a dim left border and indented so it reads
/// as a nested block. Long lines are hard-split to the available width and the
/// block is capped so a giant search result cannot flood the transcript.
pub(super) fn render_alphagrep_output_body(content: &str, row_width: usize) -> Vec<Line<'static>> {
    const MAX_BODY_LINES: usize = 400;
    let border = "    │ ";
    let border_width = UnicodeWidthStr::width(border);
    let avail = row_width.saturating_sub(border_width).max(1);

    let mut out: Vec<Line<'static>> = Vec::new();
    let source_lines: Vec<&str> = content.split('\n').collect();
    let total = source_lines.len();
    let mut truncated_extra = 0usize;

    for raw_line in source_lines {
        if out.len() >= MAX_BODY_LINES {
            truncated_extra = total.saturating_sub(out.len());
            break;
        }
        let raw_line = raw_line.trim_end_matches('\r');
        if raw_line.is_empty() {
            out.push(Line::from(Span::styled(
                border.to_string(),
                Style::default().fg(dim_color()),
            )));
            continue;
        }
        if UnicodeWidthStr::width(raw_line) <= avail {
            out.push(Line::from(vec![
                Span::styled(border.to_string(), Style::default().fg(dim_color())),
                Span::styled(raw_line.to_string(), Style::default().fg(dim_color())),
            ]));
        } else {
            for chunk in split_by_display_width(raw_line, avail) {
                if out.len() >= MAX_BODY_LINES {
                    break;
                }
                out.push(Line::from(vec![
                    Span::styled(border.to_string(), Style::default().fg(dim_color())),
                    Span::styled(chunk, Style::default().fg(dim_color())),
                ]));
            }
        }
    }

    if truncated_extra > 0 {
        out.push(Line::from(Span::styled(
            format!("    │ … {} more lines …", truncated_extra),
            Style::default().fg(dim_color()),
        )));
    }

    out
}
