use super::*;

#[test]
fn todo_items_remain_visible_across_session_pages_and_sizes() {
    let data = InfoWidgetData {
        model: Some("example".into()),
        todos: vec![crate::todo::TodoItem {
            id: "task".into(),
            content: "Write script".into(),
            status: "in_progress".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let tiny = Rect::new(0, 0, 32, 1);
    assert_eq!(
        render_sections(&data, tiny),
        vec![render_todos_compact(&data, tiny).unwrap()]
    );
    for size in [(40, 12), (26, 5)] {
        for page in [
            InfoPageKind::Summary,
            InfoPageKind::TodosExpanded,
            InfoPageKind::MemoryExpanded,
        ] {
            let lines = render_page(page, &data, Rect::new(0, 0, size.0, size.1));
            let text = lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .map(|span| span.content.as_ref())
                .collect::<String>();
            assert!(
                text.contains("Write script"),
                "{page:?} at {size:?}: {text}"
            );
        }
    }
}

#[test]
fn session_overview_shows_the_user_goal_instead_of_the_session_identity() {
    let data = InfoWidgetData {
        model: Some("example".into()),
        session_name: Some("session_fox_1705012345678".into()),
        goal: Some("Ship the billing refactor".into()),
        working_dir: Some("/home/dev/alphacode".into()),
        todos: vec![crate::todo::TodoItem {
            id: "one".into(),
            content: "test task".into(),
            status: "in_progress".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let lines = render_sections(&data, Rect::new(0, 0, 40, 5));
    let text: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    assert!(
        text.iter()
            .any(|line| line.contains("Goal") && line.contains("billing")),
        "goal line missing: {text:?}"
    );
    assert!(
        !text.iter().any(|line| line.contains("Queue")),
        "queue line must be gone: {text:?}"
    );
    assert!(
        !text.iter().any(|line| line.contains("session_fox")),
        "session identity must not render: {text:?}"
    );
}

#[test]
fn session_overview_prefers_the_live_session_title_over_the_goal() {
    let data = InfoWidgetData {
        model: Some("example".into()),
        session_name: Some("session_fox_1705012345678".into()),
        session_title: Some("Fix the login timeout".into()),
        goal: Some("Ship the billing refactor".into()),
        working_dir: Some("/home/dev/alphacode".into()),
        ..Default::default()
    };
    let lines = render_sections(&data, Rect::new(0, 0, 40, 5));
    let text: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    assert!(
        text.iter().any(|line| line == "Fix the login timeout"),
        "session title line missing: {text:?}"
    );
    assert!(
        !text.iter().any(|line| line.contains("billing refactor")),
        "the fallback goal should not replace the live title: {text:?}"
    );
    assert!(
        !text.iter().any(|line| line.contains("session_fox")),
        "opaque session id must remain hidden: {text:?}"
    );
}

#[test]
fn long_session_title_uses_at_most_two_rows() {
    let title = "Investigate transcript wrapping without hiding model output";
    let data = InfoWidgetData {
        model: Some("example".into()),
        session_title: Some(title.into()),
        ..Default::default()
    };
    let width = 22;
    let lines = render_sections(&data, Rect::new(0, 0, width, 12));
    let rendered = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ");

    assert!(rendered.starts_with("Investigate"), "{rendered:?}");
    assert!(rendered.ends_with('…'), "{rendered:?}");
    let identity_height = session_identity_height(&data, width as usize);
    assert_eq!(identity_height, 2);
    assert_eq!(
        compute_page_layout(&data, width as usize, 12).max_page_height,
        identity_height
    );
}

#[test]
fn session_overview_falls_back_to_working_dir_without_a_goal() {
    let data = InfoWidgetData {
        model: Some("example".into()),
        working_dir: Some("/home/dev/alphacode".into()),
        ..Default::default()
    };
    let lines = render_sections(&data, Rect::new(0, 0, 40, 3));
    let text: Vec<String> = lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    assert!(text.iter().any(|line| line.contains("/home/dev/alphacode")));
}
