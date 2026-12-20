use super::*;
use crate::alphacode_tui_style::palette::{Role, role_color};
use crate::alphacode_tui_style::role::themed_rgb;
use ratatui::style::Modifier;

#[cfg(test)]
use super::text::spans_width;

/// Most todo rows the compact widget shows before collapsing to "+N more".
const MAX_WIDGET_ITEMS: usize = 5;
/// Design caps for the pip meter; the real budget is whatever width is left
/// in the header after everything else has been placed.
const WIDGET_PIP_CAP: usize = 12;
const EXPANDED_PIP_CAP: usize = 16;
/// A row keeps its optional parts (priority marker, confidence, "(blocked)")
/// only while at least this many columns remain for the title.
const MIN_TITLE_COLS: usize = 10;
/// A group header keeps its confidence / loop suffixes only while at least this
/// many columns remain for the group name.
const MIN_GROUP_NAME_COLS: usize = 8;
/// Left-aligned partial blocks for 1/8 .. 7/8 of a cell.
const PARTIAL_BLOCKS: [char; 7] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉'];

// ---------------------------------------------------------------------------
// Swarm plan projection
// ---------------------------------------------------------------------------

/// Map swarm plan items into the todo-widget model so the persistent info
/// widget renders live plan state (this is the durable surface backing the
/// transient 3s "Swarm plan synced" status notice).
///
/// Plan statuses use the scheduler vocabulary (`queued`, `ready`, `running`,
/// `running_stale`, `done`, `failed`, `stopped`, `crashed`, ...) while the todo
/// renderer only distinguishes `in_progress`/`completed`/`cancelled`/other.
/// Without normalization, `running` plan tasks render as open `○` items and
/// sort *after* completed work, so large plans hide all live activity behind
/// the "+N more" footer.
pub(crate) fn swarm_plan_todos(items: &[crate::plan::PlanItem]) -> Vec<crate::todo::TodoItem> {
    let completed: std::collections::HashSet<&str> = items
        .iter()
        .filter(|item| crate::plan::is_completed_status(&item.status))
        .map(|item| item.id.as_str())
        .collect();
    items
        .iter()
        .map(|item| crate::todo::TodoItem {
            content: item.content.clone(),
            status: normalize_plan_status_for_todo(&item.status),
            priority: item.priority.clone(),
            id: item.id.clone(),
            group: None,
            blocked_by: item
                .blocked_by
                .iter()
                .filter(|id| !completed.contains(id.as_str()))
                .cloned()
                .collect(),
            assigned_to: item.assigned_to.clone(),
            confidence: None,
            completion_confidence: None,
            confidence_history: Vec::new(),
        })
        .collect()
}

/// Collapse the scheduler's status vocabulary onto the todo renderer's:
/// active → `in_progress` (▶ amber, sorts first), terminal success →
/// `completed` (✓), terminal failure → `cancelled` (✗), runnable →
/// `pending` (○). Matching ignores case and surrounding whitespace; statuses
/// the todo renderer already understands (and any arbitrary strings) pass
/// through unchanged. Blocked items still get their ⊳ marker from `blocked_by`.
fn normalize_plan_status_for_todo(status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "running" | "running_stale" => "in_progress".to_string(),
        "done" => "completed".to_string(),
        "failed" | "stopped" | "crashed" => "cancelled".to_string(),
        "queued" | "ready" | "todo" => "pending".to_string(),
        "pending" | "in_progress" | "completed" | "cancelled" | "blocked" => {
            status.trim().to_ascii_lowercase()
        }
        _ => status.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------
//
// Everything except the decorative progress gradient resolves through palette
// roles (or the terminal's own foreground), so `/theme` retunes the widget and
// light themes keep their contrast instead of inheriting fixed RGB literals.

fn tone_success() -> Color {
    role_color(Role::Success)
}
fn tone_warning() -> Color {
    role_color(Role::Warning)
}
fn tone_danger() -> Color {
    role_color(Role::Error)
}
fn tone_muted() -> Color {
    role_color(Role::MutedText)
}
fn tone_faint() -> Color {
    themed_rgb(Role::Border, (-10, -10, 5))
}

fn style_success() -> Style {
    Style::default().fg(tone_success())
}
fn style_warning() -> Style {
    Style::default().fg(tone_warning())
}
fn style_danger() -> Style {
    Style::default().fg(tone_danger())
}
fn style_muted() -> Style {
    Style::default().fg(tone_muted())
}
fn style_dim() -> Style {
    Style::default()
        .fg(tone_muted())
        .add_modifier(Modifier::DIM)
}
fn style_faint() -> Style {
    Style::default().fg(tone_faint())
}
/// Emphasis in the terminal's own foreground color.
fn style_title() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn spans_cols(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| span.content.width()).sum()
}

// ---------------------------------------------------------------------------
// Confidence and goals
// ---------------------------------------------------------------------------

fn todo_confidence_weight(priority: &str) -> u32 {
    match priority {
        "high" => 3,
        "medium" => 2,
        _ => 1,
    }
}

fn todo_display_confidence(todo: &crate::todo::TodoItem) -> Option<u8> {
    if todo.status == "completed" {
        todo.completion_confidence.or(todo.confidence)
    } else {
        todo.confidence
    }
}

fn aggregate_todo_confidence<'a>(
    todos: impl IntoIterator<Item = &'a crate::todo::TodoItem>,
) -> Option<u8> {
    let mut weighted_sum = 0u32;
    let mut total_weight = 0u32;
    for todo in todos.into_iter().filter(|todo| todo.status != "cancelled") {
        let Some(score) = todo_display_confidence(todo) else {
            continue;
        };
        let weight = todo_confidence_weight(&todo.priority);
        weighted_sum += u32::from(score) * weight;
        total_weight += weight;
    }
    if total_weight == 0 {
        None
    } else {
        Some(((weighted_sum + total_weight / 2) / total_weight) as u8)
    }
}

fn confidence_style(score: Option<u8>) -> Style {
    match score {
        Some(90..=100) => style_success(),
        Some(70..=89) => style_warning(),
        Some(_) => style_danger(),
        None => style_dim(),
    }
}

fn confidence_label(score: Option<u8>) -> String {
    score
        .map(|score| format!("{}%", score))
        .unwrap_or_else(|| "?%".to_string())
}

/// Find the goal assessment recorded for a todo group (`None` = the
/// ungrouped/flat list). Group labels are compared after trimming, matching
/// how the todo tool normalizes them.
fn goal_for_group<'a>(
    goals: &'a [crate::todo::TodoGoal],
    group: Option<&str>,
) -> Option<&'a crate::todo::TodoGoal> {
    let key = group.map(str::trim).filter(|group| !group.is_empty());
    goals.iter().find(|goal| {
        goal.group
            .as_deref()
            .map(str::trim)
            .filter(|group| !group.is_empty())
            == key
    })
}

/// Color for a closed feedback loop score: green when progress has a credible
/// metric to iterate against, red when it is low (below the reframe-nudge
/// threshold), amber in between.
fn loop_style(score: u8) -> Style {
    if score >= crate::todo::LOW_CLOSED_FEEDBACK_LOOP {
        style_success()
    } else if score >= crate::todo::LOW_CLOSED_FEEDBACK_LOOP.saturating_sub(20) {
        style_warning()
    } else {
        style_danger()
    }
}

/// Append a " · loop N%" suffix describing a goal's closed feedback loop.
fn push_goal_loop_suffix(spans: &mut Vec<Span<'static>>, goal: &crate::todo::TodoGoal) {
    let Some(score) = goal.closed_feedback_loop else {
        return;
    };
    spans.push(Span::styled(" · ", style_faint()));
    spans.push(Span::styled("loop ", style_dim()));
    spans.push(Span::styled(format!("{}%", score), loop_style(score)));
}

/// Display width of the suffix `push_goal_loop_suffix` would render for this
/// goal (0 when it renders nothing), so header truncation can reserve room.
fn goal_loop_suffix_width(goal: &crate::todo::TodoGoal) -> u16 {
    match goal.closed_feedback_loop {
        Some(score) => (" · loop ".width() + format!("{score}%").width()) as u16,
        None => 0,
    }
}

fn todo_confidence_suffix_width(todo: &crate::todo::TodoItem) -> u16 {
    (" · ".width() + confidence_label(todo_display_confidence(todo)).width()) as u16
}

fn push_todo_confidence_suffix(spans: &mut Vec<Span<'static>>, todo: &crate::todo::TodoItem) {
    let score = todo_display_confidence(todo);
    spans.push(Span::styled(" · ", style_faint()));
    spans.push(Span::styled(
        confidence_label(score),
        confidence_style(score),
    ));
}

fn aggregate_confidence_suffix_width(score: Option<u8>) -> u16 {
    match score {
        Some(score) => (" · confidence ".width() + confidence_label(Some(score)).width()) as u16,
        None => 0,
    }
}

fn push_aggregate_confidence_suffix(spans: &mut Vec<Span<'static>>, score: Option<u8>) {
    let Some(score) = score else {
        return;
    };
    spans.push(Span::styled(" \u{00b7} ", style_faint()));
    spans.push(Span::styled("confidence ", style_dim()));
    spans.push(Span::styled(
        confidence_label(Some(score)),
        confidence_style(Some(score)),
    ));
}

// ---------------------------------------------------------------------------
// Counting and the pip meter
// ---------------------------------------------------------------------------

/// One pass over the list, so every surface that reports progress agrees.
///
/// The buckets are disjoint and sum to `total`. That matters because the widget
/// reports the same list several ways (pip meter, `n/m` counter, compact
/// summary, group headers) and they must not disagree: "open" is never derived
/// as `total - completed`, which would silently fold in-progress and cancelled
/// work into the open count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TodoCounts {
    pub total: usize,
    pub completed: usize,
    pub in_progress: usize,
    pub cancelled: usize,
    pub open: usize,
}

impl TodoCounts {
    /// Items that can still be finished. This is the denominator for the `n/m`
    /// counter: cancelled work is not outstanding work, so abandoning an item
    /// should advance the fraction rather than stall it below 1 forever.
    pub(crate) fn actionable(self) -> usize {
        self.total.saturating_sub(self.cancelled)
    }

    /// Fraction of actionable work that is done, or `None` when nothing is
    /// actionable (so callers draw no bar rather than a misleading one).
    fn progress(self) -> Option<f64> {
        let actionable = self.actionable();
        (actionable > 0).then(|| self.completed as f64 / actionable as f64)
    }
}

fn count_iter<'a>(todos: impl Iterator<Item = &'a crate::todo::TodoItem>) -> TodoCounts {
    let mut counts = TodoCounts::default();
    for todo in todos {
        counts.total += 1;
        match todo.status.as_str() {
            "completed" => counts.completed += 1,
            "in_progress" => counts.in_progress += 1,
            "cancelled" => counts.cancelled += 1,
            _ => {}
        }
    }
    // Everything the renderer does not recognize (`pending`, `blocked`, or an
    // arbitrary status a plan invented) is open work.
    counts.open = counts
        .total
        .saturating_sub(counts.completed + counts.in_progress + counts.cancelled);
    counts
}

pub(crate) fn count_todos(todos: &[crate::todo::TodoItem]) -> TodoCounts {
    count_iter(todos.iter())
}

/// Scale the four buckets into `max_pips` columns.
///
/// The render order is fixed (done, active, open, cancelled) but importance is
/// not: when there are fewer columns than states present, the states that
/// describe *remaining* work win, because those are what a reader is checking.
/// The result never exceeds `max_pips`, so the meter cannot shove the rest of
/// the header off the panel.
fn collapse_pips(counts: TodoCounts, max_pips: usize) -> [usize; 4] {
    let sizes = [
        counts.completed,
        counts.in_progress,
        counts.open,
        counts.cancelled,
    ];
    /// Most informative first: what is running, what is left, what is
    /// finished, what was abandoned.
    const BY_IMPORTANCE: [usize; 4] = [1, 2, 0, 3];

    let mut pips = [0usize; 4];
    let present = sizes.iter().filter(|count| **count > 0).count();

    if present >= max_pips {
        // Too narrow for a proportional meter: one pip each to as many states
        // as fit, most important first.
        for index in BY_IMPORTANCE {
            if sizes[index] == 0 || pips.iter().sum::<usize>() >= max_pips {
                continue;
            }
            pips[index] = 1;
        }
        return pips;
    }

    // Every state present keeps at least one pip. A single in-progress item in
    // a list of 200 is exactly the state the user is watching, and
    // proportional rounding alone would round it away.
    for (index, &count) in sizes.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let exact = (count as f64 / counts.total as f64) * max_pips as f64;
        pips[index] = (exact.round() as usize).max(1);
    }

    // Rounding each bucket up can overshoot. Trim the widest first so the
    // small buckets survive; `present < max_pips` guarantees this converges.
    let mut over = pips.iter().sum::<usize>().saturating_sub(max_pips);
    while over > 0 {
        let Some(widest) = pips
            .iter()
            .enumerate()
            .filter(|(_, count)| **count > 1)
            .max_by_key(|(_, count)| **count)
            .map(|(index, _)| index)
        else {
            break;
        };
        pips[widest] -= 1;
        over -= 1;
    }

    pips
}

/// Build a compact pip-dot status meter for a set of todos.
///
/// Each todo becomes one pip: green filled = completed, amber filled =
/// in_progress, hollow = open, dim dot = cancelled. A list that fits in
/// `width_pips` columns gets an exact 1:1 pip per todo; only larger lists
/// collapse to a proportional summary. `width_pips` is a hard budget: callers
/// derive it from the room actually left in the header, so the meter can never
/// push the row past the panel edge.
fn push_todo_pips(spans: &mut Vec<Span<'static>>, data: &InfoWidgetData, width_pips: usize) {
    let counts = count_todos(&data.todos);
    if counts.total == 0 || width_pips == 0 {
        return;
    }

    let buckets = if counts.total <= width_pips {
        [
            counts.completed,
            counts.in_progress,
            counts.open,
            counts.cancelled,
        ]
    } else {
        collapse_pips(counts, width_pips)
    };
    if buckets.iter().sum::<usize>() == 0 {
        return;
    }

    spans.push(Span::raw("  "));

    // Status order: done, active, open, cancelled.
    let styling = [
        ("●", style_success()),
        ("●", style_warning()),
        ("○", style_dim()),
        ("·", style_faint()),
    ];
    for (count, (glyph, style)) in buckets.into_iter().zip(styling) {
        for _ in 0..count {
            spans.push(Span::styled(glyph, style));
        }
    }
}

// ---------------------------------------------------------------------------
// Progress bar
// ---------------------------------------------------------------------------

/// Linear interpolation between two f64 values.
fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Three-segment gradient: warm amber → green → teal. Position-based, so a
/// given cell keeps its color as the bar fills instead of the whole gradient
/// being re-stretched over the filled part every frame.
fn gradient_color(t: f64) -> Color {
    const STOPS: [(f64, f64, f64); 4] = [
        (238.0, 128.0, 88.0),
        (188.0, 208.0, 108.0),
        (108.0, 230.0, 158.0),
        (98.0, 218.0, 208.0),
    ];
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let scaled = t * 3.0;
    let seg = (scaled.floor() as usize).min(2);
    let local = scaled - seg as f64;
    let (a, b) = (STOPS[seg], STOPS[seg + 1]);
    rgb(
        lerp_f64(a.0, b.0, local).round() as u8,
        lerp_f64(a.1, b.1, local).round() as u8,
        lerp_f64(a.2, b.2, local).round() as u8,
    )
}

/// Progress bar with 1/8-cell resolution and a fixed per-cell gradient.
///
/// Honest by construction: 0 draws no fill, anything nonzero draws at least a
/// sliver, and only exactly 100% fills the last cell.
fn progress_bar_spans(progress: f64, width: usize) -> Vec<Span<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let p = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let total = width * 8;
    let mut eighths = (p * total as f64).round() as usize;
    if p > 0.0 && eighths == 0 {
        eighths = 1;
    }
    if p < 1.0 && eighths >= total {
        eighths = total - 1;
    }
    let full = eighths / 8;
    let part = eighths % 8;

    let cell_color = |i: usize| {
        gradient_color(if width <= 1 {
            1.0
        } else {
            i as f64 / (width - 1) as f64
        })
    };

    let mut spans = Vec::with_capacity(width + 1);
    for i in 0..full {
        spans.push(Span::styled("█", Style::default().fg(cell_color(i))));
    }
    let mut used = full;
    if part > 0 {
        spans.push(Span::styled(
            PARTIAL_BLOCKS[part - 1].to_string(),
            Style::default().fg(cell_color(full)),
        ));
        used += 1;
    }
    let empty = width.saturating_sub(used);
    if empty > 0 {
        spans.push(Span::styled("░".repeat(empty), style_faint()));
    }
    spans
}

/// A full-width progress line indented by two columns, or `None` when there is
/// nothing actionable to measure or no room for a meaningful bar.
fn progress_line(counts: TodoCounts, width: u16, min_bar: usize) -> Option<Line<'static>> {
    let bar_width = usize::from(width.saturating_sub(2));
    if bar_width < min_bar {
        return None;
    }
    let progress = counts.progress()?;
    let mut spans = vec![Span::raw("  ")];
    spans.extend(progress_bar_spans(progress, bar_width));
    Some(Line::from(spans))
}

// ---------------------------------------------------------------------------
// Grouping and ordering
// ---------------------------------------------------------------------------

/// Normalize a todo's group label, treating empty/whitespace as ungrouped.
fn todo_group_key(todo: &crate::todo::TodoItem) -> Option<&str> {
    todo.group
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
}

type TodoGroup<'a> = (Option<&'a str>, Vec<&'a crate::todo::TodoItem>);

/// Borrow labels from the frame snapshot. The index is only for lookup, so
/// rendering preserves first appearance and leaves ungrouped work last.
fn grouped_todos(todos: &[crate::todo::TodoItem]) -> Option<Vec<TodoGroup<'_>>> {
    if !todos.iter().any(|todo| todo_group_key(todo).is_some()) {
        return None;
    }
    let mut indices = std::collections::HashMap::new();
    let mut groups: Vec<TodoGroup<'_>> = Vec::new();
    let mut other = Vec::new();
    for todo in todos {
        let Some(key) = todo_group_key(todo) else {
            other.push(todo);
            continue;
        };
        let index = *indices.entry(key).or_insert_with(|| {
            groups.push((Some(key), Vec::new()));
            groups.len() - 1
        });
        groups[index].1.push(todo);
    }
    if !other.is_empty() {
        groups.push((None, other));
    }
    Some(groups)
}

fn status_sort_rank(status: &str) -> u8 {
    match status {
        "in_progress" => 0,
        "pending" | "blocked" => 1,
        "completed" => 2,
        "cancelled" => 3,
        _ => 4,
    }
}

/// Blocked, not-yet-finished work: shown with ⊳ and sorted behind runnable
/// items of the same status.
///
/// A `blocked_by` entry whose prerequisite has already completed no longer
/// blocks anything — see [`crate::todo::todo_still_blocked`] — so the row keeps
/// its normal status icon and reads as the runnable work it is.
fn is_blocked(
    todo: &crate::todo::TodoItem,
    completed: &std::collections::HashSet<&str>,
) -> bool {
    crate::todo::todo_still_blocked(todo, completed)
}

/// Active work first, then runnable open items, then blocked ones, then
/// finished and abandoned work. The sort is stable, so ties keep list order.
fn sort_todos_by_status<'a>(
    todos: &[&'a crate::todo::TodoItem],
    completed: &std::collections::HashSet<&str>,
) -> Vec<&'a crate::todo::TodoItem> {
    let mut sorted: Vec<&crate::todo::TodoItem> = todos.to_vec();
    sorted.sort_by_key(|todo| (status_sort_rank(&todo.status), is_blocked(todo, completed)));
    sorted
}

/// Does any todo carry a confidence score? When none do, a `?%` on every row is
/// pure noise; when some do, the unscored ones are worth flagging.
fn any_scored<'a>(todos: impl IntoIterator<Item = &'a crate::todo::TodoItem>) -> bool {
    todos
        .into_iter()
        .any(|todo| todo_display_confidence(todo).is_some())
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct RowOpts {
    /// Show the `‼` marker for high-priority items (expanded widget).
    priority_marker: bool,
    /// Leading-space depth used when items sit under a group header.
    indent: usize,
    /// Show `?%` for items without a score (only meaningful when peers have one).
    flag_unscored: bool,
}

/// Render one todo as a line.
///
/// Optional parts (`(blocked)`, confidence, priority marker) are dropped in
/// that order whenever keeping them would leave the title fewer than
/// `MIN_TITLE_COLS` columns, so a narrow panel loses decoration before it loses
/// the thing the row exists to say. All widths are display columns, never byte
/// lengths.
fn push_todo_item_line(
    lines: &mut Vec<Line<'static>>,
    todo: &crate::todo::TodoItem,
    inner: Rect,
    opts: RowOpts,
    completed: &std::collections::HashSet<&str>,
) {
    let blocked = is_blocked(todo, completed);
    let (icon, icon_style) = if blocked {
        ("⊳", style_warning().add_modifier(Modifier::DIM))
    } else {
        match todo.status.as_str() {
            "completed" => ("\u{2713}", style_success()),
            "in_progress" => ("\u{25b6}", style_warning().add_modifier(Modifier::BOLD)),
            "cancelled" => ("\u{2717}", style_danger().add_modifier(Modifier::DIM)),
            _ => ("\u{25cb}", style_muted()),
        }
    };
    let icon_span = format!("{icon} ");

    let marker = if opts.priority_marker && todo.priority == "high" {
        "\u{203c} "
    } else {
        ""
    };
    let blocked_label = if blocked { " (blocked)" } else { "" };
    let show_conf = opts.flag_unscored || todo_display_confidence(todo).is_some();
    let conf_cols = if show_conf {
        usize::from(todo_confidence_suffix_width(todo))
    } else {
        0
    };

    let width = usize::from(inner.width);
    let fixed = opts.indent + icon_span.width();
    let reserved = |blocked_kept: bool, conf_kept: bool, marker_kept: bool| {
        fixed
            + if blocked_kept {
                blocked_label.width()
            } else {
                0
            }
            + if conf_kept { conf_cols } else { 0 }
            + if marker_kept { marker.width() } else { 0 }
    };
    let fits =
        |b: bool, c: bool, m: bool| width.saturating_sub(reserved(b, c, m)) >= MIN_TITLE_COLS;

    let (mut keep_blocked, mut keep_conf, mut keep_marker) = (true, show_conf, true);
    if !fits(keep_blocked, keep_conf, keep_marker) {
        keep_blocked = false;
        if !fits(keep_blocked, keep_conf, keep_marker) {
            keep_conf = false;
            if !fits(keep_blocked, keep_conf, keep_marker) {
                keep_marker = false;
            }
        }
    }

    let max_len = width.saturating_sub(reserved(keep_blocked, keep_conf, keep_marker));
    let content: String = if max_len == 0 {
        String::new()
    } else {
        truncate_smart(&todo.content, max_len).to_string()
    };

    let content_style = match todo.status.as_str() {
        "completed" => style_dim().add_modifier(Modifier::CROSSED_OUT),
        "in_progress" => style_title(),
        _ if blocked => style_dim(),
        _ => style_muted(),
    };

    let mut spans = Vec::new();
    if opts.indent > 0 {
        spans.push(Span::raw(" ".repeat(opts.indent)));
    }
    spans.push(Span::styled(icon_span, icon_style));
    if keep_marker && !marker.is_empty() {
        spans.push(Span::styled(
            marker,
            style_danger().add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(content, content_style));
    if keep_conf {
        push_todo_confidence_suffix(&mut spans, todo);
    }
    if keep_blocked && !blocked_label.is_empty() {
        spans.push(Span::styled(blocked_label, style_dim()));
    }
    lines.push(Line::from(spans));
}

fn footer_line(remaining: usize, remaining_done: usize) -> Line<'static> {
    let text = if remaining_done == remaining {
        format!("  +{remaining} done")
    } else if remaining_done > 0 {
        format!("  +{remaining} more ({remaining_done} done)")
    } else {
        format!("  +{remaining} more")
    };
    Line::from(Span::styled(text, style_dim()))
}

// ---------------------------------------------------------------------------
// Headers
// ---------------------------------------------------------------------------

/// Header label for the todo slot: "Plan" when the items are the shared
/// swarm plan projection, "Todos" for the session's own private list.
fn todos_widget_label(data: &InfoWidgetData) -> &'static str {
    if data.todos_are_swarm_plan {
        "Plan"
    } else {
        "Todos"
    }
}

/// `Todos 2/5  ●●▶○○ · confidence 82% · loop 70%`, fitted to `width`.
///
/// The label and counter always render. Everything else is placed against the
/// room actually left: confidence first, then the loop score (each only if the
/// pips would still have a few columns afterwards), and the pip meter takes
/// what remains up to `pip_cap`.
fn todos_header_spans(
    data: &InfoWidgetData,
    counts: TodoCounts,
    width: u16,
    pip_cap: usize,
    goal: Option<&crate::todo::TodoGoal>,
) -> Vec<Span<'static>> {
    let mut spans = vec![
        Span::styled(format!("{} ", todos_widget_label(data)), style_title()),
        Span::styled(
            format!("{}/{}", counts.completed, counts.actionable()),
            style_muted(),
        ),
    ];
    let mut room = usize::from(width).saturating_sub(spans_cols(&spans));

    let confidence = aggregate_todo_confidence(&data.todos);
    let confidence_cols = usize::from(aggregate_confidence_suffix_width(confidence));
    let loop_cols = goal.map_or(0, |g| usize::from(goal_loop_suffix_width(g)));

    // Two columns of spacer plus a few pips is the least worth drawing.
    let reserve = 2 + counts.total.min(4);
    let show_confidence = confidence_cols > 0 && room >= confidence_cols + reserve;
    if show_confidence {
        room -= confidence_cols;
    }
    let show_loop = loop_cols > 0 && room >= loop_cols + reserve;
    if show_loop {
        room -= loop_cols;
    }

    push_todo_pips(&mut spans, data, room.saturating_sub(2).min(pip_cap));
    if show_confidence {
        push_aggregate_confidence_suffix(&mut spans, confidence);
    }
    if show_loop && let Some(goal) = goal {
        push_goal_loop_suffix(&mut spans, goal);
    }
    spans
}

fn push_group_header(
    lines: &mut Vec<Line<'static>>,
    name: &str,
    items: &[&crate::todo::TodoItem],
    goal: Option<&crate::todo::TodoGoal>,
    inner: Rect,
) {
    // Same denominator as the widget header: cancelled work is not outstanding.
    let counts = count_iter(items.iter().copied());
    let counter = format!(" {}/{}", counts.completed, counts.actionable());
    let confidence = aggregate_todo_confidence(items.iter().copied());
    let confidence_cols = usize::from(aggregate_confidence_suffix_width(confidence));
    let loop_cols = goal.map_or(0, |g| usize::from(goal_loop_suffix_width(g)));

    let mut room = usize::from(inner.width).saturating_sub(counter.width());
    let show_confidence = confidence_cols > 0 && room >= confidence_cols + MIN_GROUP_NAME_COLS;
    if show_confidence {
        room -= confidence_cols;
    }
    let show_loop = loop_cols > 0 && room >= loop_cols + MIN_GROUP_NAME_COLS;
    if show_loop {
        room -= loop_cols;
    }

    let highlight = items.iter().any(|t| t.status == "in_progress");
    let name_style = if highlight {
        style_warning().add_modifier(Modifier::BOLD)
    } else {
        style_title()
    };
    let name = if room == 0 {
        String::new()
    } else {
        truncate_smart(name, room).to_string()
    };

    let mut spans = vec![
        Span::styled(name, name_style),
        Span::styled(counter, style_muted()),
    ];
    if show_confidence {
        push_aggregate_confidence_suffix(&mut spans, confidence);
    }
    if show_loop && let Some(goal) = goal {
        push_goal_loop_suffix(&mut spans, goal);
    }
    lines.push(Line::from(spans));
}

// ---------------------------------------------------------------------------
// Bodies
// ---------------------------------------------------------------------------

/// Render todos partitioned by group, honoring a `max_lines` budget that counts
/// both group headers and item rows. Returns the rendered lines, the number of
/// todo items actually shown, and how many of the *hidden* items are completed
/// (for the "+N more (M done)" footer).
fn render_grouped_todo_lines(
    groups: &[TodoGroup<'_>],
    goals: &[crate::todo::TodoGoal],
    inner: Rect,
    show_priority_marker: bool,
    max_lines: usize,
) -> (Vec<Line<'static>>, usize, usize) {
    let opts = RowOpts {
        priority_marker: show_priority_marker,
        indent: 2,
        flag_unscored: groups
            .iter()
            .any(|(_, items)| any_scored(items.iter().copied())),
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut shown = 0usize;
    let mut hidden_done = 0usize;
    // One completed-id set for the whole list: a group may be unblocked by an
    // item in a different group, so resolving per group would miss it.
    let completed = crate::todo::completed_todo_ids(
        groups
            .iter()
            .flat_map(|(_, items)| items.iter().copied()),
    );

    for (group, items) in groups {
        // A group needs a heading and at least one item. Hidden groups
        // contribute only to the footer and need no allocation or sorting.
        if lines.len() + 1 >= max_lines {
            hidden_done += items.iter().filter(|t| t.status == "completed").count();
            continue;
        }
        let goal = goal_for_group(goals, *group);
        push_group_header(&mut lines, group.unwrap_or("Other"), items, goal, inner);
        let sorted = sort_todos_by_status(items, &completed);
        let visible = sorted.len().min(max_lines - lines.len());
        for todo in &sorted[..visible] {
            push_todo_item_line(&mut lines, todo, inner, opts, &completed);
        }
        shown += visible;
        hidden_done += sorted[visible..]
            .iter()
            .filter(|t| t.status == "completed")
            .count();
    }
    (lines, shown, hidden_done)
}

/// Grouped body plus overflow footer, never exceeding `rows` lines. Content is
/// preferred over the footer: the item budget only shrinks to make room for the
/// footer while something is still shown.
fn grouped_body(
    groups: &[TodoGroup<'_>],
    goals: &[crate::todo::TodoGoal],
    inner: Rect,
    show_priority_marker: bool,
    cap: usize,
    rows: usize,
) -> Vec<Line<'static>> {
    let total: usize = groups.iter().map(|(_, items)| items.len()).sum();
    // One line per group and item. Reserve a footer before rendering so
    // overflow never requires rebuilding the visible groups a second time.
    let limit = cap.min(rows);
    let budget = if total + groups.len() > limit && limit == rows && limit > 2 {
        limit - 1
    } else {
        limit
    };
    let (mut lines, shown, hidden_done) =
        render_grouped_todo_lines(groups, goals, inner, show_priority_marker, budget);
    if shown < total && lines.len() < rows {
        lines.push(footer_line(total - shown, hidden_done));
    }
    lines
}

/// Select only the visible prefix. Equal ranks retain their original order.
/// The compact Session strip uses the same rows without a second heading.
pub(super) fn flat_body(
    data: &InfoWidgetData,
    inner: Rect,
    priority_marker: bool,
    cap: usize,
    rows: usize,
) -> Vec<Line<'static>> {
    let total = data.todos.len();
    if rows == 0 || total == 0 {
        return Vec::new();
    }
    let mut limit = cap.max(1).min(rows).min(total);
    if total > limit && limit == rows && limit > 1 {
        limit -= 1;
    }

    let mut visible = Vec::with_capacity(limit);
    let mut hidden_done = 0usize;
    let completed = crate::todo::completed_todo_ids(&data.todos);
    for todo in &data.todos {
        hidden_done += usize::from(todo.status == "completed");
        let key = (status_sort_rank(&todo.status), is_blocked(todo, &completed));
        let index = visible.partition_point(|(rank, _)| *rank <= key);
        if index < limit {
            if visible.len() == limit {
                visible.pop();
            }
            visible.insert(index, (key, todo));
        }
    }

    let opts = RowOpts {
        priority_marker,
        indent: 0,
        flag_unscored: any_scored(&data.todos),
    };
    let mut lines = Vec::with_capacity(rows.min(total));
    for (_, todo) in visible {
        hidden_done -= usize::from(todo.status == "completed");
        push_todo_item_line(&mut lines, todo, inner, opts, &completed);
    }
    if total > limit && lines.len() < rows {
        lines.push(footer_line(total - limit, hidden_done));
    }
    lines
}

/// Header + (optional bar) + body shared by the widget and expanded forms.
fn render_todos_body(
    data: &InfoWidgetData,
    inner: Rect,
    pip_cap: usize,
    show_bar: bool,
    priority_marker: bool,
    item_cap: usize,
    body_rows: impl Fn(usize) -> usize,
) -> Vec<Line<'static>> {
    let counts = count_todos(&data.todos);
    let groups = grouped_todos(&data.todos);
    // In grouped mode each group header carries its own goal; in the flat list
    // the whole list is one implicit goal and its loop score lives on the header.
    let flat_goal = if groups.is_none() {
        goal_for_group(&data.todo_goals, None)
    } else {
        None
    };

    let mut lines = vec![Line::from(todos_header_spans(
        data,
        counts,
        inner.width,
        pip_cap,
        flat_goal,
    ))];
    if show_bar && inner.height >= 5 {
        lines.extend(progress_line(counts, inner.width, 4));
    }

    let rows = body_rows(lines.len());
    if rows == 0 {
        return lines;
    }
    // A single remaining row should show the active task, even for a
    // grouped plan that cannot fit both its heading and the task.
    let body = match groups {
        Some(mut groups) if rows >= 2 => {
            // Keep the saved order whenever everything fits. When clipped,
            // bring the first active group forward without reordering its peers.
            if counts.in_progress > 0
                && counts.total + groups.len() > rows.min(item_cap)
                && let Some(index) = groups
                    .iter()
                    .position(|(_, items)| items.iter().any(|item| item.status == "in_progress"))
            {
                groups[..=index].rotate_right(1);
            }
            grouped_body(
                &groups,
                &data.todo_goals,
                inner,
                priority_marker,
                item_cap,
                rows,
            )
        }
        _ => flat_body(data, inner, priority_marker, item_cap, rows),
    };
    lines.extend(body);
    lines
}

// ---------------------------------------------------------------------------
// Public renderers
// ---------------------------------------------------------------------------

/// Render todos widget content. An empty list renders nothing so the widget
/// collapses instead of holding a placeholder line.
///
/// Every row is budgeted against `inner.height`, including the progress bar
/// and the "+N more" footer, so the content never overflows its panel.
pub(super) fn render_todos_widget(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    if inner.height == 0 || inner.width == 0 || data.todos.is_empty() {
        return Vec::new();
    }
    let height = usize::from(inner.height);
    render_todos_body(
        data,
        inner,
        WIDGET_PIP_CAP,
        true,
        false,
        MAX_WIDGET_ITEMS,
        |used| height.saturating_sub(used),
    )
}

/// Expanded form: priority markers and up to `MAX_TODO_LINES` lines in total
/// (header, items and footer included).
pub(super) fn render_todos_expanded(data: &InfoWidgetData, inner: Rect) -> Vec<Line<'static>> {
    if inner.height == 0 || inner.width == 0 || data.todos.is_empty() {
        return Vec::new();
    }
    let height = usize::from(inner.height).min(MAX_TODO_LINES);
    render_todos_body(
        data,
        inner,
        EXPANDED_PIP_CAP,
        false,
        true,
        usize::MAX,
        |used| height.saturating_sub(used),
    )
}

/// Compact summary row, degraded to fit `width`: drop the loop score, then the
/// confidence, then the "total" figure, and finally fall back to glyphs.
fn compact_summary_spans(
    counts: TodoCounts,
    confidence: Option<u8>,
    goal: Option<&crate::todo::TodoGoal>,
    width: usize,
) -> Vec<Span<'static>> {
    let separator = || Span::styled(" · ", style_faint());
    // The state counts sum to the total, so the row reconciles on its own
    // instead of leaving the reader to infer how much is done.
    let build = |show_total: bool, show_confidence: bool, show_loop: bool| {
        let mut spans: Vec<Span<'static>> = Vec::new();
        if show_total {
            spans.push(Span::styled(
                format!("{} total", counts.total),
                style_muted(),
            ));
            spans.push(separator());
        }
        spans.push(Span::styled(
            format!("{} active", counts.in_progress),
            style_warning(),
        ));
        spans.push(separator());
        spans.push(Span::styled(format!("{} open", counts.open), style_muted()));
        spans.push(separator());
        spans.push(Span::styled(
            format!("{} done", counts.completed),
            style_success(),
        ));
        // Only surfaced when it happened: most lists never cancel anything, and
        // a permanent "0 cancelled" would just crowd the row.
        if counts.cancelled > 0 {
            spans.push(separator());
            spans.push(Span::styled(
                format!("{} cancelled", counts.cancelled),
                style_danger().add_modifier(Modifier::DIM),
            ));
        }
        if show_confidence {
            push_aggregate_confidence_suffix(&mut spans, confidence);
        }
        if show_loop && let Some(goal) = goal {
            push_goal_loop_suffix(&mut spans, goal);
        }
        spans
    };

    for (total, conf, loop_score) in [
        (true, true, true),
        (true, true, false),
        (true, false, false),
        (false, false, false),
    ] {
        let spans = build(total, conf, loop_score);
        if spans_cols(&spans) <= width {
            return spans;
        }
    }

    let mut spans = vec![
        Span::styled(format!("▶{}", counts.in_progress), style_warning()),
        Span::raw(" "),
        Span::styled(format!("○{}", counts.open), style_muted()),
        Span::raw(" "),
        Span::styled(format!("✓{}", counts.completed), style_success()),
    ];
    if counts.cancelled > 0 {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!("✗{}", counts.cancelled),
            style_danger().add_modifier(Modifier::DIM),
        ));
    }
    spans
}

pub(super) fn render_todos_compact(data: &InfoWidgetData, inner: Rect) -> Option<Line<'static>> {
    if data.todos.is_empty() {
        return None;
    }
    let label = format!("{} ", todos_widget_label(data));
    let width = usize::from(inner.width);
    let budget = width.saturating_sub(label.width());
    let mut spans = vec![Span::styled(truncate_smart(&label, width), style_title())];
    let counts = count_todos(&data.todos);
    let summary = compact_summary_spans(
        counts,
        aggregate_todo_confidence(&data.todos),
        goal_for_group(&data.todo_goals, None),
        budget,
    );
    if spans_cols(&summary) <= budget {
        spans.extend(summary);
    } else {
        let completed = format!("{}/{}", counts.completed, counts.actionable());
        spans.push(Span::styled(
            truncate_smart(&completed, budget),
            style_muted(),
        ));
    }
    Some(Line::from(spans))
}

#[cfg(test)]
#[path = "info_widget_todos/tests.rs"]
mod tests;
