use super::*;
use crate::config::InfoWidgetPosition;
use ratatui::{Terminal, backend::TestBackend};

fn session_data() -> InfoWidgetData {
    InfoWidgetData {
        model: Some("graphrouter".to_string()),
        context_limit: Some(256_000),
        observed_context_tokens: Some(90_000),
        ..Default::default()
    }
}

#[test]
fn pinned_column_needs_pinned_mode_and_room_for_the_chat() {
    let enough = PINNED_MIN_COLUMN_WIDTH + PINNED_MIN_CHAT_WIDTH;
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, 120, 0),
        Some(PINNED_COLUMN_WIDTH)
    );
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, enough, 0),
        Some(PINNED_MIN_COLUMN_WIDTH)
    );
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, enough - 1, 0),
        None
    );
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Flow, 300, 0),
        None
    );
}

#[test]
fn pinned_column_reserves_room_for_the_chat_scrollbar() {
    let minimum_width = PINNED_MIN_COLUMN_WIDTH + PINNED_MIN_CHAT_WIDTH;
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, minimum_width, 1),
        None
    );

    let width = minimum_width + 1;
    let column = pinned_column_width_for(InfoWidgetPosition::Pinned, width, 1)
        .expect("pinned column fits with the scrollbar");
    assert_eq!(column, PINNED_MIN_COLUMN_WIDTH);
    assert_eq!(
        width - 1 - column,
        PINNED_MIN_CHAT_WIDTH,
        "chat must retain its minimum width after reserving the scrollbar"
    );
}

#[test]
fn pinned_column_grows_on_wide_terminals_instead_of_truncating() {
    // Growth starts only once the chat keeps PINNED_WIDE_CHAT_WIDTH columns,
    // and stops at the wide ceiling; standard widths are unchanged.
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, 121, 0),
        Some(PINNED_COLUMN_WIDTH + 1)
    );
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, 144, 0),
        Some(PINNED_COLUMN_MAX_WIDTH)
    );
    assert_eq!(
        pinned_column_width_for(InfoWidgetPosition::Pinned, 300, 0),
        Some(PINNED_COLUMN_MAX_WIDTH)
    );
}

#[test]
fn pinned_todos_budget_includes_the_progress_bar_row() {
    let mut data = session_data();
    for name in [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf",
    ] {
        data.todos.push(TodoItem {
            content: format!("{name} task"),
            status: "pending".into(),
            ..Default::default()
        });
    }
    let column = Rect::new(0, 0, PINNED_COLUMN_WIDTH, 30);
    let placements = stack_pinned(column, &data, &Default::default());
    let first = placements.first().expect("overview placed");
    let mut terminal = Terminal::new(TestBackend::new(column.width, column.height)).unwrap();
    terminal
        .draw(|frame| render_single_widget(frame, first, &data))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text: String = (0..column.height)
        .flat_map(|y| (0..column.width).map(move |x| (x, y)))
        .map(|(x, y)| buffer[(x, y)].symbol())
        .collect();
    // The bar row is budgeted, so all five promised item rows survive
    // instead of the fifth being displaced by the progress bar.
    assert!(text.contains("Echo task"), "{text}");
    assert!(text.contains("+2 more"), "{text}");
}

#[test]
fn wide_pinned_panel_shows_the_whole_todo_title() {
    let mut data = session_data();
    data.todos.push(TodoItem {
        content: "Map attack surface for Sophos firewall rules".into(),
        status: "pending".into(),
        ..Default::default()
    });
    let column = Rect::new(0, 0, PINNED_COLUMN_MAX_WIDTH, 20);
    let placements = stack_pinned(column, &data, &Default::default());
    let first = placements.first().expect("overview placed");
    let mut terminal = Terminal::new(TestBackend::new(column.width, column.height)).unwrap();
    terminal
        .draw(|frame| render_single_widget(frame, first, &data))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let text: String = (0..column.height)
        .flat_map(|y| (0..column.width).map(move |x| (x, y)))
        .map(|(x, y)| buffer[(x, y)].symbol())
        .collect();
    assert!(text.contains("Sophos firewall rules"), "{text}");
}

#[test]
fn pinned_widgets_stack_from_the_top_of_the_column() {
    let column = Rect::new(80, 2, PINNED_COLUMN_WIDTH, 30);
    let placements = stack_pinned(column, &session_data(), &Default::default());

    let first = placements.first().expect("overview placed");
    assert_eq!(first.kind, WidgetKind::Overview);
    assert_eq!(first.rect.x, column.x + 1, "one-cell gutter on the left");
    assert_eq!(first.rect.width, column.width - 1);
    assert_eq!(first.rect.y, column.y);
    assert!(
        placements.iter().all(|p| !is_overview_mergeable(p.kind)),
        "Overview absorbs mergeable widgets: {placements:?}"
    );
    for pair in placements.windows(2) {
        assert!(
            pair[1].rect.y > pair[0].rect.bottom(),
            "gap between widgets"
        );
    }
    assert!(
        placements
            .iter()
            .all(|p| p.rect.bottom() <= column.bottom())
    );
}

#[test]
fn pinned_column_too_short_places_nothing() {
    let column = Rect::new(0, 0, PINNED_COLUMN_WIDTH, 2);
    assert!(stack_pinned(column, &session_data(), &Default::default()).is_empty());
}

#[test]
fn pinned_session_survives_missing_telemetry_and_a_short_viewport() {
    let data = InfoWidgetData::default();
    let column = Rect::new(0, 0, PINNED_MIN_COLUMN_WIDTH, 3);
    let placements = stack_pinned(column, &data, &Default::default());
    let placement = placements.first().expect("fixed Session placement");
    assert_eq!(placement.kind, WidgetKind::Overview);
    let mut terminal = Terminal::new(TestBackend::new(column.width, column.height)).unwrap();
    terminal
        .draw(|frame| render_single_widget(frame, placement, &data))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let title: String = (0..column.width).map(|x| buffer[(x, 0)].symbol()).collect();
    assert!(title.contains("Session"), "{title}");
    let content: String = (0..column.width).map(|x| buffer[(x, 1)].symbol()).collect();
    assert!(content.contains("Waiting"), "{content}");
}

#[test]
fn close_button_sits_inside_the_top_right_corner() {
    let widget = Rect::new(10, 5, 40, 8);
    // One margin cell between the `]` and the corner at column 49.
    assert_eq!(close_button_rect(widget), Some(Rect::new(45, 5, 3, 1)));
    assert_eq!(close_button_rect(Rect::new(0, 0, 7, 8)), None);
    assert_eq!(close_button_rect(Rect::new(0, 0, 40, 2)), None);

    let targets = [Rect::new(45, 5, 3, 1)];
    assert!(point_hits(&targets, 45, 5));
    assert!(point_hits(&targets, 47, 5));
    assert!(!point_hits(&targets, 44, 5));
    assert!(!point_hits(&targets, 48, 5));
    assert!(!point_hits(&targets, 45, 6));
}

#[test]
fn rendered_widget_draws_the_close_button_where_it_is_hit_tested() {
    let mut data = session_data();
    data.session_version = Some("v1.2.3-dev".into());
    let placements = stack_pinned(
        Rect::new(0, 0, PINNED_COLUMN_WIDTH, 20),
        &data,
        &Default::default(),
    );
    let first = placements.first().expect("overview placed").rect;
    let button = close_button_rect(first).expect("wide enough for [x]");

    let mut terminal = Terminal::new(TestBackend::new(PINNED_COLUMN_WIDTH, 20)).unwrap();
    terminal
        .draw(|frame| {
            for placement in &placements {
                render_single_widget(frame, placement, &data);
            }
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let title: String = (first.x..button.x)
        .map(|x| buffer[(x, first.y)].symbol())
        .collect();
    assert!(title.contains("Session · v1.2.3-dev"), "{title}");
    let drawn: String = (button.x..button.right())
        .map(|x| buffer[(x, button.y)].symbol().to_string())
        .collect();
    assert_eq!(drawn, CLOSE_BUTTON);
    // One margin cell separates the `]` from the corner glyph: the cell
    // after the button is a blank, and the corner itself is intact.
    assert_eq!(buffer[(button.right(), button.y)].symbol(), " ");
    assert_eq!(
        buffer[(first.right() - 1, first.y)].symbol(),
        "\u{256e}",
        "corner must survive next to the close button"
    );
}

#[test]
fn narrow_session_widget_preserves_the_version_in_its_title() {
    let mut data = session_data();
    data.session_version = Some("v1.2.3-dev".into());
    let placement = WidgetPlacement {
        kind: WidgetKind::Overview,
        rect: Rect::new(0, 0, 20, 8),
        side: Side::Right,
    };
    let mut terminal = Terminal::new(TestBackend::new(20, 8)).unwrap();
    terminal
        .draw(|frame| render_single_widget(frame, &placement, &data))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let title: String = (0..20).map(|x| buffer[(x, 0)].symbol()).collect();
    assert!(title.contains("v1.2.3-dev"), "{title}");
    assert!(title.contains(CLOSE_BUTTON), "{title}");
}

#[test]
fn session_widget_draws_named_tabs_on_the_footer_at_pinned_width() {
    let mut data = session_data();
    data.todos_are_swarm_plan = true;
    data.todos.push(TodoItem {
        content: "Prepare release".into(),
        status: "pending".into(),
        ..Default::default()
    });
    data.memory_info = Some(MemoryInfo {
        total_count: 3,
        ..Default::default()
    });
    let placement = stack_pinned(
        Rect::new(0, 0, PINNED_COLUMN_WIDTH, 6),
        &data,
        &Default::default(),
    )
    .into_iter()
    .next()
    .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(PINNED_COLUMN_WIDTH, 6)).unwrap();
    terminal
        .draw(|frame| render_single_widget(frame, &placement, &data))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let bottom = placement.rect.bottom() - 1;
    let row: String = (placement.rect.x..placement.rect.right())
        .map(|x| buffer[(x, bottom)].symbol())
        .collect();
    for label in ["Summary", "Plan", "Memory", "Alt+PgUp/Dn"] {
        assert!(row.contains(label), "{row}");
    }
}

#[test]
fn overview_shows_absolute_usage_for_an_unknown_context_window() {
    let mut data = session_data();
    data.context_limit = Some(crate::provider::DEFAULT_CONTEXT_LIMIT);
    let line = render_overview_telemetry(&data, 80).expect("context telemetry");
    let text: String = line
        .spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect();
    assert!(text.contains("Context 90k tokens"), "{text}");
    assert!(!text.contains("2000"), "{text}");
}

#[test]
fn short_session_summary_keeps_reported_context_visible_during_snapshot_refresh() {
    let mut data = session_data();
    data.context_info_stale = true;
    data.session_title = Some("A long title that cannot fit above the live context".into());
    let lines = render_sections(&data, Rect::new(0, 0, 23, 2));
    let context = &lines[1];
    assert_eq!(context.spans[0].content, "Context 90k/256k");

    data.observed_context_tokens = None;
    let lines = render_sections(&data, Rect::new(0, 0, 23, 2));
    assert_eq!(lines[1].spans[0].content, "Context updating");

    data.context_info_stale = false;
    data.context_info = Some(ContextInfo {
        total_chars: 1200,
        ..Default::default()
    });
    let lines = render_sections(&data, Rect::new(0, 0, 23, 2));
    assert!(lines[1].spans[0].content.starts_with("Context ≈"));
}

/// The pinned panel is a stack: a widget whose data blinks out must not let
/// everything below it shift up and back down. That shift is the
/// disappear/reappear users report, because the whole panel is redrawn one row
/// higher for a frame.
/// A diagram belongs to one message, so its data appearing and disappearing as
/// the transcript scrolls is exactly the churn the pinned stack must absorb.
fn data_with_diagram() -> InfoWidgetData {
    InfoWidgetData {
        diagrams: vec![crate::alphacode_tui_mermaid::DiagramInfo {
            hash: 7,
            width: 120,
            height: 60,
            label: Some("flow".to_string()),
        }],
        ..Default::default()
    }
}

#[test]
fn a_pinned_widget_keeps_its_slot_when_its_data_blinks_out() {
    reset_widget_state_for_tests();
    // Tall enough that both the Session card and the stacked diagram fit.
    let column = ratatui::layout::Rect::new(80, 0, PINNED_COLUMN_WIDTH, 40);

    let first = calculate_pinned_placements(column, &data_with_diagram());
    let before = first
        .iter()
        .find(|p| p.kind == WidgetKind::Diagrams)
        .expect("diagram widget placed")
        .rect;

    // One frame with the diagram data absent (the transcript scrolled past it).
    let blink = calculate_pinned_placements(column, &InfoWidgetData::default());
    assert!(
        blink.iter().all(|p| p.kind != WidgetKind::Diagrams),
        "nothing should paint while the data is gone: {blink:?}"
    );
    // The always-present Session card is unaffected by a data gap.
    assert!(
        blink.iter().any(|p| p.kind == WidgetKind::Overview),
        "the Session card must keep rendering: {blink:?}"
    );

    // The widget must return to the same row, not a re-stacked one.
    let again = calculate_pinned_placements(column, &data_with_diagram());
    let after = again
        .iter()
        .find(|p| p.kind == WidgetKind::Diagrams)
        .expect("diagram widget returns")
        .rect;
    assert_eq!(
        after.y, before.y,
        "returning widget must reclaim its row instead of shifting the stack"
    );
    reset_widget_state_for_tests();
}

/// The reservation is bounded: a widget that never comes back releases its rows
/// so the panel is not permanently padded with dead slots.
#[test]
fn a_pinned_widget_that_never_returns_releases_its_rows() {
    reset_widget_state_for_tests();
    let column = ratatui::layout::Rect::new(80, 0, PINNED_COLUMN_WIDTH, 40);
    let _ = calculate_pinned_placements(column, &data_with_diagram());
    for _ in 0..=(crate::tui::info_widget_layout::MAX_HIDDEN_FRAMES + 1) {
        let _ = calculate_pinned_placements(column, &InfoWidgetData::default());
    }
    let guard = get_or_init_state();
    let state = guard.as_ref().expect("widget state");
    assert!(
        state.pinned_hidden.is_empty(),
        "expired reservations must be dropped, kept {:?}",
        state.pinned_hidden
    );
    drop(guard);
    reset_widget_state_for_tests();
}

#[test]
fn narrow_session_summary_prefers_active_work_and_excludes_cancelled_tasks() {
    let mut data = session_data();
    for (title, status) in [
        ("Old", "cancelled"),
        ("Done", "completed"),
        ("Current", "in_progress"),
    ] {
        data.todos.push(TodoItem {
            content: title.into(),
            status: status.into(),
            ..Default::default()
        });
    }
    let summary = compact_session_lines(&data, Rect::new(0, 0, 28, 1));
    let line = &summary[0];
    let details = compact_session_lines(&data, Rect::new(0, 0, 28, 3));
    assert_eq!(details.len(), 3);
    assert_eq!(details[0].to_string(), "Session 1/2");
    assert!(details[1].to_string().contains("Current"));
    assert_eq!(line.to_string(), "Session 1/2 · Current");
    assert!(line.width() <= 28);
}
