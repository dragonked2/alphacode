//! Task coordination regression scenarios.
use super::*;

// ---------------------------------------------------------------------------
// wiring-audit.pinned-pane-verify: behavioral checks for the pinned diagram
// pane vs. the upsert-in-place plan-graph message. ACTIVE_DIAGRAMS is a
// process-global registry (mermaid_active.rs), so these tests serialize on
// the same lock the other diagram-mutating tests use
// (`scroll_render_test_lock`) plus this file's mermaid env lock.
// ---------------------------------------------------------------------------

/// Claims 1 + 2: replacing the trailing plan-graph message in place leaves
/// the previously rendered diagram registered in ACTIVE_DIAGRAMS (no
/// unregistration path), so the pinned pane count inflates and Ctrl+arrow
/// cycling walks stale plan versions. Refinement of claim 1: accumulation is
/// per distinct *mermaid content* hash, not per plan version number. A
/// version bump whose items (and therefore graph source) are unchanged does
/// NOT add an entry.
#[test]
fn test_upsert_in_place_plan_bump_accumulates_stale_active_diagrams() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();

    // v1: task running.
    app.handle_server_event(
        swarm_plan_event(1, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );
    let v1_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    // Render through the real swarm-message markdown path (synchronous
    // mermaid render outside the deferred draw context) so the diagram
    // registers exactly like a transcript render would.
    let lines =
        crate::alphacode_tui::tui::ui::render_swarm_message(&v1_msg, 80, crate::config::DiffDisplayMode::Inline);
    assert!(
        !rendered_lines_to_text(&lines).is_empty(),
        "swarm plan message should render"
    );
    assert_eq!(
        crate::alphacode_tui::tui::mermaid::active_diagram_count(),
        1,
        "first plan render registers one active diagram"
    );
    let v1_hash = crate::alphacode_tui::tui::mermaid::get_active_diagrams()[0].hash;

    // v2: same task flips to completed -> graph content changes -> the
    // trailing message is replaced IN PLACE (one transcript message)...
    let mut done = swarm_plan_graph_item("haiku-1", "write a haiku");
    done.status = "completed".to_string();
    app.handle_server_event(swarm_plan_event(2, vec![done.clone()]), &mut remote);
    assert_eq!(
        plan_graph_titles(&app),
        vec!["Plan graph · v2".to_string()],
        "upsert must keep a single transcript plan-graph message"
    );
    let v2_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    assert_ne!(
        v1_msg.content, v2_msg.content,
        "status flip changes graph source"
    );
    let _ =
        crate::alphacode_tui::tui::ui::render_swarm_message(&v2_msg, 80, crate::config::DiffDisplayMode::Inline);

    // ...but ACTIVE_DIAGRAMS now holds BOTH versions: nothing unregisters
    // the stale v1 diagram when its transcript message was overwritten.
    let diagrams = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(
        diagrams.len(),
        2,
        "claim 1 CONFIRMED: in-place plan bump leaks a stale ACTIVE_DIAGRAMS entry"
    );
    assert_ne!(
        diagrams[0].hash, v1_hash,
        "newest-first: index 0 is the v2 diagram"
    );
    assert_eq!(
        diagrams[1].hash, v1_hash,
        "the replaced v1 diagram is still registered (stale)"
    );

    // Ctrl+arrow cycling reaches the stale version and the counter reads 2.
    app.diagram_index = 0;
    app.cycle_diagram(1);
    assert_eq!(
        app.diagram_index, 1,
        "cycling lands on the stale v1 diagram"
    );
    assert_eq!(
        app.last_visible_diagram_hash,
        Some(v1_hash),
        "claim 2 CONFIRMED: the pane can show the outdated plan version"
    );
    let notice = crate::alphacode_tui::tui::TuiState::status_notice(&app);
    assert_eq!(
        notice.as_deref(),
        Some("Diagram 2/2"),
        "counter inflates to include the stale version"
    );

    // Refinement: a version bump with UNCHANGED items produces identical
    // mermaid source, so it does NOT add a third entry (dedup is by content
    // hash, `register_active_diagram` moves the entry to the fresh end).
    app.handle_server_event(swarm_plan_event(3, vec![done]), &mut remote);
    let v3_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    assert_eq!(
        v2_msg.content, v3_msg.content,
        "version-only bump keeps identical graph content"
    );
    let _ =
        crate::alphacode_tui::tui::ui::render_swarm_message(&v3_msg, 80, crate::config::DiffDisplayMode::Inline);
    assert_eq!(
        crate::alphacode_tui::tui::mermaid::active_diagram_count(),
        2,
        "claim 1 REFINED: accumulation is per distinct graph content, not per version"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Claim 4: the chat body prepare path renders EVERY display message at full
/// fidelity regardless of scroll position (`prepare_body` does not take the
/// scroll offset; viewport windowing only slices already-prepared lines in
/// `draw_messages`). So a plan-graph message scrolled far off-screen still
/// goes through the mermaid pipeline and registers in ACTIVE_DIAGRAMS.
/// (`render_markdown_lazy`'s visible-range skipping is not used by the chat
/// body path, and even that function renders mermaid blocks unconditionally.)
#[test]
fn test_offscreen_plan_graph_message_still_registers_active_diagram() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();

    // Plan graph message lands first...
    app.handle_server_event(
        swarm_plan_event(7, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );
    // ...then enough transcript follows to push it far above a 24-row
    // viewport (tail-follow keeps the view at the bottom).
    for i in 0..80 {
        app.push_display_message(DisplayMessage::system(format!("filler line {i}")));
    }

    // Full-frame draw through the real UI entry point (TestBackend). The
    // draw wraps rendering in the deferred mermaid context; an uncached
    // diagram is queued to the background worker, so poll for registration.
    let backend = ratatui::backend::TestBackend::new(80, 24);
    let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
        .expect("draw failed");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut registered = crate::alphacode_tui::tui::mermaid::active_diagram_count();
    while registered == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(25));
        // Redraw so a completed deferred render (epoch bump) re-runs the
        // message render and registers via the now-warm cache.
        terminal
            .draw(|f| crate::alphacode_tui::tui::ui::draw(f, &app))
            .expect("draw failed");
        registered = crate::alphacode_tui::tui::mermaid::active_diagram_count();
    }
    assert!(
        registered >= 1,
        "claim 4 RESOLVED: off-screen plan-graph messages DO register \
         (body prepare renders all messages; windowing only slices lines)"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

#[test]
fn test_swarm_plan_event_pushes_inline_plan_graph_message() {
    let mut app = create_plan_graph_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let item = crate::plan::PlanItem {
        content: "write a haiku".to_string(),
        status: "running".to_string(),
        priority: "high".to_string(),
        id: "haiku-1".to_string(),
        subsystem: None,
        file_scope: Vec::new(),
        blocked_by: Vec::new(),
        assigned_to: Some("worker-fox".to_string()),
    };

    app.handle_server_event(
        crate::protocol::ServerEvent::SwarmPlan {
            swarm_id: "test-swarm".to_string(),
            version: 3,
            items: vec![item.clone()],
            participants: vec!["session_a".to_string()],
            reason: None,
            summary: None,
        },
        &mut remote,
    );

    let graph_msg = app
        .display_messages()
        .iter()
        .find(|m| m.role == "swarm" && m.title.as_deref() == Some("Plan graph · v3"))
        .expect("SwarmPlan event should push an inline plan graph chat message");
    assert!(
        graph_msg.content.starts_with("```mermaid\nflowchart TD"),
        "plan graph message should carry a mermaid fence: {}",
        &graph_msg.content[..graph_msg.content.len().min(80)]
    );
    assert!(
        graph_msg.content.contains("t_haiku_1") && graph_msg.content.contains("write a haiku"),
        "graph should include the task node: {}",
        graph_msg.content
    );

    // A follow-up plan version updates the trailing graph message in place
    // instead of stacking a second diagram.
    let count_before = app.display_messages().len();
    let mut updated = item;
    updated.status = "completed".to_string();
    app.handle_server_event(
        crate::protocol::ServerEvent::SwarmPlan {
            swarm_id: "test-swarm".to_string(),
            version: 4,
            items: vec![updated],
            participants: vec!["session_a".to_string()],
            reason: None,
            summary: None,
        },
        &mut remote,
    );
    assert_eq!(
        app.display_messages().len(),
        count_before,
        "rapid plan updates must coalesce into the trailing plan graph message"
    );
    let graph_count = app
        .display_messages()
        .iter()
        .filter(|m| {
            m.role == "swarm"
                && m.title
                    .as_deref()
                    .is_some_and(|t| t.starts_with("Plan graph · "))
        })
        .count();
    assert_eq!(
        graph_count, 1,
        "only one trailing plan graph message expected"
    );
    let latest = app
        .display_messages()
        .iter()
        .find(|m| m.title.as_deref() == Some("Plan graph · v4"))
        .expect("trailing graph message should carry the new version");
    assert!(
        latest.content.contains(":::done"),
        "updated status should recolor the node"
    );
}

#[test]
fn test_plan_scope_notification_stays_off_the_transcript() {
    let mut app = create_plan_graph_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let count_before = app.display_messages().len();
    app.handle_server_event(
        crate::protocol::ServerEvent::Notification {
            from_session: "session_dove_123".to_string(),
            from_name: Some("dove".to_string()),
            notification_type: crate::protocol::NotificationType::Message {
                scope: Some("plan".to_string()),
                channel: None,
                tldr: None,
            },
            message: "Plan updated: task 'fix-debug-tests' assigned to session_blowfish_9."
                .to_string(),
        },
        &mut remote,
    );

    assert_eq!(
        app.display_messages().len(),
        count_before,
        "plan-scope churn must not add chat messages"
    );

    // Non-plan swarm notifications still land in the transcript.
    app.handle_server_event(
        crate::protocol::ServerEvent::Notification {
            from_session: "session_dove_123".to_string(),
            from_name: Some("dove".to_string()),
            notification_type: crate::protocol::NotificationType::Message {
                scope: Some("dm".to_string()),
                channel: None,
                tldr: None,
            },
            message: "DM from dove: hello".to_string(),
        },
        &mut remote,
    );
    assert_eq!(
        app.display_messages().len(),
        count_before + 1,
        "dm notifications keep their chat card"
    );
}

#[test]
fn test_non_plan_swarm_message_between_plan_versions_moves_plan_graph_to_bottom() {
    // A non-plan-scope swarm chat card (e.g. a DM) landing between two
    // SwarmPlan events must NOT stack a second diagram: the single plan-graph
    // message is moved to the bottom of the transcript instead.
    let mut app = create_plan_graph_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.handle_server_event(
        swarm_plan_event(3, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );
    assert_eq!(plan_graph_titles(&app), vec!["Plan graph · v3".to_string()]);

    // A DM notification lands as a normal swarm chat card between the two
    // plan versions.
    app.handle_server_event(
        crate::protocol::ServerEvent::Notification {
            from_session: "session_dove_123".to_string(),
            from_name: Some("dove".to_string()),
            notification_type: crate::protocol::NotificationType::Message {
                scope: Some("dm".to_string()),
                channel: None,
                tldr: None,
            },
            message: "DM from dove: hello".to_string(),
        },
        &mut remote,
    );

    let mut updated = swarm_plan_graph_item("haiku-1", "write a haiku");
    updated.status = "completed".to_string();
    app.handle_server_event(swarm_plan_event(4, vec![updated]), &mut remote);

    let titles = plan_graph_titles(&app);
    assert_eq!(
        titles,
        vec!["Plan graph · v4".to_string()],
        "a swarm DM between plan versions must not stack a second diagram: {titles:?}"
    );
    // The single diagram moved BELOW the DM card (bottom of the transcript).
    let last = app
        .display_messages()
        .last()
        .expect("transcript should not be empty");
    assert_eq!(
        last.title.as_deref(),
        Some("Plan graph · v4"),
        "the plan graph must follow the transcript bottom"
    );
}

#[test]
fn test_out_of_order_older_swarm_plan_version_is_dropped() {
    // A stale (older-version) SwarmPlan broadcast racing behind a newer one
    // must be ignored: neither the diagram nor the snapshot state regresses.
    let mut app = create_plan_graph_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let mut newer_item = swarm_plan_graph_item("haiku-1", "write a haiku");
    newer_item.status = "completed".to_string();
    app.handle_server_event(swarm_plan_event(5, vec![newer_item]), &mut remote);
    assert_eq!(plan_graph_titles(&app), vec!["Plan graph · v5".to_string()]);

    // A stale (older-version) broadcast arrives afterwards.
    app.handle_server_event(
        swarm_plan_event(4, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );

    let titles = plan_graph_titles(&app);
    assert_eq!(
        titles,
        vec!["Plan graph · v5".to_string()],
        "an older plan version must not overwrite the newer diagram: {titles:?}"
    );
    assert_eq!(
        app.swarm_plan_version,
        Some(5),
        "snapshot state must not regress to the older version"
    );

    // A recreated plan (version counter restarted) must still apply: low
    // versions are exempt from the regression guard.
    app.handle_server_event(
        swarm_plan_event(1, vec![swarm_plan_graph_item("fresh-1", "fresh plan")]),
        &mut remote,
    );
    assert_eq!(
        app.swarm_plan_version,
        Some(1),
        "a recreated plan starting over at v1 still applies"
    );
    assert_eq!(plan_graph_titles(&app), vec!["Plan graph · v1".to_string()]);
}

#[test]
fn test_swarm_plan_pushes_no_plan_graph_message_when_mermaid_disabled() {
    // Wiring-audit claim 4: with mermaid rendering disabled (opt-out, e.g.
    // ALPHACODE_ENABLE_MERMAID=0) the SwarmPlan handler pushes no inline
    // plan-graph message (raw mermaid source would be noise), while the plan
    // snapshot state is still applied. Uses the scoped thread-local override
    // instead of mutating the process env, which would race parallel tests.
    let mut app = create_plan_graph_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let count_before = app.display_messages().len();
    crate::alphacode_tui::tui::markdown::with_mermaid_rendering_override(Some(false), || {
        app.handle_server_event(
            swarm_plan_event(7, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
            &mut remote,
        );
    });

    assert_eq!(
        app.display_messages().len(),
        count_before,
        "disabled mermaid rendering must suppress the inline plan graph message"
    );
    assert!(plan_graph_titles(&app).is_empty());
    assert_eq!(
        app.swarm_plan_version,
        Some(7),
        "plan snapshot state still applies even when the diagram is suppressed"
    );
    assert!(!app.swarm_plan_items.is_empty());
}

/// Path 1: local `/clear` (commands.rs -> reset_current_session at
/// commands_review.rs). A full transcript discard: it now also clears the
/// process-global ACTIVE_DIAGRAMS registry, so neither the pinned pane nor
/// the Margin info widget can keep showing a diagram from the old
/// transcript. The swarm plan snapshot fields remain stale (separate pin).
#[test]
fn test_local_clear_command_clears_active_diagrams_but_keeps_swarm_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let _stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    assert!(commands::handle_session_command(&mut app, "/clear"));

    assert_full_discard_clears_diagrams_but_keeps_plan_state(
        &mut app,
        "local /clear (reset_current_session)",
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Path 2: local `/rewind N` (commands.rs ~2004) and `/rewind undo`
/// (commands.rs ~1933). Both rebuild the transcript via
/// `clear_display_messages` + re-render; neither unregisters the plan-graph
/// diagram nor resets the swarm plan snapshot. This survival is DELIBERATE
/// (see the comments at the /rewind handlers): retained/restored messages
/// are served from body-cache prefix reuse without re-rendering, so their
/// diagrams would never re-register if the registry were cleared.
#[test]
fn test_local_rewind_and_undo_leave_stale_active_diagram_and_swarm_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    // `/rewind N` needs rewindable stored messages.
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

    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    // Truncating rewind (commands.rs ~2004).
    assert!(commands::handle_session_command(
        &mut app,
        "/rewind 1"
    ));
    assert_transcript_clear_leaks_diagram_and_plan_state(&mut app, stale_hash, "local /rewind N");

    // Rewind undo (commands.rs ~1933) restores the transcript from the
    // snapshot; the plan-graph display message was never stored, so it does
    // not come back, but the diagram and plan state stay stale.
    assert!(commands::handle_session_command(
        &mut app,
        "/rewind undo"
    ));
    assert_transcript_clear_leaks_diagram_and_plan_state(
        &mut app,
        stale_hash,
        "local /rewind undo",
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Path 5: Ctrl+L is now the shared view-only clear
/// (`clear_view_keep_context`): it wipes the display transcript AND the
/// orphaned diagram registry, but keeps queued messages and provider
/// context. The disconnected handler (remote.rs), the connected-remote
/// branch (key_handling.rs), and the local branch (input.rs) all route
/// through the same helper.
#[test]
fn test_disconnected_ctrl_l_clears_view_but_keeps_queue_and_swarm_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let _stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);
    app.queued_messages.push("queued".to_string());

    remote::handle_disconnected_key(&mut app, KeyCode::Char('l'), KeyModifiers::CONTROL)
        .expect("disconnected Ctrl+L should succeed");
    assert_eq!(
        app.queued_messages.len(),
        1,
        "view-only clear keeps queued messages (context is untouched)"
    );

    assert_full_discard_clears_diagrams_but_keeps_plan_state(&mut app, "disconnected Ctrl+L");

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Stale accumulation reproduces in Margin mode: an in-place plan-graph
/// version bump with changed content registers a second content hash and the
/// Margin info-widget list keeps BOTH versions (nothing unregisters the old
/// one). The margin widget itself renders `diagrams[0]`, so the panel shows
/// the fresh version, but the stale entry inflates the list exactly as in
/// the pinned pane (see test_upsert_in_place_plan_bump_accumulates_stale_active_diagrams).
#[test]
fn test_margin_mode_plan_bump_accumulates_stale_diagram_in_info_widget_list() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::margin();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Margin;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();

    // v1: task running. Render through the real swarm-message markdown path;
    // in Margin mode `mermaid_should_register_active()` is true (only None
    // opts out, alphacode-tui-markdown/src/lib.rs mermaid_should_register_active),
    // so the diagram registers like a transcript render would.
    app.handle_server_event(
        swarm_plan_event(1, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );
    let v1_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    let _ =
        crate::alphacode_tui::tui::ui::render_swarm_message(&v1_msg, 80, crate::config::DiffDisplayMode::Inline);
    let v1_list = crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams;
    assert_eq!(
        v1_list.len(),
        1,
        "Margin mode: first plan render lands in the info-widget diagram list"
    );
    let v1_hash = v1_list[0].hash;

    // v2: status flip changes the graph content; the transcript message is
    // replaced in place, but the registry gains a second entry.
    let mut done = swarm_plan_graph_item("haiku-1", "write a haiku");
    done.status = "completed".to_string();
    app.handle_server_event(swarm_plan_event(2, vec![done.clone()]), &mut remote);
    assert_eq!(
        plan_graph_titles(&app),
        vec!["Plan graph · v2".to_string()],
        "upsert keeps a single transcript plan-graph message"
    );
    let v2_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    assert_ne!(
        v1_msg.content, v2_msg.content,
        "status flip changes graph source"
    );
    let _ =
        crate::alphacode_tui::tui::ui::render_swarm_message(&v2_msg, 80, crate::config::DiffDisplayMode::Inline);

    let diagrams = crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams;
    assert_eq!(
        diagrams.len(),
        2,
        "STALE ACCUMULATION CONFIRMED in Margin mode: the info-widget list \
         holds both plan-graph versions after an in-place bump"
    );
    assert_ne!(
        diagrams[0].hash, v1_hash,
        "newest-first: index 0 is the fresh v2 diagram (the one the margin \
         widget renders, info_widget.rs render_diagrams_widget)"
    );
    assert_eq!(
        diagrams[1].hash, v1_hash,
        "the replaced v1 diagram is still listed (stale)"
    );

    // Refinement (same as pinned): a version-only bump with identical items
    // produces identical mermaid source and does NOT add a third entry.
    app.handle_server_event(swarm_plan_event(3, vec![done]), &mut remote);
    let v3_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    assert_eq!(
        v2_msg.content, v3_msg.content,
        "version-only bump keeps identical graph content"
    );
    let _ =
        crate::alphacode_tui::tui::ui::render_swarm_message(&v3_msg, 80, crate::config::DiffDisplayMode::Inline);
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams.len(),
        2,
        "accumulation is per distinct graph content, not per version number"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}
