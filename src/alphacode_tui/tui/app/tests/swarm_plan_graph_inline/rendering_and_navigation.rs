//! Rendering and navigation regression scenarios.
use super::*;

/// Claim 3: `get_active_diagrams` returns newest-first (insertion order
/// reversed), and `diagram_index` is positional, so a user parked at index
/// k > 0 is silently shifted to a different diagram whenever a new diagram
/// registers. Nothing re-anchors the selection by hash.
#[test]
fn test_new_registration_silently_shifts_parked_diagram_selection() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xA, 100, 80, None);
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xB, 100, 80, None);
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xC, 100, 80, None);

    // Newest-first: [C, B, A]. Park the user on B (index 1).
    let before = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(
        before.iter().map(|d| d.hash).collect::<Vec<_>>(),
        vec![0xC, 0xB, 0xA]
    );
    app.diagram_index = 1;
    app.sync_diagram_fit_context();
    assert_eq!(app.last_visible_diagram_hash, Some(0xB));

    // A new diagram registers (e.g. a plan bump): everything shifts by one.
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xD, 100, 80, None);
    let after = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(
        after.iter().map(|d| d.hash).collect::<Vec<_>>(),
        vec![0xD, 0xC, 0xB, 0xA]
    );
    assert_eq!(
        after[app.diagram_index].hash, 0xC,
        "claim 3 CONFIRMED: index 1 now points at C, not the parked B"
    );
    // normalize_diagram_state does not re-anchor by hash; it only clamps the
    // index, so the silent shift persists (the fit-context sync then resets
    // the viewport because the hash under the index changed).
    app.normalize_diagram_state();
    assert_eq!(
        app.diagram_index, 1,
        "index is kept, content under it changed"
    );
    assert_eq!(
        app.last_visible_diagram_hash,
        Some(0xC),
        "selection silently moved from B to C"
    );

    // Re-registering an EXISTING hash also reorders (moves it to front),
    // which shifts a parked selection the same way.
    app.diagram_index = 2; // parked on B in [D, C, B, A]
    app.sync_diagram_fit_context();
    assert_eq!(app.last_visible_diagram_hash, Some(0xB));
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xA, 100, 80, None);
    let reordered = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(
        reordered.iter().map(|d| d.hash).collect::<Vec<_>>(),
        vec![0xA, 0xD, 0xC, 0xB],
        "re-registration moves an existing hash to the fresh end"
    );
    assert_eq!(
        reordered[app.diagram_index].hash, 0xC,
        "parked index 2 shifted from B to C without any user action"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Margin-mode selection semantics: there is no per-diagram selection at all.
/// `diagram_available()` requires Pinned mode (navigation.rs:336-340), so
/// Ctrl+arrow cycling is unreachable; `normalize_diagram_state` force-resets
/// `diagram_index` to 0 in any non-Pinned mode (navigation.rs:342-349); and
/// the margin widget always renders `diagrams[0]` (info_widget.rs:1361). So
/// after the list changes, the "selection" is always the newest diagram:
/// a stale index can never be pointed at a stale entry in Margin mode.
#[test]
fn test_margin_mode_has_no_diagram_selection_and_always_shows_newest() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Margin;
    app.diagram_pane_enabled = true;

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xB1, 100, 80, None);
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xB2, 100, 80, None);
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xB3, 100, 80, None);

    // Cycling is unreachable: diagram_available() is Pinned-only, so the
    // Ctrl-key handler refuses the cycle keys even with diagrams present.
    assert!(
        !app.diagram_available(),
        "Margin mode reports no cyclable diagram pane"
    );
    app.diagram_focus = true; // even with focus somehow set
    assert!(
        !app.handle_diagram_ctrl_key(KeyCode::Left, app.diagram_available()),
        "Ctrl+Left does not cycle in Margin mode"
    );
    assert!(
        !app.handle_diagram_ctrl_key(KeyCode::Right, app.diagram_available()),
        "Ctrl+Right does not cycle in Margin mode"
    );

    // A parked/stale index from a previous Pinned session is force-reset by
    // normalize_diagram_state's non-Pinned branch, so it can never select a
    // stale entry after the list changes.
    app.diagram_index = 2;
    app.diagram_scroll_x = 5;
    app.diagram_scroll_y = 7;
    app.normalize_diagram_state();
    assert_eq!(
        app.diagram_index, 0,
        "non-Pinned normalize resets the index"
    );
    assert!(
        !app.diagram_focus,
        "non-Pinned normalize drops diagram focus"
    );
    assert_eq!(app.diagram_scroll_x, 0);
    assert_eq!(app.diagram_scroll_y, 0);
    assert_eq!(
        app.last_visible_diagram_hash, None,
        "no visible-diagram anchor is tracked in Margin mode"
    );

    // The widget input is newest-first, and the margin renderer draws only
    // element 0, so a new registration immediately becomes the shown diagram.
    let before = crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams;
    assert_eq!(before[0].hash, 0xB3, "newest diagram is the rendered one");
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xB4, 100, 80, None);
    let after = crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams;
    assert_eq!(
        after.iter().map(|d| d.hash).collect::<Vec<_>>(),
        vec![0xB4, 0xB3, 0xB2, 0xB1],
        "stale entries stay listed behind the newest one"
    );
    assert_eq!(
        after[0].hash, 0xB4,
        "the margin widget switches to the new diagram (index 0) with no \
         selection to go stale"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}
