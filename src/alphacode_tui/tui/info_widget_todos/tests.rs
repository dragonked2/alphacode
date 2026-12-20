use super::*;

fn todo(status: &str) -> crate::todo::TodoItem {
    crate::todo::TodoItem {
        content: "work".to_string(),
        status: status.to_string(),
        priority: "medium".to_string(),
        id: status.to_string(),
        ..crate::todo::TodoItem::default()
    }
}

fn list(statuses: &[&str]) -> Vec<crate::todo::TodoItem> {
    statuses.iter().map(|status| todo(status)).collect()
}

fn data(statuses: &[&str]) -> InfoWidgetData {
    InfoWidgetData {
        todos: list(statuses),
        ..InfoWidgetData::default()
    }
}

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn cols(line: &Line<'_>) -> usize {
    unicode_width::UnicodeWidthStr::width(line_text(line).as_str())
}

fn pip_text(data: &InfoWidgetData, width_pips: usize) -> String {
    let mut spans = Vec::new();
    push_todo_pips(&mut spans, data, width_pips);
    spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>()
        .trim()
        .to_string()
}

fn rect(width: u16) -> Rect {
    Rect::new(0, 0, width, 24)
}

/// The completed-id set the renderers resolve `blocked_by` against. Most tests
/// build a small synthetic list, so an empty set (nothing has completed) is the
/// right default; the stale-dependency test passes a populated one.
fn no_completed() -> std::collections::HashSet<&'static str> {
    std::collections::HashSet::new()
}

fn grouped(labels: &[(&str, &str)]) -> Vec<crate::todo::TodoItem> {
    labels
        .iter()
        .map(|(group, status)| crate::todo::TodoItem {
            group: Some((*group).to_string()),
            ..todo(status)
        })
        .collect()
}

/// The buckets partition the list. Any status the renderer does not know
/// about is open work, not silently dropped.
#[test]
fn the_four_buckets_account_for_every_todo() {
    let counts = count_todos(&list(&[
        "completed",
        "in_progress",
        "pending",
        "cancelled",
        "blocked",
        "something-a-plan-invented",
    ]));
    assert_eq!(counts.total, 6);
    assert_eq!(counts.completed, 1);
    assert_eq!(counts.in_progress, 1);
    assert_eq!(counts.cancelled, 1);
    assert_eq!(counts.open, 3, "unknown statuses count as open work");
    assert_eq!(
        counts.completed + counts.in_progress + counts.cancelled + counts.open,
        counts.total
    );
}

/// The bug: `open` used to be `total - completed`, which counted the item
/// the agent is working on right now as untouched.
#[test]
fn in_progress_work_is_not_also_counted_as_open() {
    let counts = count_todos(&list(&["in_progress", "pending"]));
    assert_eq!(counts.open, 1);
    assert_eq!(counts.in_progress, 1);
}

/// Cancelled work is not outstanding, so it leaves the denominator.
#[test]
fn cancelling_the_last_item_completes_the_counter() {
    let counts = count_todos(&list(&["completed", "completed", "cancelled"]));
    assert_eq!(
        (counts.completed, counts.actionable()),
        (2, 2),
        "2/2, not 2/3 forever"
    );
    assert_eq!(counts.progress(), Some(1.0));
}

#[test]
fn an_empty_list_counts_to_zero() {
    let counts = count_todos(&[]);
    assert_eq!(counts, TodoCounts::default());
    assert_eq!(counts.actionable(), 0);
    assert_eq!(counts.progress(), None);
}

#[test]
fn a_small_list_gets_one_pip_per_todo() {
    let pips = pip_text(&data(&["completed", "in_progress", "pending"]), 10);
    assert_eq!(pips, "●●○", "done, then active, then open");
}

#[test]
fn a_cancelled_todo_is_visible_but_de_emphasised() {
    let pips = pip_text(&data(&["completed", "cancelled"]), 10);
    assert_eq!(pips, "●·");
}

/// A single active item in a large list is exactly what the user is
/// watching; proportional rounding alone would round it away to nothing.
#[test]
fn collapsing_never_hides_a_state_that_has_work_in_it() {
    let mut statuses = vec!["completed"; 199];
    statuses.push("in_progress");
    let pips = pip_text(&data(&statuses), 8);
    assert!(
        pips.contains('●'),
        "the lone in-progress item must still get a pip: {pips}"
    );
    assert_eq!(pips.chars().count(), 8, "and the budget is still respected");
}

#[test]
fn collapsing_respects_the_pip_budget() {
    for width in 1..=16usize {
        let statuses = ["completed", "in_progress", "pending", "cancelled"].repeat(30);
        let pips = pip_text(&data(&statuses), width);
        assert!(
            pips.chars().count() <= width,
            "width {width} overflowed to {} pips",
            pips.chars().count()
        );
    }
}

/// The budget is hard: a list slightly larger than the room collapses
/// rather than spilling past the panel edge.
#[test]
fn a_list_just_over_budget_collapses_instead_of_overflowing() {
    let pips = pip_text(&data(&["pending"; 11]), 6);
    assert!(pips.chars().count() <= 6, "{pips}");
    assert!(!pips.is_empty());
}

#[test]
fn a_zero_width_meter_renders_nothing() {
    assert_eq!(pip_text(&data(&["pending"]), 0), "");
    assert_eq!(pip_text(&data(&[]), 10), "");
    let mut spans = Vec::new();
    push_todo_pips(&mut spans, &data(&["pending"]), 0);
    assert!(spans.is_empty(), "no stray spacer when no pips are drawn");
}

/// A header on the last available line describes nothing. Spending the row
/// on the "+N more" footer tells the reader strictly more.
#[test]
fn a_group_header_is_never_rendered_without_an_item_under_it() {
    let todos = grouped(&[("alpha", "pending"), ("beta", "pending")]);
    let groups = grouped_todos(&todos).expect("todos declare groups");
    for max_lines in 1..=4usize {
        let (lines, shown, _) = render_grouped_todo_lines(&groups, &[], rect(60), false, max_lines);
        assert!(lines.len() <= max_lines, "budget {max_lines} overflowed");
        if !lines.is_empty() {
            assert!(
                shown > 0,
                "budget {max_lines} rendered {} header-only line(s)",
                lines.len()
            );
        }
    }
}

#[test]
fn groups_render_their_items_when_the_budget_allows() {
    let todos = grouped(&[("alpha", "pending"), ("alpha", "completed")]);
    let groups = grouped_todos(&todos).expect("todos declare groups");
    let (lines, shown, hidden_done) = render_grouped_todo_lines(&groups, &[], rect(60), false, 8);
    assert_eq!(shown, 2);
    assert_eq!(hidden_done, 0);
    assert_eq!(lines.len(), 3, "one header plus two items");
}

#[test]
fn hidden_completed_items_are_reported_per_group() {
    let todos = grouped(&[
        ("alpha", "pending"),
        ("alpha", "completed"),
        ("beta", "completed"),
    ]);
    let groups = grouped_todos(&todos).expect("todos declare groups");
    // Budget fits alpha's header + its pending item only.
    let (_, shown, hidden_done) = render_grouped_todo_lines(&groups, &[], rect(60), false, 2);
    assert_eq!(shown, 1);
    assert_eq!(hidden_done, 2);
}

/// The ungrouped bucket sorts last so named goals lead, and named groups
/// keep the order they first appear in.
#[test]
fn ungrouped_todos_collapse_into_a_trailing_bucket() {
    let mut todos = grouped(&[("beta", "pending"), ("alpha", "pending")]);
    todos.push(todo("pending"));
    let groups = grouped_todos(&todos).expect("some todos declare groups");
    let keys: Vec<Option<&str>> = groups.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, vec![Some("beta"), Some("alpha"), None]);
}

#[test]
fn a_flat_list_has_no_groups() {
    assert!(grouped_todos(&list(&["pending", "completed"])).is_none());
}

/// Blank and whitespace-only labels are not groups; treating them as one
/// would render an empty header.
#[test]
fn a_blank_group_label_is_not_a_group() {
    let todos = vec![crate::todo::TodoItem {
        group: Some("   ".to_string()),
        ..todo("pending")
    }];
    assert!(grouped_todos(&todos).is_none());
}

#[test]
fn active_work_sorts_ahead_of_everything_else() {
    let todos = list(&["cancelled", "completed", "pending", "in_progress"]);
    let refs: Vec<&crate::todo::TodoItem> = todos.iter().collect();
    let order: Vec<&str> = sort_todos_by_status(&refs, &no_completed())
        .iter()
        .map(|todo| todo.status.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["in_progress", "pending", "completed", "cancelled"]
    );
}

/// Runnable work is what a reader can act on, so blocked items of the same
/// status wait behind it.
#[test]
fn blocked_items_sort_behind_runnable_ones() {
    let blocked = crate::todo::TodoItem {
        id: "blocked".to_string(),
        blocked_by: vec!["x".to_string()],
        ..todo("pending")
    };
    let free = crate::todo::TodoItem {
        id: "free".to_string(),
        ..todo("pending")
    };
    let refs = vec![&blocked, &free];
    let order: Vec<&str> = sort_todos_by_status(&refs, &no_completed())
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(order, vec!["free", "blocked"]);
}

/// A dependency on an already-completed item is history, not a live block.
/// The item sorts as runnable and renders with its status icon instead of the
/// `⊳`/`(blocked)` decoration.
#[test]
fn a_completed_prerequisite_no_longer_blocks_its_dependent() {
    let prereq = crate::todo::TodoItem {
        id: "a".to_string(),
        ..todo("completed")
    };
    let dependent = crate::todo::TodoItem {
        id: "b".to_string(),
        blocked_by: vec!["a".to_string()],
        ..todo("pending")
    };
    let free = crate::todo::TodoItem {
        id: "c".to_string(),
        ..todo("pending")
    };
    let completed = crate::todo::completed_todo_ids([&prereq, &dependent, &free]);
    assert!(!is_blocked(&dependent, &completed));
    let refs = vec![&dependent, &free];
    let order: Vec<&str> = sort_todos_by_status(&refs, &completed)
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(order, vec!["b", "c"], "ties keep list order once runnable");

    let mut lines = Vec::new();
    push_todo_item_line(
        &mut lines,
        &dependent,
        rect(60),
        RowOpts {
            priority_marker: false,
            indent: 0,
            flag_unscored: false,
        },
        &completed,
    );
    let text = line_text(&lines[0]);
    assert!(text.starts_with('○'), "{text}");
    assert!(!text.contains("blocked"), "{text}");
}

/// A dependency on a still-open item keeps the blocked decoration.
#[test]
fn an_open_prerequisite_still_blocks_its_dependent() {
    let prereq = crate::todo::TodoItem {
        id: "a".to_string(),
        ..todo("pending")
    };
    let dependent = crate::todo::TodoItem {
        id: "b".to_string(),
        blocked_by: vec!["a".to_string()],
        ..todo("pending")
    };
    let completed = crate::todo::completed_todo_ids([&prereq, &dependent]);
    assert!(is_blocked(&dependent, &completed));
}

/// The scheduler's vocabulary is wider than the renderer's. Anything that
/// is actually running must land on `in_progress`, or live plan activity
/// sorts below finished work and disappears behind "+N more".
#[test]
fn completed_plan_dependencies_do_not_keep_ready_work_blocked() {
    let items = vec![
        crate::plan::PlanItem {
            id: "a".into(),
            status: "completed".into(),
            content: "Prerequisite".into(),
            priority: "normal".into(),
            subsystem: None,
            file_scope: vec![],
            blocked_by: vec![],
            assigned_to: None,
        },
        crate::plan::PlanItem {
            id: "b".into(),
            status: "ready".into(),
            content: "Follow-up".into(),
            priority: "normal".into(),
            subsystem: None,
            file_scope: vec![],
            blocked_by: vec!["a".into()],
            assigned_to: None,
        },
    ];
    let todos = swarm_plan_todos(&items);
    assert!(todos[1].blocked_by.is_empty());
    let completed = crate::todo::completed_todo_ids(&todos);
    assert!(!is_blocked(&todos[1], &completed));
}

#[test]
fn running_plan_items_normalize_to_active_todos() {
    for status in ["running", "running_stale"] {
        assert_eq!(normalize_plan_status_for_todo(status), "in_progress");
    }
    assert_eq!(normalize_plan_status_for_todo("done"), "completed");
    for status in ["failed", "stopped", "crashed"] {
        assert_eq!(normalize_plan_status_for_todo(status), "cancelled");
    }
    for status in ["queued", "ready", "todo"] {
        assert_eq!(normalize_plan_status_for_todo(status), "pending");
    }
}

#[test]
fn plan_status_matching_ignores_case_and_whitespace() {
    assert_eq!(normalize_plan_status_for_todo(" Running "), "in_progress");
    assert_eq!(normalize_plan_status_for_todo("DONE"), "completed");
    assert_eq!(normalize_plan_status_for_todo(" BLOCKED "), "blocked");
    assert!(is_blocked(&todo("blocked"), &no_completed()));
    assert_eq!(normalize_plan_status_for_todo("whatever"), "whatever");
}

/// Every status the plan projection emits must be one the renderer scores,
/// otherwise plan items fall into the catch-all rank and sort unpredictably.
#[test]
fn normalized_plan_statuses_are_all_known_to_the_sorter() {
    for status in [
        "running",
        "running_stale",
        "done",
        "failed",
        "stopped",
        "crashed",
        "queued",
        "ready",
        "todo",
        "blocked",
    ] {
        let normalized = normalize_plan_status_for_todo(status);
        assert!(
            status_sort_rank(&normalized) < 4,
            "`{status}` normalizes to `{normalized}`, which the sorter does not rank"
        );
    }
}

#[test]
fn confidence_is_weighted_by_priority() {
    let high = crate::todo::TodoItem {
        priority: "high".to_string(),
        confidence: Some(90),
        ..todo("pending")
    };
    let low = crate::todo::TodoItem {
        priority: "low".to_string(),
        confidence: Some(30),
        ..todo("pending")
    };
    // (90*3 + 30*1) / 4 = 75, not the unweighted mean of 60.
    assert_eq!(aggregate_todo_confidence([&high, &low]), Some(75));
}

/// A cancelled item's confidence says nothing about the work that remains.
#[test]
fn cancelled_todos_do_not_drag_the_confidence_score() {
    let live = crate::todo::TodoItem {
        confidence: Some(80),
        ..todo("pending")
    };
    let dead = crate::todo::TodoItem {
        confidence: Some(0),
        ..todo("cancelled")
    };
    assert_eq!(aggregate_todo_confidence([&live, &dead]), Some(80));
}

#[test]
fn a_list_with_no_scores_has_no_aggregate() {
    assert_eq!(aggregate_todo_confidence(&list(&["pending"])), None);
    assert_eq!(aggregate_todo_confidence(&[]), None);
}

/// Completion confidence supersedes the planning-time estimate once the
/// item is done, but only for completed items.
#[test]
fn a_finished_todo_reports_the_confidence_it_finished_with() {
    let done = crate::todo::TodoItem {
        confidence: Some(40),
        completion_confidence: Some(95),
        ..todo("completed")
    };
    assert_eq!(todo_display_confidence(&done), Some(95));

    let open = crate::todo::TodoItem {
        confidence: Some(40),
        completion_confidence: Some(95),
        ..todo("pending")
    };
    assert_eq!(todo_display_confidence(&open), Some(40));
}

/// Every suffix reserves width for truncation. If the reservation is short,
/// the row overflows the panel and ratatui clips the score.
#[test]
fn suffix_widths_match_what_gets_rendered() {
    let scored = crate::todo::TodoItem {
        confidence: Some(7),
        ..todo("pending")
    };
    for item in [&scored, &todo("pending")] {
        let mut spans = Vec::new();
        push_todo_confidence_suffix(&mut spans, item);
        assert_eq!(
            spans_width(&spans),
            todo_confidence_suffix_width(item) as usize
        );
    }
}

#[test]
fn goal_suffix_width_matches_what_gets_rendered() {
    let goal = crate::todo::TodoGoal {
        closed_feedback_loop: Some(100),
        ..crate::todo::TodoGoal::default()
    };
    let mut spans = Vec::new();
    push_goal_loop_suffix(&mut spans, &goal);
    assert_eq!(spans_width(&spans), goal_loop_suffix_width(&goal) as usize);

    let unscored = crate::todo::TodoGoal::default();
    let mut spans = Vec::new();
    push_goal_loop_suffix(&mut spans, &unscored);
    assert!(spans.is_empty());
    assert_eq!(goal_loop_suffix_width(&unscored), 0);
}

#[test]
fn aggregate_confidence_suffix_width_matches_what_gets_rendered() {
    let mut spans = Vec::new();
    push_aggregate_confidence_suffix(&mut spans, Some(42));
    assert_eq!(
        spans_width(&spans),
        aggregate_confidence_suffix_width(Some(42)) as usize
    );

    let mut spans = Vec::new();
    push_aggregate_confidence_suffix(&mut spans, None);
    assert!(spans.is_empty());
    assert_eq!(aggregate_confidence_suffix_width(None), 0);
}

/// A goal is matched by trimmed label, matching how the todo tool
/// normalizes groups; the flat list is the `None` goal.
#[test]
fn goals_match_their_group_after_trimming() {
    let goals = vec![
        crate::todo::TodoGoal {
            group: Some("  alpha  ".to_string()),
            closed_feedback_loop: Some(60),
            ..crate::todo::TodoGoal::default()
        },
        crate::todo::TodoGoal {
            group: None,
            closed_feedback_loop: Some(10),
            ..crate::todo::TodoGoal::default()
        },
    ];
    assert_eq!(
        goal_for_group(&goals, Some("alpha")).and_then(|g| g.closed_feedback_loop),
        Some(60)
    );
    assert_eq!(
        goal_for_group(&goals, None).and_then(|g| g.closed_feedback_loop),
        Some(10)
    );
    // An empty label is the ungrouped list, not a group named "".
    assert_eq!(
        goal_for_group(&goals, Some("   ")).and_then(|g| g.closed_feedback_loop),
        Some(10)
    );
    assert!(goal_for_group(&goals, Some("beta")).is_none());
}

/// Rows must fit the panel at every width. Optional parts are dropped
/// before the title is squeezed, so the only floor is the fixed prefix
/// (indent + icon).
#[test]
fn todo_rows_fit_the_panel_at_every_width() {
    let item = crate::todo::TodoItem {
        content: "a very long todo title that will certainly need truncating".to_string(),
        priority: "high".to_string(),
        confidence: Some(88),
        blocked_by: vec!["other".to_string()],
        ..todo("pending")
    };
    let opts = RowOpts {
        priority_marker: true,
        indent: 2,
        flag_unscored: true,
    };
    for width in 4..=80u16 {
        let mut lines = Vec::new();
        push_todo_item_line(&mut lines, &item, rect(width), opts, &no_completed());
        assert!(
            cols(&lines[0]) <= width as usize,
            "width {width}: row rendered {} columns",
            cols(&lines[0])
        );
    }
}

/// Decoration is shed before the title is squeezed.
#[test]
fn a_narrow_row_drops_decoration_before_the_title() {
    let item = crate::todo::TodoItem {
        content: "implement the thing".to_string(),
        priority: "high".to_string(),
        confidence: Some(88),
        blocked_by: vec!["other".to_string()],
        ..todo("pending")
    };
    let opts = RowOpts {
        priority_marker: true,
        indent: 0,
        flag_unscored: true,
    };
    let mut wide = Vec::new();
    push_todo_item_line(&mut wide, &item, rect(60), opts, &no_completed());
    let wide = line_text(&wide[0]);
    assert!(wide.contains("(blocked)") && wide.contains("88%") && wide.contains('‼'));

    let mut narrow = Vec::new();
    push_todo_item_line(&mut narrow, &item, rect(24), opts, &no_completed());
    let narrow = line_text(&narrow[0]);
    assert!(!narrow.contains("(blocked)"), "{narrow}");
    assert!(narrow.contains("implement"), "title survives: {narrow}");
}

/// A blocked item that has been cancelled is cancelled, not blocked.
#[test]
fn a_cancelled_item_is_not_shown_as_blocked() {
    let item = crate::todo::TodoItem {
        blocked_by: vec!["other".to_string()],
        ..todo("cancelled")
    };
    let mut lines = Vec::new();
    push_todo_item_line(
        &mut lines,
        &item,
        rect(60),
        RowOpts {
            priority_marker: false,
            indent: 0,
            flag_unscored: false,
        },
        &no_completed(),
    );
    let text = line_text(&lines[0]);
    assert!(text.starts_with('✗'), "{text}");
    assert!(!text.contains("blocked"), "{text}");
}

/// `?%` on every row of a list nobody has scored is noise; once some rows
/// carry a score the unscored ones are worth flagging.
#[test]
fn unknown_confidence_is_only_flagged_when_peers_have_scores() {
    let item = todo("pending");
    let render = |flag: bool| {
        let mut lines = Vec::new();
        push_todo_item_line(
            &mut lines,
            &item,
            rect(60),
            RowOpts {
                priority_marker: false,
                indent: 0,
                flag_unscored: flag,
            },
            &no_completed(),
        );
        line_text(&lines[0])
    };
    assert!(!render(false).contains("?%"));
    assert!(render(true).contains("?%"));
}

#[test]
fn the_widget_label_distinguishes_a_shared_plan_from_a_private_list() {
    let mut data = data(&["pending"]);
    assert_eq!(todos_widget_label(&data), "Todos");
    data.todos_are_swarm_plan = true;
    assert_eq!(todos_widget_label(&data), "Plan");
}

/// The compact row is the only surface that shows all four states at once,
/// so it is where a miscount is most visible.
#[test]
fn the_compact_summary_reconciles_with_the_total() {
    let lines = render_todos_compact(&data(&["completed", "in_progress", "pending"]), rect(80));
    let text = line_text(&lines.unwrap());
    assert!(text.contains("3 total"), "{text}");
    assert!(text.contains("1 active"), "{text}");
    assert!(text.contains("1 open"), "{text}");
    assert!(text.contains("1 done"), "{text}");
    assert!(!text.contains("cancelled"), "nothing was cancelled: {text}");
}

#[test]
fn the_compact_summary_reports_cancelled_work_when_there_is_any() {
    let lines = render_todos_compact(&data(&["completed", "cancelled"]), rect(80));
    let text = line_text(&lines.unwrap());
    assert!(text.contains("1 cancelled"), "{text}");
}

/// The summary degrades to fit instead of running off a narrow rail.
#[test]
fn the_compact_summary_fits_narrow_rails() {
    let data = data(&["completed", "in_progress", "pending", "cancelled"]);
    for width in 12..=60u16 {
        let line = render_todos_compact(&data, rect(width)).unwrap();
        assert!(
            cols(&line) <= width as usize,
            "width {width}: summary rendered {} columns: {}",
            cols(&line),
            line_text(&line)
        );
    }
}

#[test]
fn an_empty_list_renders_nothing_at_all() {
    let empty = data(&[]);
    assert!(render_todos_compact(&empty, rect(80)).is_none());
    assert!(render_todos_widget(&empty, rect(80)).is_empty());
    assert!(render_todos_expanded(&empty, rect(80)).is_empty());
}

/// The header fraction is the same one `count_todos` reports, and it stays
/// within its own denominator.
#[test]
fn the_header_counter_never_exceeds_its_denominator() {
    for statuses in [
        vec!["completed", "cancelled"],
        vec!["in_progress"],
        vec!["completed", "completed", "pending"],
        vec!["cancelled", "cancelled"],
    ] {
        let counts = count_todos(&list(&statuses));
        assert!(
            counts.completed <= counts.actionable(),
            "{statuses:?} reported {}/{}",
            counts.completed,
            counts.actionable()
        );
    }
}

/// Group headers use the same denominator as the widget header.
#[test]
fn a_group_header_counter_excludes_cancelled_work() {
    let todos = grouped(&[("alpha", "completed"), ("alpha", "cancelled")]);
    let refs: Vec<&crate::todo::TodoItem> = todos.iter().collect();
    let mut lines = Vec::new();
    push_group_header(&mut lines, "alpha", &refs, None, rect(60));
    assert!(
        line_text(&lines[0]).contains("1/1"),
        "{}",
        line_text(&lines[0])
    );
}

/// The header must fit the panel once there is room for its fixed part,
/// with every optional piece in play.
#[test]
fn the_header_fits_its_width() {
    let mut data = data(&[
        "completed",
        "in_progress",
        "pending",
        "pending",
        "cancelled",
        "pending",
        "pending",
        "pending",
        "pending",
        "pending",
        "pending",
        "pending",
        "pending",
    ]);
    data.todos[0].confidence = Some(85);
    let goal = crate::todo::TodoGoal {
        closed_feedback_loop: Some(70),
        ..crate::todo::TodoGoal::default()
    };
    let counts = count_todos(&data.todos);
    for width in 12..=90u16 {
        let line = Line::from(todos_header_spans(&data, counts, width, 16, Some(&goal)));
        assert!(
            cols(&line) <= width as usize,
            "width {width}: header rendered {} columns: {}",
            cols(&line),
            line_text(&line)
        );
    }
}

#[test]
fn the_progress_bar_is_honest_about_progress() {
    let text = |p: f64, w: usize| -> String {
        progress_bar_spans(p, w)
            .iter()
            .map(|s| s.content.as_ref())
            .collect()
    };
    assert_eq!(text(0.0, 4), "░░░░");
    assert_eq!(text(1.0, 4), "████");
    assert_eq!(text(0.5, 4), "██░░");
    assert!(
        text(0.999, 10).contains('░')
            || text(0.999, 10).chars().any(|c| PARTIAL_BLOCKS.contains(&c))
    );
    assert!(
        text(0.001, 10).starts_with('▏'),
        "a sliver of progress is visible"
    );
    assert_eq!(text(f64::NAN, 4), "░░░░");
    assert_eq!(text(0.5, 0), "");
}

#[test]
fn the_progress_bar_fills_exactly_its_width() {
    for width in 1..=40usize {
        for step in 0..=20 {
            let spans = progress_bar_spans(step as f64 / 20.0, width);
            let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(text.chars().count(), width, "width {width} step {step}");
        }
    }
}

/// Every rendering path must respect the panel height it is given,
/// including the progress bar and the "+N more" footer.
#[test]
fn the_widget_stays_within_its_panel_height() {
    let grouped_data = InfoWidgetData {
        todos: grouped(&[
            ("alpha", "pending"),
            ("alpha", "in_progress"),
            ("beta", "completed"),
            ("beta", "pending"),
            ("gamma", "pending"),
        ]),
        ..InfoWidgetData::default()
    };
    let flat_data = data(&["pending"; 12]);
    for data in [&grouped_data, &flat_data] {
        for height in 2..=14u16 {
            let lines = render_todos_widget(data, Rect::new(0, 0, 60, height));
            assert!(
                lines.len() <= height as usize,
                "height {height}: rendered {} lines",
                lines.len()
            );
        }
    }
}

/// An overflowing list reports what it hid, and the footer is the last row.
#[test]
fn an_overflowing_list_ends_with_a_footer_that_fits() {
    let lines = render_todos_widget(&data(&["pending"; 12]), Rect::new(0, 0, 60, 9));
    assert!(lines.len() <= 9);
    let last = line_text(lines.last().expect("rendered something"));
    assert!(last.contains("more"), "{last}");
}

#[test]
fn the_expanded_form_stays_within_the_line_budget() {
    for data in [data(&["pending"; 30]), data(&["pending"; 3])] {
        let lines = render_todos_expanded(&data, rect(60));
        assert!(
            lines.len() <= MAX_TODO_LINES,
            "rendered {} lines against a budget of {MAX_TODO_LINES}",
            lines.len()
        );
    }
}

#[test]
fn tiny_grouped_panels_respect_height_and_show_current_work() {
    let mut panel = data(&["completed", "in_progress"]);
    panel.todos[0].group = Some("First".into());
    panel.todos[1].group = Some("Second".into());
    panel.todos[1].content = "Current task".into();
    for height in 0..=4 {
        let area = Rect::new(0, 0, 36, height);
        for lines in [
            render_todos_widget(&panel, area),
            render_todos_expanded(&panel, area),
        ] {
            assert!(lines.len() <= usize::from(height));
            if height >= 2 {
                assert!(
                    lines
                        .iter()
                        .any(|line| line_text(line).contains("Current task"))
                );
            }
        }
    }
}
