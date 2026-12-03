//! Swarm cards.
use super::*;

pub(super) fn swarm_notification_style(title: Option<&str>) -> (&'static str, Color, Color) {
    match title.unwrap_or_default() {
        t if t.starts_with("DM from ") => ("✉", rgb(120, 180, 255), rgb(214, 232, 255)),
        t if t.starts_with('#') => ("#", rgb(90, 210, 200), rgb(214, 247, 244)),
        t if t.starts_with("Broadcast") => ("📣", rgb(255, 193, 94), rgb(255, 240, 214)),
        t if t.starts_with("Shared context") => ("💾", rgb(120, 210, 160), rgb(221, 247, 232)),
        t if t.starts_with("File activity") => ("⚠", rgb(255, 160, 120), rgb(255, 228, 214)),
        t if t.starts_with("Task") => ("⚑", rgb(130, 184, 255), rgb(220, 236, 255)),
        // U+2261 IDENTICAL TO, not U+2630 TRIGRAM FOR HEAVEN: the trigram
        // changed from narrow to wide in Unicode 16, so terminals with newer
        // width tables (kitty >= 0.40) render it 2 cells wide while
        // unicode-width crates pinned to older Unicode call it 1. That one-cell
        // disagreement shears every row it appears on (issue seen 2026-07-02:
        // info-widget borders pushed off-screen). Stick to glyphs whose width
        // is stable across Unicode versions.
        t if t.starts_with("Plan") => ("≡", rgb(148, 188, 255), rgb(220, 236, 255)),
        _ => ("◦", rgb(160, 160, 180), rgb(225, 225, 235)),
    }
}

/// Trailing badge text appended to a collapsed swarm tldr line. Kept as
/// constants so click hit-testing and rendering stay in sync.
pub(crate) const SWARM_EXPAND_BADGE: &str = "▸ expand";

pub(crate) const SWARM_COLLAPSE_BADGE: &str = "▾ collapse";

pub(crate) const SWARM_DIFF_EXPAND_BADGE: &str = "▸ diff";

pub(crate) const SWARM_DIFF_COLLAPSE_BADGE: &str = "▾ hide";

pub(crate) const SWARM_AGENT_SNAPSHOT_TITLE: &str = "swarm-agent-snapshot";

pub(crate) fn compact_swarm_await_summary(message: &str) -> String {
    let body = message
        .trim()
        .strip_prefix("🐝 **Swarm await finished**")
        .map(str::trim)
        .unwrap_or_else(|| message.trim());
    let mut done = 0usize;
    let mut total = 0usize;
    let mut in_statuses = false;

    for line in body.lines() {
        let line = line.trim();
        if line == "Member statuses:" {
            in_statuses = true;
            continue;
        }
        if in_statuses && (line == "Completion reports:" || line.ends_with("reports:")) {
            break;
        }
        if !in_statuses || line.is_empty() {
            continue;
        }
        if line.starts_with('✓') {
            done += 1;
            total += 1;
        } else if line.starts_with('✗') {
            total += 1;
        }
    }

    if total > 0 {
        if done == total {
            format!("✓ {done}/{total}")
        } else {
            format!("{done}/{total} finished")
        }
    } else {
        "finished".to_string()
    }
}

pub(crate) fn encode_swarm_agent_snapshot(
    member: &crate::protocol::SwarmMemberStatus,
) -> Option<String> {
    serde_json::to_string(member).ok()
}

pub(super) struct CompactSwarmNotification<'a> {
    pub(super) sender: &'a str,
    pub(super) marker: String,
    pub(super) marker_before_icon: bool,
    pub(super) text_color: Color,
    pub(super) file_activity: bool,
}

pub(super) fn compact_swarm_notification(title: &str) -> Option<CompactSwarmNotification<'_>> {
    let (sender, marker, marker_before_icon, text_color, file_activity) =
        if let Some(sender) = title.strip_prefix("DM from ") {
            (sender, String::new(), false, rgb(214, 232, 255), false)
        } else if let Some(sender) = title.strip_prefix("Task · ") {
            (sender, String::new(), false, rgb(220, 236, 255), false)
        } else if let Some((channel, sender)) = title
            .strip_prefix('#')
            .and_then(|rest| rest.rsplit_once(" · "))
        {
            (
                sender,
                format!("#{channel} · "),
                false,
                rgb(214, 247, 244),
                false,
            )
        } else if let Some(sender) = title.strip_prefix("Broadcast · ") {
            (sender, "📣 ".to_string(), false, rgb(255, 240, 214), false)
        } else if let Some(sender) = title.strip_prefix("Shared context · ") {
            (sender, "💾 ".to_string(), false, rgb(221, 247, 232), false)
        } else if let Some(sender) = title.strip_prefix("File activity · ") {
            (sender, "✎ ".to_string(), false, rgb(255, 228, 214), true)
        } else if let Some(sender) = title.strip_prefix("File conflict · ") {
            (sender, "⚠ ".to_string(), true, rgb(255, 190, 150), true)
        } else {
            let sender = title.strip_prefix("Swarm · ")?;
            (sender, String::new(), false, rgb(225, 225, 235), false)
        };
    let sender = sender.trim();
    (!sender.is_empty()).then_some(CompactSwarmNotification {
        sender,
        marker,
        marker_before_icon,
        text_color,
        file_activity,
    })
}

pub(super) fn render_compact_agent_notification(
    title: &str,
    content: &str,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    let notification = compact_swarm_notification(title)?;
    let icon = crate::id::session_icon(notification.sender);
    let collapsible = crate::alphacode_tui_messages::parse_collapsible_swarm_content(content);
    let (body, badge) = match collapsible {
        Some(parsed) if parsed.expanded => (
            format!("{}\n{}", parsed.tldr, parsed.body.trim()),
            Some(if notification.file_activity {
                SWARM_DIFF_COLLAPSE_BADGE
            } else {
                SWARM_COLLAPSE_BADGE
            }),
        ),
        Some(parsed) => (
            parsed.tldr.to_string(),
            Some(if notification.file_activity {
                SWARM_DIFF_EXPAND_BADGE
            } else {
                SWARM_EXPAND_BADGE
            }),
        ),
        None => (content.trim().to_string(), None),
    };
    let body = if title.starts_with("Shared context · ") {
        body.replace(" = ", " · ")
    } else {
        body
    };
    let text_color = notification.text_color;
    let icon_style = Style::default().fg(rgb(255, 200, 100));
    let body_style = Style::default().fg(text_color);
    let max_width = width.max(1) as usize;
    let body_width = max_width.saturating_sub(3).max(1);
    let mut rendered_body = if body.is_empty() {
        vec![Line::from(Span::styled(String::new(), body_style))]
    } else {
        markdown::render_markdown_with_width(&body, Some(body_width))
    };
    if rendered_body.is_empty() {
        rendered_body.push(Line::from(Span::styled(body, body_style)));
    }

    let mut lines = Vec::new();
    for (index, mut line) in rendered_body.into_iter().enumerate() {
        for span in &mut line.spans {
            if span.style.fg.is_none() {
                span.style.fg = Some(text_color);
            }
        }
        let mut spans = vec![if index == 0 && notification.marker_before_icon {
            Span::styled(format!("{}{} ", notification.marker, icon), body_style)
        } else if index == 0 {
            Span::styled(format!("{} ", icon), icon_style)
        } else {
            Span::raw("   ")
        }];
        if index == 0 && !notification.marker.is_empty() && !notification.marker_before_icon {
            spans.push(Span::styled(notification.marker.clone(), body_style));
        }
        spans.extend(line.spans);
        if index == 0
            && let Some(badge) = badge
        {
            spans.push(Span::styled(
                format!("  {badge}"),
                Style::default().fg(text_color).dim(),
            ));
        }
        lines.push(Line::from(spans));
    }

    if markdown::center_code_blocks() {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    Some(lines)
}

pub(super) fn render_compact_swarm_await(
    title: &str,
    content: &str,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    if title != "🐝 Swarm await" {
        return None;
    }
    let mut lines = vec![Line::from(vec![
        Span::styled("🐝 ", Style::default().fg(rgb(255, 200, 100))),
        Span::styled(
            content.trim().to_string(),
            Style::default().fg(rgb(225, 225, 235)),
        ),
    ])];
    if markdown::center_code_blocks() {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    Some(lines)
}

pub(super) fn render_compact_plan_graph(
    title: &str,
    content: &str,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    let version = title.strip_prefix("Plan graph · ")?.trim();
    let centered = markdown::center_code_blocks();
    let body_width = width.saturating_sub(3).max(1) as usize;
    let mut lines = vec![Line::from(vec![
        Span::styled("🐝 ", Style::default().fg(rgb(255, 200, 100))),
        Span::styled("Plan", Style::default().fg(rgb(148, 188, 255)).bold()),
        Span::styled(
            format!(" · {version}"),
            Style::default().fg(crate::alphacode_tui_style::theme::muted_text_color()),
        ),
    ])];
    let mut fill_rows = 0usize;
    for mut line in markdown::render_markdown_with_width(content.trim(), Some(body_width)) {
        if let Some((_, rows, _)) = mermaid::parse_inline_image_placeholder(&line) {
            fill_rows = rows.saturating_sub(1) as usize;
            lines.push(line);
            continue;
        }
        if fill_rows > 0 {
            fill_rows -= 1;
            lines.push(line);
            continue;
        }
        let mut spans = vec![Span::raw("   ")];
        spans.append(&mut line.spans);
        lines.push(Line::from(spans));
    }
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    Some(lines)
}

pub(super) fn render_compact_plan_update(
    title: &str,
    content: &str,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    title.strip_prefix("Plan · ")?;
    let mut lines = vec![super::super::truncate_line_with_ellipsis_to_width(
        &Line::from(vec![
            Span::styled("🐝 ", Style::default().fg(rgb(255, 200, 100))),
            Span::styled("Plan", Style::default().fg(rgb(148, 188, 255)).bold()),
            Span::styled(
                format!(" · {}", content.trim()),
                Style::default().fg(rgb(225, 225, 235)),
            ),
        ]),
        width.max(1) as usize,
    )];
    if markdown::center_code_blocks() {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    Some(lines)
}

pub(crate) fn render_swarm_message(
    msg: &DisplayMessage,
    width: u16,
    _diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    if msg.title.as_deref() == Some(SWARM_AGENT_SNAPSHOT_TITLE)
        && let Ok(member) = serde_json::from_str::<crate::protocol::SwarmMemberStatus>(&msg.content)
    {
        return crate::alphacode_tui::tui::info_widget::swarm_gallery::render_swarm_chat_card_lines(
            &[member],
            width as usize,
        );
    }

    let centered = markdown::center_code_blocks();
    let title = msg.title.as_deref().unwrap_or("Swarm").trim();
    if let Some(lines) = render_compact_agent_notification(title, &msg.content, width) {
        return lines;
    }
    if let Some(lines) = render_compact_swarm_await(title, &msg.content, width) {
        return lines;
    }
    if let Some(lines) = render_compact_plan_graph(title, &msg.content, width) {
        return lines;
    }
    if let Some(lines) = render_compact_plan_update(title, &msg.content, width) {
        return lines;
    }
    let collapsible = crate::alphacode_tui_messages::parse_collapsible_swarm_content(&msg.content);
    let (content, tldr_line): (String, Option<(String, bool)>) = match collapsible {
        Some(parsed) if !parsed.expanded => (String::new(), Some((parsed.tldr.to_string(), false))),
        Some(parsed) => (
            parsed.body.trim().to_string(),
            Some((parsed.tldr.to_string(), true)),
        ),
        None => (msg.content.trim().to_string(), None),
    };
    let content = content.as_str();
    let (icon, rail_color, text_color) = swarm_notification_style(msg.title.as_deref());
    let header_style = Style::default().fg(rail_color).bold();
    let body_style = Style::default().fg(text_color);

    let content_width = if centered {
        centered_wrap_width(width.saturating_sub(6), true, 96)
    } else {
        width.saturating_sub(4) as usize
    }
    .max(1);
    let block_wrap_width = if centered {
        content_width.saturating_add(2)
    } else {
        width.saturating_sub(1) as usize
    }
    .max(1);

    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("{} {}", icon, title),
        header_style,
    )));

    // Collapsed/expanded tldr line with its toggle badge. The badge is a
    // click target (see `swarm_expand_target_from_screen`) and must stay the
    // trailing token of this line.
    if let Some((tldr, expanded)) = &tldr_line {
        let badge = if *expanded {
            SWARM_COLLAPSE_BADGE
        } else {
            SWARM_EXPAND_BADGE
        };
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(tldr.clone(), body_style),
            Span::styled(
                format!("  {}", badge),
                Style::default().fg(rail_color).dim(),
            ),
        ]));
    }

    let mut body_lines = if content.is_empty() {
        if tldr_line.is_some() {
            Vec::new()
        } else {
            vec![Line::from(Span::styled(String::new(), body_style))]
        }
    } else {
        markdown::render_markdown_with_width(content, Some(content_width))
    };

    if !content.is_empty() {
        // Mermaid/image placeholders must survive untouched: the marker has to
        // stay the first non-empty span (no rail prefix) and the blank fill
        // rows after it reserve the image's height, so they are exempt from
        // the blank-line cleanup below.
        let mut placeholder_fill_rows = 0usize;
        let placeholder_exempt: Vec<bool> = body_lines
            .iter()
            .map(|line| {
                if let Some((_, rows, _)) = mermaid::parse_inline_image_placeholder(line) {
                    placeholder_fill_rows = rows.saturating_sub(1) as usize;
                    true
                } else if placeholder_fill_rows > 0 {
                    placeholder_fill_rows -= 1;
                    true
                } else {
                    false
                }
            })
            .collect();
        let mut keep = placeholder_exempt.iter();
        body_lines.retain(|line| {
            *keep.next().unwrap_or(&false)
                || line
                    .spans
                    .iter()
                    .any(|span| !span.content.trim().is_empty())
        });
        if body_lines.is_empty() {
            body_lines.push(Line::from(Span::styled(content.to_string(), body_style)));
        }
    }

    let mut placeholder_fill_rows = 0usize;
    for line in body_lines {
        // Placeholder lines bypass the rail/color pass entirely.
        if let Some((_, rows, _)) = mermaid::parse_inline_image_placeholder(&line) {
            placeholder_fill_rows = rows.saturating_sub(1) as usize;
            lines.push(line);
            continue;
        }
        if placeholder_fill_rows > 0 {
            placeholder_fill_rows -= 1;
            lines.push(line);
            continue;
        }
        let mut line = line;
        if line.spans.is_empty() {
            line.spans.push(Span::styled(String::new(), body_style));
        }
        for span in &mut line.spans {
            if span.style.fg.is_none() {
                span.style.fg = Some(text_color);
            }
        }
        let mut spans = vec![Span::raw("  ")];
        spans.extend(line.spans);
        lines.push(Line::from(spans));
    }

    let mut wrapped_lines = Vec::new();
    let mut wrap_fill_rows = 0usize;
    for line in lines {
        if let Some((_, rows, _)) = mermaid::parse_inline_image_placeholder(&line) {
            wrap_fill_rows = rows.saturating_sub(1) as usize;
            wrapped_lines.push(line);
            continue;
        }
        if wrap_fill_rows > 0 {
            wrap_fill_rows -= 1;
            wrapped_lines.push(line);
            continue;
        }
        wrapped_lines.extend(markdown::wrap_line(line, block_wrap_width));
    }

    if centered {
        left_pad_lines_for_centered_mode(&mut wrapped_lines, width);
    }

    wrapped_lines
}
