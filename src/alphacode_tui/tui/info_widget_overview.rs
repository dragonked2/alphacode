use super::info_widget::{InfoWidgetData, is_traceworthy_memory_event, session_identity_height};

pub(crate) const MAX_TODO_LINES: usize = 12;

/// Minimum usable bar cells before `render_todos_compact` draws its inline
/// progress bar. Must stay equal to the `min_bar` argument the renderer passes
/// to `progress_line`; the compact height estimate keys off it.
const TODOS_COMPACT_MIN_BAR: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InfoPageKind {
    Summary,
    TodosExpanded,
    MemoryExpanded,
}

pub(crate) struct PageLayout {
    pub pages: Vec<InfoPageKind>,
    pub max_page_height: u16,
}

pub(crate) fn compute_page_layout(
    data: &InfoWidgetData,
    inner_width: usize,
    inner_height: u16,
) -> PageLayout {
    let compact_height =
        compact_overview_height(data, inner_width, compact_todos_width(inner_width));
    if compact_height == 0 || inner_height == 0 {
        return PageLayout {
            pages: Vec::new(),
            max_page_height: 0,
        };
    }

    // Detail tabs have their own contents and can fit in a shorter panel than
    // a copy of the summary plus details. Size the card once for all its tabs.
    let mut pages = vec![InfoPageKind::Summary];
    let mut max_page_height = compact_height;
    if inner_height >= 2 && inner_width >= 26 {
        for (kind, height) in [
            (InfoPageKind::TodosExpanded, expanded_todos_height(data)),
            (InfoPageKind::MemoryExpanded, expanded_memory_height(data)),
        ] {
            if height > 0 {
                pages.push(kind);
                max_page_height = max_page_height.max(height);
            }
        }
    }
    PageLayout {
        pages,
        max_page_height: max_page_height.min(inner_height),
    }
}

fn compact_todos_height(data: &InfoWidgetData, inner_width: u16) -> u16 {
    if data.todos.is_empty() {
        return 0;
    }
    // `render_todos_compact` draws a title and a summary row, plus a progress
    // bar whenever the width can seat `min_bar` cells. Counting only the two
    // fixed rows under-reported the block by a line, which both clipped the bar
    // and let expanded pages be sized from a wrong compact baseline.
    2 + u16::from(todos_progress_bar_renders(&data.todos, inner_width))
}

/// Whether `render_todos_compact` will emit its inline progress bar for this
/// list at `inner_width`. Mirrors the renderer's own gate so the height
/// estimate and the rendered lines cannot drift apart.
///
/// `render_todos_compact` calls `progress_line(counts, width - 2, 8)`, and
/// `progress_line` then subtracts its own two-column indent, so the bar needs
/// `inner_width - 4 >= 8`. It is additionally skipped when nothing is
/// actionable (`Todos 0/0`), because there is no meaningful fraction to draw.
fn todos_progress_bar_renders(todos: &[crate::todo::TodoItem], inner_width: u16) -> bool {
    let bar_width = usize::from(inner_width.saturating_sub(4));
    if bar_width < TODOS_COMPACT_MIN_BAR {
        return false;
    }
    todos.iter().any(|todo| todo.status != "cancelled")
}

fn compact_model_height(data: &InfoWidgetData, inner_width: usize) -> u16 {
    u16::from(data.model.is_some()) + session_identity_height(data, inner_width)
}

fn compact_telemetry_height(data: &InfoWidgetData) -> u16 {
    let has_context = data.has_data_for(super::info_widget::WidgetKind::ContextUsage);
    let has_usage = data.usage_info.as_ref().is_some_and(|info| info.available);
    let has_memory = data
        .memory_info
        .as_ref()
        .is_some_and(|info| info.should_render());
    u16::from(has_context || has_usage || has_memory)
}

fn compact_background_height(data: &InfoWidgetData) -> u16 {
    if let Some(info) = &data.background_info
        && info.running_count > 0
    {
        let task_lines = info.running_tasks.len().min(3) as u16;
        let overflow_line = u16::from(info.running_tasks.len() > 3);
        return 1 + task_lines + overflow_line;
    }
    0
}

fn compact_compaction_height(data: &InfoWidgetData) -> u16 {
    if data.compaction_info.is_some() { 2 } else { 0 }
}

fn compact_git_height(data: &InfoWidgetData) -> u16 {
    if let Some(info) = &data.git_info
        && info.is_interesting()
    {
        return 1;
    }
    0
}

fn compact_overview_height(data: &InfoWidgetData, inner_width: usize, todos_width: u16) -> u16 {
    compact_model_height(data, inner_width)
        + compact_telemetry_height(data)
        + compact_todos_height(data, todos_width)
        + compact_background_height(data)
        + compact_compaction_height(data)
        + compact_git_height(data)
}

/// Width the compact Todos block is rendered at. The overview's page layout is
/// computed against the widget's *inner* width, and the todos renderer receives
/// that same rect, so the progress-bar gate must be evaluated at exactly this
/// width or the height estimate and the drawn rows disagree.
fn compact_todos_width(inner_width: usize) -> u16 {
    u16::try_from(inner_width).unwrap_or(u16::MAX)
}

fn expanded_todos_height(data: &InfoWidgetData) -> u16 {
    if data.todos.is_empty() {
        return 0;
    }

    let item_height = data.todos.len().min(MAX_TODO_LINES);
    let groups: std::collections::HashSet<_> = data
        .todos
        .iter()
        .filter_map(|todo| todo.group.as_deref())
        .collect();
    let group_height = if groups.is_empty() {
        0
    } else {
        groups.len() + usize::from(data.todos.iter().any(|todo| todo.group.is_none()))
    };
    (1 + item_height + group_height).min(MAX_TODO_LINES) as u16
}

fn expanded_memory_height(data: &InfoWidgetData) -> u16 {
    if let Some(info) = &data.memory_info
        && info.should_render()
    {
        let mut height = 1u16;
        if info.should_show_activity() {
            height += 1 + 4;
            if let Some(activity) = &info.activity
                && activity
                    .recent_events
                    .iter()
                    .any(is_traceworthy_memory_event)
            {
                height += 1;
            }
        }
        return height;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::{InfoPageKind, compute_page_layout};
    use crate::alphacode_tui::prompt::ContextInfo;
    use crate::alphacode_tui::todo::TodoItem;
    use crate::alphacode_tui::tui::info_widget::{
        InfoWidgetData, MemoryInfo, WidgetKind, is_overview_mergeable,
    };
    use std::collections::HashMap;

    #[test]
    fn compute_page_layout_falls_back_to_compact_page() {
        let data = InfoWidgetData {
            model: Some("gpt-test".to_string()),
            ..Default::default()
        };

        let layout = compute_page_layout(&data, 40, 8);

        assert_eq!(layout.pages.len(), 1);
        assert_eq!(layout.pages[0], InfoPageKind::Summary);
    }

    #[test]
    fn compute_page_layout_keeps_multiple_expanded_pages_when_height_allows() {
        let data = InfoWidgetData {
            todos: vec![TodoItem {
                group: None,
                content: "ship refactor".to_string(),
                status: "pending".to_string(),
                priority: "high".to_string(),
                id: "todo-1".to_string(),
                blocked_by: Vec::new(),
                assigned_to: None,
                confidence: None,
                completion_confidence: None,
                confidence_history: Vec::new(),
            }],
            memory_info: Some(MemoryInfo {
                total_count: 3,
                project_count: 2,
                global_count: 1,
                by_category: HashMap::from([("fact".to_string(), 3usize)]),
                sidecar_model: Some("openai · gpt-5.3-codex-spark".to_string()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let layout = compute_page_layout(&data, 40, 3);
        assert!(
            layout.pages
                == [
                    InfoPageKind::Summary,
                    InfoPageKind::TodosExpanded,
                    InfoPageKind::MemoryExpanded,
                ]
        );
        assert_eq!(layout.max_page_height, 3);
    }

    #[test]
    fn session_overview_combines_model_context_and_memory() {
        let data = InfoWidgetData {
            model: Some("gpt-test".to_string()),
            context_info: Some(ContextInfo {
                total_chars: 1_200,
                ..Default::default()
            }),
            memory_info: Some(MemoryInfo {
                total_count: 3,
                project_count: 2,
                global_count: 1,
                ..Default::default()
            }),
            ..Default::default()
        };

        assert!(data.has_data_for(WidgetKind::Overview));
        assert!(is_overview_mergeable(WidgetKind::ContextUsage));
        assert!(is_overview_mergeable(WidgetKind::MemoryActivity));
        assert!(is_overview_mergeable(WidgetKind::UsageLimits));
        let layout = compute_page_layout(&data, 40, 5);
        assert!(layout.max_page_height >= 2);
    }

    #[test]
    fn compact_overview_survives_a_short_margin_pocket() {
        let data = InfoWidgetData {
            model: Some("gpt-test".to_string()),
            context_info: Some(ContextInfo {
                total_chars: 1_200,
                ..Default::default()
            }),
            memory_info: Some(MemoryInfo {
                total_count: 3,
                project_count: 2,
                global_count: 1,
                ..Default::default()
            }),
            ..Default::default()
        };

        let layout = compute_page_layout(&data, 22, 2);

        assert_eq!(layout.pages.len(), 1);
        assert_eq!(layout.pages[0], InfoPageKind::Summary);
        assert_eq!(layout.max_page_height, 2);
    }
}
