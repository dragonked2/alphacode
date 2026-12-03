//! Scheduled tasks.
use super::*;

pub(crate) fn render_overnight_message(
    msg: &DisplayMessage,
    width: u16,
    diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    let Ok(card) = serde_json::from_str::<crate::overnight::OvernightProgressCard>(&msg.content)
    else {
        return render_system_message(msg, width, diff_mode);
    };

    let centered = markdown::center_code_blocks();
    let (icon, border_color, status_color, text_color) = match card.status.as_str() {
        "completed" => (
            "✓",
            rgb(90, 190, 120),
            rgb(130, 225, 155),
            rgb(220, 246, 226),
        ),
        "failed" => (
            "✗",
            crate::alphacode_tui_style::theme::error_color(),
            rgb(255, 150, 150),
            rgb(255, 225, 225),
        ),
        "cancel requested" | "cancelling" => (
            "◌",
            rgb(255, 193, 94),
            rgb(255, 214, 120),
            rgb(255, 241, 214),
        ),
        _ => (
            "◌",
            rgb(158, 135, 255),
            rgb(198, 184, 255),
            rgb(232, 228, 255),
        ),
    };
    let border_style = Style::default().fg(border_color);
    let status_style = Style::default().fg(status_color).bold();
    let text_style = Style::default().fg(text_color);
    let label_style = Style::default().fg(dim_color());
    let dim_style = Style::default().fg(dim_color()).dim();
    let filled_style = Style::default().fg(status_color);
    let empty_style = Style::default().fg(rgb(70, 68, 95));

    let max_box_width = if centered {
        (width.saturating_sub(4) as usize).min(120)
    } else {
        (width.saturating_sub(2) as usize).min(100)
    }
    .max(28);
    let inner_width = max_box_width.saturating_sub(4).max(1);
    let short_run_id = compact_run_id(&card.run_id);
    let title = format!("{} overnight · {} · {}", icon, card.phase, short_run_id);

    let mut box_content = vec![render_overnight_progress_line(
        &card,
        inner_width,
        filled_style,
        empty_style,
        label_style,
        status_style,
    )];

    push_wrapped_kv_line(
        &mut box_content,
        "Target",
        &format!("{} · {}", card.time_relation, card.target_wake_at),
        inner_width,
        label_style,
        text_style,
    );
    push_wrapped_kv_line(
        &mut box_content,
        "Coordinator",
        &format!(
            "{} ({})",
            card.coordinator_session_id, card.coordinator_session_name
        ),
        inner_width,
        label_style,
        text_style,
    );
    push_wrapped_kv_line(
        &mut box_content,
        "Last activity",
        &format!(
            "{} · next: {}",
            card.last_activity_label, card.next_prompt_label
        ),
        inner_width,
        label_style,
        text_style,
    );
    push_wrapped_kv_line(
        &mut box_content,
        "Tasks",
        &format_overnight_task_counts(&card),
        inner_width,
        label_style,
        text_style,
    );
    if let Some(active) = card
        .active_task_title
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        push_wrapped_kv_line(
            &mut box_content,
            "Current",
            active,
            inner_width,
            label_style,
            text_style,
        );
    }
    push_wrapped_kv_line(
        &mut box_content,
        "Usage",
        &format!(
            "{} risk, {} confidence · {}",
            card.usage_risk, card.usage_confidence, card.usage_projection
        ),
        inner_width,
        label_style,
        text_style,
    );
    push_wrapped_kv_line(
        &mut box_content,
        "Resources",
        &card.resources_summary,
        inner_width,
        label_style,
        text_style,
    );
    if let Some(summary) = card
        .latest_event_summary
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        let latest = card
            .latest_event_kind
            .as_deref()
            .map(|kind| format!("{}: {}", kind, summary))
            .unwrap_or_else(|| summary.to_string());
        push_wrapped_kv_line(
            &mut box_content,
            "Latest",
            &latest,
            inner_width,
            label_style,
            text_style,
        );
    }
    push_wrapped_kv_line(
        &mut box_content,
        "Review",
        &format!("{} · log: {}", card.review_path, card.log_path),
        inner_width,
        label_style,
        dim_style,
    );

    let mut lines = render_rounded_box(&title, box_content, max_box_width, border_style);
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    lines
}

pub(super) fn compact_run_id(run_id: &str) -> String {
    if run_id.width() <= 22 {
        run_id.to_string()
    } else {
        let prefix: String = run_id.chars().take(18).collect();
        format!("{}…", prefix)
    }
}

pub(super) fn render_overnight_progress_line(
    card: &crate::overnight::OvernightProgressCard,
    inner_width: usize,
    filled_style: Style,
    empty_style: Style,
    label_style: Style,
    text_style: Style,
) -> Line<'static> {
    let percent = card.progress_percent.clamp(0.0, 100.0);
    let label = format!("{:>3}%", percent.round() as u32);
    let summary = format!("{} / {}", card.elapsed_label, card.target_duration_label);
    let separator = " · ";
    let fixed_width = 1 + label.width() + separator.width();
    let bar_width = if inner_width >= 56 {
        18
    } else if inner_width >= 40 {
        14
    } else if inner_width >= 28 {
        10
    } else {
        6
    }
    .min(inner_width.saturating_sub(fixed_width).max(1));
    let filled = ((percent / 100.0) * bar_width as f32).round() as usize;
    let filled = filled.min(bar_width);
    let empty = bar_width.saturating_sub(filled);
    let line = Line::from(vec![
        Span::styled("█".repeat(filled), filled_style),
        Span::styled("░".repeat(empty), empty_style),
        Span::styled(" ", label_style),
        Span::styled(label, label_style),
        Span::styled(separator, label_style),
        Span::styled(summary, text_style),
    ]);
    super::super::truncate_line_with_ellipsis_to_width(&line, inner_width)
}

pub(super) fn push_wrapped_kv_line(
    content: &mut Vec<Line<'static>>,
    label: &str,
    value: &str,
    inner_width: usize,
    label_style: Style,
    value_style: Style,
) {
    let prefix = format!("{}: ", label);
    let prefix_width = prefix.width();
    let available = inner_width.saturating_sub(prefix_width).max(1);
    let chunks = split_by_display_width(value.trim(), available);
    if chunks.is_empty() {
        return;
    }
    for (idx, chunk) in chunks.into_iter().enumerate() {
        if idx == 0 {
            content.push(super::super::truncate_line_with_ellipsis_to_width(
                &Line::from(vec![
                    Span::styled(prefix.clone(), label_style),
                    Span::styled(chunk, value_style),
                ]),
                inner_width,
            ));
        } else {
            content.push(super::super::truncate_line_with_ellipsis_to_width(
                &Line::from(vec![
                    Span::styled(" ".repeat(prefix_width), label_style),
                    Span::styled(chunk, value_style),
                ]),
                inner_width,
            ));
        }
    }
}

pub(super) fn format_overnight_task_counts(
    card: &crate::overnight::OvernightProgressCard,
) -> String {
    let counts = &card.task_summary.counts;
    format!(
        "{} complete, {} active, {} blocked, {} deferred · {} total, {} validated",
        counts.completed,
        counts.active,
        counts.blocked,
        counts.deferred,
        card.task_summary.total,
        card.task_summary.validated
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedScheduledSessionMessage {
    pub(super) task: String,
    pub(super) working_dir: Option<String>,
    pub(super) relevant_files: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) background: Option<String>,
    pub(super) success_criteria: Option<String>,
    pub(super) scheduled_by_session: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedScheduledToolMessage {
    pub(super) task: String,
    pub(super) when: String,
    pub(super) id: Option<String>,
    pub(super) working_dir: Option<String>,
    pub(super) relevant_files: Option<String>,
    pub(super) target: Option<String>,
}

pub(super) fn parse_prefixed_value(line: &str, prefix: &str) -> Option<String> {
    line.trim()
        .strip_prefix(prefix)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(super) fn push_card_section(
    content: &mut Vec<Line<'static>>,
    label: &str,
    value: Option<&str>,
    inner_width: usize,
    label_style: Style,
    body_style: Style,
) {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };

    if !content.is_empty() {
        content.push(Line::from(""));
    }
    content.push(Line::from(Span::styled(label.to_string(), label_style)));
    for chunk in split_by_display_width(value, inner_width) {
        content.push(Line::from(Span::styled(chunk, body_style)));
    }
}

pub(super) fn parse_scheduled_session_message(
    content: &str,
) -> Option<ParsedScheduledSessionMessage> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.lines().map(str::trim);
    if lines.next()? != "[Scheduled task]" {
        return None;
    }
    let due_line = lines.next()?.trim();
    if !due_line.starts_with("A scheduled task for this session is now due.") {
        return None;
    }

    let mut parsed = ParsedScheduledSessionMessage {
        task: String::new(),
        working_dir: None,
        relevant_files: None,
        branch: None,
        background: None,
        success_criteria: None,
        scheduled_by_session: None,
    };

    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(value) = parse_prefixed_value(line, "Task: ") {
            parsed.task = value;
        } else if let Some(value) = parse_prefixed_value(line, "Working directory: ") {
            parsed.working_dir = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Relevant files: ") {
            parsed.relevant_files = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Branch: ") {
            parsed.branch = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Background: ") {
            parsed.background = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Success criteria: ") {
            parsed.success_criteria = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Scheduled by session: ") {
            parsed.scheduled_by_session = Some(value);
        }
    }

    if parsed.task.is_empty() {
        return None;
    }

    Some(parsed)
}

pub(super) fn render_scheduled_session_message(
    msg: &DisplayMessage,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    let parsed = parse_scheduled_session_message(&msg.content)?;
    let centered = markdown::center_code_blocks();
    let max_box_width = if centered {
        (width.saturating_sub(4) as usize).min(96)
    } else {
        (width.saturating_sub(2) as usize).min(88)
    }
    .max(20);
    let inner_width = max_box_width.saturating_sub(4).max(1);

    let border_style = Style::default().fg(rgb(120, 180, 255));
    let status_style = Style::default().fg(rgb(186, 220, 255)).bold();
    let label_style = Style::default().fg(dim_color());
    let body_style = Style::default().fg(rgb(225, 232, 245));
    let meta_style = Style::default().fg(rgb(170, 200, 255));

    let mut box_content = vec![Line::from(Span::styled(
        "This scheduled task is now active in this session.",
        status_style,
    ))];
    push_card_section(
        &mut box_content,
        "Task",
        Some(&parsed.task),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Working directory",
        parsed.working_dir.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Relevant files",
        parsed.relevant_files.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Branch",
        parsed.branch.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Background",
        parsed.background.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Success criteria",
        parsed.success_criteria.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Created by",
        parsed.scheduled_by_session.as_deref(),
        inner_width,
        label_style,
        meta_style,
    );

    let mut lines = render_rounded_box(
        width_stable_system_title("⏰ scheduled task due", "scheduled task due"),
        box_content,
        max_box_width,
        border_style,
    );
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    Some(lines)
}

pub(super) fn parse_scheduled_tool_message(
    msg: &DisplayMessage,
) -> Option<ParsedScheduledToolMessage> {
    let task = msg
        .title
        .as_deref()?
        .strip_prefix("scheduled: ")?
        .trim()
        .to_string();
    if task.is_empty() {
        return None;
    }

    let normalized = msg.content.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.lines().map(str::trim);
    let first_line = lines.next()?.trim();

    let (when, id) = if let Some(rest) = first_line.strip_prefix("Scheduled task '") {
        let (_task_in_line, when_part) = rest.split_once("' for ")?;
        if let Some((when, id_part)) = when_part.rsplit_once(" (id: ") {
            (
                when.trim().to_string(),
                id_part.strip_suffix(')').map(str::trim).map(str::to_string),
            )
        } else {
            (when_part.trim().to_string(), None)
        }
    } else {
        let rest = first_line.strip_prefix("Scheduled ambient task ")?;
        let (id, when) = rest.split_once(" for ")?;
        (when.trim().to_string(), Some(id.trim().to_string()))
    };

    let mut working_dir = None;
    let mut relevant_files = None;
    let mut target = None;
    for line in lines {
        if let Some(value) = parse_prefixed_value(line, "Working directory: ") {
            working_dir = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Relevant files: ") {
            relevant_files = Some(value);
        } else if let Some(value) = parse_prefixed_value(line, "Target: ") {
            target = Some(value);
        }
    }

    Some(ParsedScheduledToolMessage {
        task,
        when,
        id,
        working_dir,
        relevant_files,
        target,
    })
}

pub(super) fn render_scheduled_tool_message(
    msg: &DisplayMessage,
    width: u16,
) -> Option<Vec<Line<'static>>> {
    let parsed = parse_scheduled_tool_message(msg)?;
    let centered = markdown::center_code_blocks();
    let max_box_width = if centered {
        (width.saturating_sub(4) as usize).min(96)
    } else {
        (width.saturating_sub(2) as usize).min(88)
    }
    .max(20);
    let inner_width = max_box_width.saturating_sub(4).max(1);

    let border_style = Style::default().fg(rgb(140, 180, 255));
    let status_style = Style::default().fg(rgb(186, 220, 255)).bold();
    let label_style = Style::default().fg(dim_color());
    let body_style = Style::default().fg(rgb(225, 232, 245));
    let meta_style = Style::default().fg(rgb(170, 200, 255));

    let mut box_content = vec![Line::from(Span::styled(
        format!("Will run {}.", parsed.when),
        status_style,
    ))];
    push_card_section(
        &mut box_content,
        "Task",
        Some(&parsed.task),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Target",
        parsed.target.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Working directory",
        parsed.working_dir.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Relevant files",
        parsed.relevant_files.as_deref(),
        inner_width,
        label_style,
        body_style,
    );
    push_card_section(
        &mut box_content,
        "Task id",
        parsed.id.as_deref(),
        inner_width,
        label_style,
        meta_style,
    );

    let mut lines = render_rounded_box(
        width_stable_system_title("⏰ scheduled", "scheduled"),
        box_content,
        max_box_width,
        border_style,
    );
    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    Some(lines)
}
