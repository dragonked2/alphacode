//! Todo cards.
use super::*;

#[derive(serde::Deserialize)]
#[serde(untagged)]
pub(super) enum TodoCardPayload {
    Current {
        #[serde(default)]
        todos: Vec<crate::todo::TodoItem>,
        #[serde(default)]
        plan: crate::todo::TodoPlan,
        #[serde(default)]
        goals: Vec<crate::todo::TodoGoal>,
    },
    Legacy(Vec<crate::todo::TodoItem>),
}

// Todo cards sit directly on the terminal background, so the global
// `dim_color()` (RGB 80) is too faint for meaningful metadata. Keep a compact
// semantic palette here: cool colors describe structure/state, while amber is
// reserved for priority and blocked work. Group labels use info blue —
// never purple/pink.
pub(super) fn todo_group_color() -> Color {
    rgb(148, 188, 255)
}

pub(super) fn todo_label_color() -> Color {
    rgb(145, 155, 175)
}

pub(super) fn todo_meta_color() -> Color {
    rgb(155, 165, 180)
}

pub(super) fn todo_score_color() -> Color {
    rgb(105, 205, 165)
}

pub(super) fn todo_confidence_color() -> Color {
    rgb(135, 155, 180)
}

impl TodoCardPayload {
    pub(super) fn into_parts(
        self,
    ) -> (
        Vec<crate::todo::TodoItem>,
        crate::todo::TodoPlan,
        Vec<crate::todo::TodoGoal>,
    ) {
        match self {
            Self::Current { todos, plan, goals } => (todos, plan, goals),
            Self::Legacy(todos) => (todos, crate::todo::TodoPlan::default(), Vec::new()),
        }
    }
}

/// What the transcript stream needs from a todo tool result. The full todo,
/// plan, and goal state renders in the side-panel session widget, so only the
/// goal-refinement delta is consumed here. The leading todos array is still
/// fully deserialized because it is what distinguishes a todo payload from
/// other tool output — and it positions the parser past the JSON body.
pub(super) struct ParsedTodoToolOutput {
    pub(super) goal_updates: Vec<crate::todo::TodoGoalChange>,
}

pub(super) fn parse_todo_tool_output(content: &str) -> Option<ParsedTodoToolOutput> {
    // Remote display and timestamp injection can decorate tool results before
    // they reach this renderer. Keep that transport metadata outside the
    // structured payload parser so a valid todo result still parses instead of
    // falling back to the generic tool row.
    let content = strip_todo_tool_output_headers(content);
    let mut todo_stream =
        serde_json::Deserializer::from_str(content).into_iter::<Vec<crate::todo::TodoItem>>();
    let _todos = todo_stream.next()?.ok()?;
    let mut remainder = content.get(todo_stream.byte_offset()..)?.trim_start();
    let _plan = if let Some(plan_json) = remainder.strip_prefix("Plan:") {
        let mut plan_stream = serde_json::Deserializer::from_str(plan_json.trim_start())
            .into_iter::<crate::todo::TodoPlan>();
        let plan = plan_stream.next().and_then(Result::ok).unwrap_or_default();
        remainder = plan_json
            .trim_start()
            .get(plan_stream.byte_offset()..)
            .unwrap_or_default()
            .trim_start();
        plan
    } else {
        crate::todo::TodoPlan::default()
    };
    let _goals = if let Some(goal_json) = remainder.strip_prefix("Goals:") {
        let mut goal_stream = serde_json::Deserializer::from_str(goal_json.trim_start())
            .into_iter::<Vec<crate::todo::TodoGoal>>();
        let goals = goal_stream.next().and_then(Result::ok).unwrap_or_default();
        remainder = goal_json
            .trim_start()
            .get(goal_stream.byte_offset()..)
            .unwrap_or_default()
            .trim_start();
        goals
    } else {
        Vec::new()
    };
    let _plan_update = if let Some(update_json) = remainder.strip_prefix("Plan updates:") {
        let mut update_stream = serde_json::Deserializer::from_str(update_json.trim_start())
            .into_iter::<crate::todo::TodoPlanChange>();
        let update = update_stream.next().and_then(Result::ok);
        remainder = update_json
            .trim_start()
            .get(update_stream.byte_offset()..)
            .unwrap_or_default()
            .trim_start();
        update
    } else {
        None
    };
    let goal_updates = if let Some(update_json) = remainder.strip_prefix("Goal updates:") {
        let mut update_stream = serde_json::Deserializer::from_str(update_json.trim_start())
            .into_iter::<Vec<crate::todo::TodoGoalChange>>();
        update_stream
            .next()
            .and_then(Result::ok)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Some(ParsedTodoToolOutput { goal_updates })
}

pub(super) fn strip_todo_tool_output_headers(content: &str) -> &str {
    let mut content = content.trim_start();
    // Remote clients prefix outputs with the tool name, while restored history
    // may independently prefix timing metadata. Accept either order without
    // weakening the JSON shape that follows.
    for _ in 0..3 {
        if let Some(rest) = strip_todo_tool_name_header(content) {
            content = rest;
            continue;
        }
        let rest = strip_tool_result_timestamp_header(content);
        if rest.len() < content.len() {
            content = rest;
            continue;
        }
        break;
    }
    content
}

pub(super) fn strip_todo_tool_name_header(content: &str) -> Option<&str> {
    let after_open = content.strip_prefix('[')?;
    let header_end = after_open.find(']')?;
    let name = after_open[..header_end].trim();
    (tools_ui::canonical_tool_name(name) == "todo")
        .then(|| after_open[header_end + 1..].trim_start())
}

pub(super) fn strip_tool_result_timestamp_header(content: &str) -> &str {
    let trimmed = content.trim_start();
    let Some(after_open) = trimmed.strip_prefix('[') else {
        return content;
    };
    let Some(header_end) = after_open.find(']') else {
        return content;
    };
    let header = &after_open[..header_end];
    let is_timing_header = header.starts_with("tool timing:");
    let is_timestamp_header = chrono::DateTime::parse_from_rfc3339(header).is_ok();
    if !is_timing_header && !is_timestamp_header {
        return content;
    }
    after_open[header_end + 1..].trim_start()
}

/// Render the inline todo-list card (`role == "todos"`). New payloads contain
/// both todo items and goal assessments; the legacy item-array shape remains
/// supported so older transcript entries keep rendering.
pub(crate) fn render_todos_message(
    msg: &DisplayMessage,
    width: u16,
    diff_mode: crate::config::DiffDisplayMode,
) -> Vec<Line<'static>> {
    let Ok(payload) = serde_json::from_str::<TodoCardPayload>(&msg.content) else {
        return render_system_message(msg, width, diff_mode);
    };
    let (todos, _plan, goals) = payload.into_parts();

    let centered = markdown::center_code_blocks();
    let meta_style = Style::default().fg(todo_meta_color());
    let card_width = if centered {
        (width.saturating_sub(4) as usize).min(120)
    } else {
        (width.saturating_sub(2) as usize).min(100)
    }
    .max(1);
    let base_indent = if centered { "" } else { "  " };
    let inner_width = card_width.saturating_sub(base_indent.width()).max(1);

    let mut lines = Vec::new();
    // Subtle top separator so the todo card is visually distinct from
    // surrounding tool rows and assistant text.
    lines.push(Line::from(vec![Span::styled(
        format!("{}┄", base_indent),
        Style::default().fg(rgb(60, 65, 75)),
    )]));
    // Plan-level intent metadata ("User intention", "Understands user intent")
    // is deliberately not rendered here: those lines describe the model's
    // self-assessment, not the user's work, and they pushed the actual task
    // rows further down the card (and out of the pinned todo band). The
    // items and their status icons below already carry the information a
    // reader needs; the full plan stays available in the `/todos panel`.
    // Max items to show inline. For long lists, show the most important
    // (in-progress first, then pending) and collapse the rest.
    const MAX_INLINE_TODOS: usize = 8;
    if todos.is_empty() {
        lines.push(todo_card_line(
            vec![Span::styled(
                "No tasks yet. The model populates them as work is planned.",
                meta_style,
            )],
            base_indent,
            inner_width,
        ));
    } else {
        // Partition into first-seen-order groups (ungrouped bucket last). When
        // no todo declares a group, keep a flat list without headers.
        let group_of = |todo: &crate::todo::TodoItem| -> Option<String> {
            todo.group
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty())
                .map(str::to_string)
        };
        let has_groups = todos.iter().any(|t| group_of(t).is_some());
        if has_groups {
            let mut groups: Vec<(Option<String>, Vec<&crate::todo::TodoItem>)> = Vec::new();
            for todo in &todos {
                let key = group_of(todo);
                if let Some(entry) = groups.iter_mut().find(|(existing, _)| *existing == key) {
                    entry.1.push(todo);
                } else {
                    groups.push((key, vec![todo]));
                }
            }
            groups.sort_by_key(|(key, _)| key.is_none());
            let mut shown_total = 0usize;
            for (group, items) in &groups {
                if shown_total >= MAX_INLINE_TODOS {
                    break;
                }
                let label = group.as_deref().unwrap_or("other");
                let goal = todo_card_goal_for_group(&goals, group.as_deref());
                lines.push(render_todo_goal_header(
                    label,
                    items,
                    base_indent,
                    inner_width,
                ));
                push_todo_goal_details(&mut lines, goal, base_indent, inner_width);
                let remaining = MAX_INLINE_TODOS.saturating_sub(shown_total);
                for todo in items.iter().take(remaining) {
                    lines.push(render_todo_card_item_line(todo, base_indent, inner_width));
                }
                shown_total += items.len().min(remaining);
            }
            let hidden = todos.len().saturating_sub(shown_total);
            if hidden > 0 {
                lines.push(todo_card_line(
                    vec![Span::styled(
                        format!("  … +{} more tasks", hidden),
                        Style::default().fg(dim_color()),
                    )],
                    base_indent,
                    inner_width,
                ));
            }
        } else {
            let goal = todo_card_goal_for_group(&goals, None);
            lines.push(render_todo_status_header(
                todos.iter(),
                base_indent,
                inner_width,
            ));
            if goal.is_some() {
                push_todo_goal_details(&mut lines, goal, base_indent, inner_width);
            }
            let shown = todos.len().min(MAX_INLINE_TODOS);
            for todo in &todos[..shown] {
                lines.push(render_todo_card_item_line(todo, base_indent, inner_width));
            }
            let hidden = todos.len().saturating_sub(shown);
            if hidden > 0 {
                lines.push(todo_card_line(
                    vec![Span::styled(
                        format!("  … +{} more tasks", hidden),
                        Style::default().fg(dim_color()),
                    )],
                    base_indent,
                    inner_width,
                ));
            }
        }
    }

    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    lines
}

pub(super) fn todo_card_line(
    spans: Vec<Span<'static>>,
    base_indent: &str,
    inner_width: usize,
) -> Line<'static> {
    let mut prefixed = vec![Span::raw(base_indent.to_string())];
    prefixed.extend(spans);
    super::super::truncate_line_with_ellipsis_to_width(
        &Line::from(prefixed),
        inner_width.saturating_add(base_indent.width()),
    )
}

pub(super) fn todo_card_goal_for_group<'a>(
    goals: &'a [crate::todo::TodoGoal],
    group: Option<&str>,
) -> Option<&'a crate::todo::TodoGoal> {
    let key = group.map(str::trim).filter(|value| !value.is_empty());
    goals.iter().find(|goal| {
        goal.group
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            == key
    })
}

pub(super) fn todo_goal_score_spans(goal: Option<&crate::todo::TodoGoal>) -> Vec<Span<'static>> {
    let Some(goal) = goal else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    for (label, score) in [
        ("Closed feedback loop", goal.closed_feedback_loop),
        ("Ownership", goal.end_to_end_ownership),
    ] {
        let Some(score) = score else {
            continue;
        };
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", Style::default().fg(dim_color())));
        }
        spans.push(Span::styled(
            format!("{} ", label),
            Style::default().fg(todo_label_color()),
        ));
        spans.push(Span::styled(
            format!("{}%", score),
            Style::default().fg(todo_score_color()),
        ));
    }
    spans
}

pub(super) fn push_todo_status_pips<'a>(
    spans: &mut Vec<Span<'static>>,
    todos: impl IntoIterator<Item = &'a crate::todo::TodoItem>,
    max_pips: usize,
) {
    let (completed, in_progress, total) =
        todos
            .into_iter()
            .fold((0usize, 0usize, 0usize), |counts, todo| {
                (
                    counts.0 + usize::from(todo.status == "completed"),
                    counts.1 + usize::from(todo.status == "in_progress"),
                    counts.2 + 1,
                )
            });
    if total == 0 || max_pips == 0 {
        return;
    }

    let (done_pips, active_pips, open_pips) = if total <= max_pips.max(12) {
        (
            completed,
            in_progress,
            total.saturating_sub(completed + in_progress),
        )
    } else {
        let scale =
            |count: usize| ((count as f64 / total as f64) * max_pips as f64).round() as usize;
        let mut done = scale(completed);
        let mut active = scale(in_progress);
        if completed > 0 && done == 0 {
            done = 1;
        }
        if in_progress > 0 && active == 0 {
            active = 1;
        }
        done = done.min(max_pips);
        active = active.min(max_pips.saturating_sub(done));
        (done, active, max_pips.saturating_sub(done + active))
    };

    for _ in 0..done_pips {
        spans.push(Span::styled("●", Style::default().fg(rgb(100, 180, 100))));
    }
    for _ in 0..active_pips {
        spans.push(Span::styled("●", Style::default().fg(asap_color())));
    }
    for _ in 0..open_pips {
        spans.push(Span::styled("○", Style::default().fg(rgb(90, 90, 105))));
    }
}

pub(super) fn render_todo_status_header<'a>(
    todos: impl IntoIterator<Item = &'a crate::todo::TodoItem>,
    base_indent: &str,
    inner_width: usize,
) -> Line<'static> {
    let mut spans = Vec::new();
    push_todo_status_pips(&mut spans, todos, inner_width);
    todo_card_line(spans, base_indent, inner_width)
}

pub(super) fn render_todo_goal_header(
    label: &str,
    todos: &[&crate::todo::TodoItem],
    base_indent: &str,
    inner_width: usize,
) -> Line<'static> {
    let label_width = label.width();
    let mut spans = vec![Span::styled(
        label.to_string(),
        Style::default().fg(todo_group_color()).bold(),
    )];
    spans.push(Span::raw("  "));
    push_todo_status_pips(
        &mut spans,
        todos.iter().copied(),
        inner_width.saturating_sub(label_width + 2),
    );
    todo_card_line(spans, base_indent, inner_width)
}

pub(super) fn wrap_detail_text(value: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut chunks = Vec::new();
    let mut current = String::new();

    for word in value.split_whitespace() {
        let word_width = word.width();
        if !current.is_empty() && current.width() + 1 + word_width <= width {
            current.push(' ');
            current.push_str(word);
            continue;
        }
        if current.is_empty() && word_width <= width {
            current.push_str(word);
            continue;
        }
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        if word_width <= width {
            current.push_str(word);
            continue;
        }
        let mut word_chunks = split_by_display_width(word, width).into_iter().peekable();
        while let Some(chunk) = word_chunks.next() {
            if word_chunks.peek().is_some() {
                chunks.push(chunk);
            } else {
                current = chunk;
            }
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Wrap one labeled detail line to the card width.
pub(super) fn push_todo_wrapped_detail(
    lines: &mut Vec<Line<'static>>,
    label: &str,
    value: &str,
    base_indent: &str,
    inner_width: usize,
) {
    let prefix = format!("  {} · ", label);
    let prefix_width = prefix.width();
    let available = inner_width.saturating_sub(prefix_width).max(1);
    for (index, chunk) in wrap_detail_text(value, available).into_iter().enumerate() {
        lines.push(todo_card_line(
            vec![
                Span::styled(
                    if index == 0 {
                        prefix.clone()
                    } else {
                        " ".repeat(prefix_width)
                    },
                    Style::default().fg(todo_label_color()),
                ),
                Span::styled(chunk, Style::default().fg(todo_meta_color())),
            ],
            base_indent,
            inner_width,
        ));
    }
}

pub(super) fn push_todo_goal_details(
    lines: &mut Vec<Line<'static>>,
    goal: Option<&crate::todo::TodoGoal>,
    base_indent: &str,
    inner_width: usize,
) {
    let Some(goal) = goal else {
        return;
    };
    let scores = todo_goal_score_spans(Some(goal));
    if !scores.is_empty() {
        let score_width = Line::from(scores.clone()).width();
        let score_count = [goal.closed_feedback_loop, goal.end_to_end_ownership]
            .into_iter()
            .flatten()
            .count();
        if score_width > inner_width.saturating_sub(2) && score_count > 1 {
            for (label, score) in [
                ("Closed feedback loop", goal.closed_feedback_loop),
                ("Ownership", goal.end_to_end_ownership),
            ] {
                let Some(score) = score else {
                    continue;
                };
                let mut spans = vec![Span::raw("  ")];
                spans.push(Span::styled(
                    format!("{} ", label),
                    Style::default().fg(todo_label_color()),
                ));
                spans.push(Span::styled(
                    format!("{}%", score),
                    Style::default().fg(todo_score_color()),
                ));
                lines.push(todo_card_line(spans, base_indent, inner_width));
            }
        } else {
            let mut spans = vec![Span::raw("  ")];
            spans.extend(scores);
            lines.push(todo_card_line(spans, base_indent, inner_width));
        }
    }
    if let Some(value) = goal
        .feedback_loop
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        push_todo_wrapped_detail(lines, "Feedback", value, base_indent, inner_width);
    }
}

pub(super) fn render_todo_goal_updates(
    updates: &[crate::todo::TodoGoalChange],
    width: u16,
) -> Vec<Line<'static>> {
    let centered = markdown::center_code_blocks();
    let card_width = if centered {
        (width.saturating_sub(4) as usize).min(120)
    } else {
        (width.saturating_sub(2) as usize).min(100)
    }
    .max(1);
    let base_indent = if centered { "" } else { "  " };
    let inner_width = card_width.saturating_sub(base_indent.width()).max(1);
    let mut lines = Vec::new();

    for update in updates {
        let goal = update.after.as_ref().or(update.before.as_ref());
        let label = goal
            .and_then(|goal| goal.group.as_deref())
            .map(str::trim)
            .filter(|group| !group.is_empty())
            .unwrap_or("Goal");
        lines.push(todo_card_line(
            vec![
                Span::styled(
                    label.to_string(),
                    Style::default().fg(todo_group_color()).bold(),
                ),
                Span::styled("  updated", Style::default().fg(todo_meta_color())),
            ],
            base_indent,
            inner_width,
        ));

        for field in &update.fields {
            match field {
                crate::todo::TodoGoalField::ClosedFeedbackLoop => push_todo_score_update(
                    &mut lines,
                    "Closed feedback loop",
                    update
                        .before
                        .as_ref()
                        .and_then(|goal| goal.closed_feedback_loop),
                    update
                        .after
                        .as_ref()
                        .and_then(|goal| goal.closed_feedback_loop),
                    base_indent,
                    inner_width,
                ),
                crate::todo::TodoGoalField::EndToEndOwnership => push_todo_score_update(
                    &mut lines,
                    "Ownership",
                    update
                        .before
                        .as_ref()
                        .and_then(|goal| goal.end_to_end_ownership),
                    update
                        .after
                        .as_ref()
                        .and_then(|goal| goal.end_to_end_ownership),
                    base_indent,
                    inner_width,
                ),
                crate::todo::TodoGoalField::FeedbackLoop => push_todo_text_update(
                    &mut lines,
                    "Feedback",
                    update
                        .after
                        .as_ref()
                        .and_then(|goal| goal.feedback_loop.as_deref()),
                    base_indent,
                    inner_width,
                ),
            }
        }
    }

    if centered {
        left_pad_lines_for_centered_mode(&mut lines, width);
    }
    lines
}

pub(super) fn push_todo_score_update(
    lines: &mut Vec<Line<'static>>,
    label: &str,
    before: Option<u8>,
    after: Option<u8>,
    base_indent: &str,
    inner_width: usize,
) {
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(
            format!("{} ", label),
            Style::default().fg(todo_label_color()),
        ),
    ];
    match (before, after) {
        (Some(before), Some(after)) => {
            spans.push(Span::styled(
                format!("{}%", before),
                Style::default().fg(todo_meta_color()),
            ));
            spans.push(Span::styled(" → ", Style::default().fg(todo_label_color())));
            spans.push(Span::styled(
                format!("{}%", after),
                Style::default().fg(todo_score_color()),
            ));
        }
        (None, Some(after)) => spans.push(Span::styled(
            format!("{}%", after),
            Style::default().fg(todo_score_color()),
        )),
        (_, None) => spans.push(Span::styled(
            "cleared",
            Style::default().fg(todo_meta_color()),
        )),
    }
    lines.push(todo_card_line(spans, base_indent, inner_width));
}

pub(super) fn push_todo_text_update(
    lines: &mut Vec<Line<'static>>,
    label: &str,
    after: Option<&str>,
    base_indent: &str,
    inner_width: usize,
) {
    let value = after.map(str::trim).filter(|value| !value.is_empty());
    let prefix = format!("  {} · ", label);
    let prefix_width = prefix.width();
    let available = inner_width.saturating_sub(prefix_width).max(1);
    let chunks = value
        .map(|value| wrap_detail_text(value, available))
        .filter(|chunks| !chunks.is_empty())
        .unwrap_or_else(|| vec!["cleared".to_string()]);
    for (index, chunk) in chunks.into_iter().enumerate() {
        lines.push(todo_card_line(
            vec![
                Span::styled(
                    if index == 0 {
                        prefix.clone()
                    } else {
                        " ".repeat(prefix_width)
                    },
                    Style::default().fg(todo_label_color()),
                ),
                Span::styled(chunk, Style::default().fg(todo_meta_color())),
            ],
            base_indent,
            inner_width,
        ));
    }
}

pub(super) fn todo_card_confidence_label(todo: &crate::todo::TodoItem) -> Option<String> {
    if todo.status == "completed"
        && let (Some(planning), Some(completed)) = (todo.confidence, todo.completion_confidence)
        && planning != completed
    {
        return Some(format!("{}→{}%", planning, completed));
    }
    let score = if todo.status == "completed" {
        todo.completion_confidence.or(todo.confidence)
    } else {
        todo.confidence
    };
    score.map(|score| format!("{}%", score))
}

pub(super) fn render_todo_card_item_line(
    todo: &crate::todo::TodoItem,
    base_indent: &str,
    inner_width: usize,
) -> Line<'static> {
    let blocked = !todo.blocked_by.is_empty() && todo.status != "completed";
    let (glyph, glyph_color) = if blocked {
        ("◆", rgb(225, 165, 90))
    } else {
        match todo.status.as_str() {
            "completed" => ("✓", rgb(105, 200, 135)),
            "in_progress" => ("▶", asap_color()),
            "cancelled" => ("✗", rgb(190, 105, 115)),
            _ => ("○", rgb(140, 150, 168)),
        }
    };
    let text_color = match todo.status.as_str() {
        "completed" => rgb(120, 140, 135),
        "cancelled" => rgb(145, 125, 130),
        "in_progress" => rgb(225, 232, 240),
        _ => rgb(195, 202, 215),
    };
    let text_style = if todo.status == "completed" {
        Style::default()
            .fg(text_color)
            .add_modifier(Modifier::CROSSED_OUT)
    } else if todo.status == "in_progress" {
        Style::default().fg(text_color).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(text_color)
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(format!("{} ", glyph), Style::default().fg(glyph_color)),
        Span::styled(todo.content.clone(), text_style),
    ];
    if let Some(label) = todo_card_confidence_label(todo) {
        spans.push(Span::styled(
            format!(" · {}", label),
            Style::default().fg(todo_confidence_color()),
        ));
    }
    todo_card_line(spans, base_indent, inner_width)
}
