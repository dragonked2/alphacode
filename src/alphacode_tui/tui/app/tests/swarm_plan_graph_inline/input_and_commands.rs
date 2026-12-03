//! Input and commands regression scenarios.
use super::*;

/// Claim 5: when the 129th distinct diagram registers, ACTIVE_DIAGRAMS_MAX
/// eviction drops the oldest entry. If the pane was showing that entry, the
/// index silently lands on a different diagram (no crash, no reset: the
/// count stays at the cap so `normalize_diagram_state` never clamps).
#[test]
fn test_active_diagrams_cap_eviction_swaps_currently_shown_diagram() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
    for i in 1..=128u64 {
        crate::alphacode_tui::tui::mermaid::register_active_diagram(i, 100, 80, None);
    }
    assert_eq!(crate::alphacode_tui::tui::mermaid::active_diagram_count(), 128);

    // Park on the OLDEST diagram (hash 1, last position in newest-first
    // order).
    app.diagram_index = 127;
    app.sync_diagram_fit_context();
    assert_eq!(app.last_visible_diagram_hash, Some(1));

    // The 129th diagram evicts hash 1 (the one being shown).
    crate::alphacode_tui::tui::mermaid::register_active_diagram(129, 100, 80, None);
    let diagrams = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(diagrams.len(), 128, "cap holds at ACTIVE_DIAGRAMS_MAX");
    assert!(
        !diagrams.iter().any(|d| d.hash == 1),
        "the shown diagram was evicted from the registry"
    );

    // Count stayed at the cap, so index 127 is still in range: no clamp, no
    // reset, the pane just shows a different diagram.
    app.normalize_diagram_state();
    assert_eq!(app.diagram_index, 127);
    assert_eq!(
        app.last_visible_diagram_hash,
        Some(2),
        "claim 5 CONFIRMED: eviction silently swaps the shown diagram (1 -> 2)"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Margin-mode counterpart of path 1, the exact user-visible bug the fix
/// targets: immediately after a local `/clear`, the Margin info widget
/// (which draws `get_active_diagrams()[0]`, info_widget.rs) must no longer
/// list a diagram from the discarded transcript.
#[test]
fn test_local_clear_command_empties_margin_info_widget_diagram_list() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::margin();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Margin;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::info_widget_data(&app)
            .diagrams
            .first()
            .map(|d| d.hash),
        Some(stale_hash),
        "seed: the margin widget lists the rendered plan graph"
    );

    assert!(commands::handle_session_command(&mut app, "/clear"));

    assert!(
        crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams.is_empty(),
        "FIX: after local /clear the Margin info widget lists no diagram \
         from the discarded transcript"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

// ---------------------------------------------------------------------------
// wiring-audit.margin-streaming-preview-verify.margin-stale-entries: Margin
// mode reads the SAME process-global ACTIVE_DIAGRAMS registry as the pinned
// pane, but through a different consumer: `info_widget_data` (tui_state.rs
// ~1456) copies `get_active_diagrams()` into `InfoWidgetData.diagrams` only
// when `self.diagram_mode == DiagramDisplayMode::Margin`, and the margin
// widget renders `data.diagrams[0]` only (info_widget.rs ~1361). The tests
// below pin (a) the mode gate, (b) that plan-graph version bumps accumulate
// the same stale entries in the Margin list as in the pinned pane, and
// (c) Margin-mode selection semantics: `diagram_index` is force-reset and
// keyboard cycling is unreachable, so the widget always shows the newest
// diagram regardless of any previously parked selection.
// ---------------------------------------------------------------------------

/// Mode gate: `info_widget_data().diagrams` is populated from the global
/// registry ONLY in Margin mode (tui_state.rs:1456-1460); Pinned mode (which
/// uses the dedicated pane) gets an empty list.
#[test]
fn test_info_widget_diagram_list_populated_only_in_margin_mode() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xA1, 100, 80, None);
    crate::alphacode_tui::tui::mermaid::register_active_diagram(0xA2, 120, 90, None);

    app.diagram_mode = crate::config::DiagramDisplayMode::Margin;
    let margin_data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert_eq!(
        margin_data
            .diagrams
            .iter()
            .map(|d| d.hash)
            .collect::<Vec<_>>(),
        vec![0xA2, 0xA1],
        "Margin mode copies the registry (newest-first) into the info widget"
    );

    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    let pinned_data = crate::alphacode_tui::tui::TuiState::info_widget_data(&app);
    assert!(
        pinned_data.diagrams.is_empty(),
        "Pinned mode must NOT feed the margin info widget (dedicated pane instead)"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Local `/clear` -> reset_current_session (commands_review.rs) now clears
/// the streaming render state, including the preview slot.
#[test]
fn test_local_clear_command_clears_streaming_preview_diagram() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();
    let hash: u64 = 0x0005_17EA_11ED_0001;
    seed_streaming_preview(&mut app, hash);

    assert!(commands::handle_session_command(&mut app, "/clear"));

    assert_streaming_preview_cleared(hash, "local /clear");
    assert!(
        app.streaming.streaming_text.is_empty(),
        "local /clear: in-flight streaming text is dropped with the transcript"
    );
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Local `/rewind N` and `/rewind undo` (commands.rs) rebuild the transcript;
/// both must drop the streaming preview slot.
#[test]
fn test_local_rewind_and_undo_clear_streaming_preview_diagram() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();

    app.session.replace_messages(Vec::new());
    for idx in 1..=2 {
        let text = format!("msg-{idx}");
        app.add_provider_message(Message::user(&text));
        app.session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text,
                cache_control: None,
            }],
        );
    }

    let hash: u64 = 0x0005_17EA_11ED_0002;
    seed_streaming_preview(&mut app, hash);
    assert!(commands::handle_session_command(
        &mut app,
        "/rewind 1"
    ));
    assert_streaming_preview_cleared(hash, "local /rewind N");

    seed_streaming_preview(&mut app, hash);
    assert!(commands::handle_session_command(
        &mut app,
        "/rewind undo"
    ));
    assert_streaming_preview_cleared(hash, "local /rewind undo");
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// `commit_pending_streaming_assistant_message` early-returns when the live
/// buffer is empty (tool-only boundary). The buffer can become empty *after*
/// a preview was rendered only via `replace_streaming_text` (remote
/// TextReplace, server_events.rs:644, and debug snapshot restore,
/// debug.rs:539), which does not touch the preview slot. The commit boundary
/// is the mirror point: an empty buffer means any surviving preview is stale,
/// so the early return must clear the slot instead of leaking it
/// (input.rs commit_pending_streaming_assistant_message).
#[test]
fn test_commit_with_emptied_stream_buffer_clears_streaming_preview_diagram() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();
    let hash: u64 = 0x0005_17EA_11ED_0004;
    seed_streaming_preview(&mut app, hash);

    // Simulate a TextReplace-style rewrite that drops the fenced block the
    // preview was rendered from, leaving the buffer empty while the preview
    // slot is still occupied.
    app.replace_streaming_text(String::new());
    assert_eq!(
        crate::alphacode_tui::tui::mermaid::get_active_diagrams()
            .first()
            .map(|d| d.hash),
        Some(hash),
        "precondition: replace_streaming_text alone leaves the preview live"
    );

    let committed = app.commit_pending_streaming_assistant_message();

    assert!(!committed, "empty buffer commits nothing");
    assert_streaming_preview_cleared(hash, "commit with emptied stream buffer");
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}
