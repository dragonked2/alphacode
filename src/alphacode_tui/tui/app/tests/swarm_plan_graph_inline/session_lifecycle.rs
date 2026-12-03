//! Session lifecycle regression scenarios.
use super::*;

/// wiring-audit.session-switch-diagram-leak: a session-changing History event
/// clears display messages and the swarm plan snapshot (server_events.rs
/// ~1592, ~1636-1639) but never touches the process-global ACTIVE_DIAGRAMS
/// registry (mermaid_active.rs: `clear_active_diagrams` is only called from
/// debug/bench/test paths). A plan-graph diagram registered in the PREVIOUS
/// session therefore survives the switch: it still counts in the pinned pane
/// counter, is reachable via Ctrl+arrow cycling, and is listed by
/// `get_active_diagrams` (the Margin info widget source), even though its
/// transcript message is gone.
#[test]
fn test_session_change_history_leaks_previous_session_active_diagram() {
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

    // Session A: a plan-graph message lands and renders, registering its
    // diagram in the global registry (same path as the transcript render).
    app.remote_session_id = Some("session_old".to_string());
    app.handle_server_event(
        swarm_plan_event(1, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );
    let plan_msg = app
        .display_messages()
        .iter()
        .rev()
        .find(|m| m.role == "swarm")
        .expect("plan graph message")
        .clone();
    let _ =
        crate::alphacode_tui::tui::ui::render_swarm_message(&plan_msg, 80, crate::config::DiffDisplayMode::Inline);
    assert_eq!(
        crate::alphacode_tui::tui::mermaid::active_diagram_count(),
        1,
        "session A plan render registers one active diagram"
    );
    let stale_hash = crate::alphacode_tui::tui::mermaid::get_active_diagrams()[0].hash;

    // Switch to session B via a session-changing History event. The handler
    // clears the transcript and the swarm plan snapshot...
    app.handle_server_event(history_event_for_session("session_new"), &mut remote);
    assert!(
        plan_graph_titles(&app).is_empty(),
        "session switch removes the plan-graph transcript message"
    );
    assert!(
        app.swarm_plan_items.is_empty(),
        "session switch clears the swarm plan snapshot"
    );
    assert_eq!(app.swarm_plan_version, None);

    // ...but the diagram registry is NOT re-scoped: the previous session's
    // plan graph is still registered and returned to the info widget.
    let diagrams = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(
        diagrams.len(),
        1,
        "LEAK CONFIRMED: session-changing History leaves the previous \
         session's diagram in ACTIVE_DIAGRAMS"
    );
    assert_eq!(
        diagrams[0].hash, stale_hash,
        "the surviving entry is exactly the stale session-A plan graph"
    );

    // The pinned pane still targets it: the fit-context sync anchors on the
    // stale hash and cycling reports it in the counter, with no transcript
    // message backing it anymore.
    app.diagram_index = 0;
    app.sync_diagram_fit_context();
    assert_eq!(
        app.last_visible_diagram_hash,
        Some(stale_hash),
        "pinned pane shows the previous session's diagram after the switch"
    );
    app.cycle_diagram(1);
    let notice = crate::alphacode_tui::tui::TuiState::status_notice(&app);
    assert_eq!(
        notice.as_deref(),
        Some("Diagram 1/1"),
        "Ctrl+arrow cycling counts the stale cross-session diagram"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

#[test]
fn test_history_session_change_clears_swarm_plan_state_and_plan_graph_does_not_reappear() {
    // Wiring-audit claim 3: the History server event clears swarm_plan_items
    // (server_events.rs ~1637) on session change and the plan-graph chat
    // message does not reappear from the restored history.
    let mut app = create_plan_graph_app();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.remote_session_id = Some("session_same".to_string());
    app.handle_server_event(
        swarm_plan_event(3, vec![swarm_plan_graph_item("haiku-1", "write a haiku")]),
        &mut remote,
    );
    assert!(!app.swarm_plan_items.is_empty());
    assert_eq!(plan_graph_titles(&app).len(), 1);

    // Same-session history refresh does NOT clear the plan snapshot or the
    // inline diagram (the clearing block is scoped to session_changed).
    app.handle_server_event(history_event_for_session("session_same"), &mut remote);
    assert!(
        !app.swarm_plan_items.is_empty(),
        "same-session history refresh keeps swarm_plan_items"
    );
    assert_eq!(
        plan_graph_titles(&app).len(),
        1,
        "same-session history refresh keeps the inline plan graph message"
    );

    // Session-changing history clears the plan snapshot and the diagram does
    // not come back from the (empty) restored history.
    app.handle_server_event(history_event_for_session("session_other"), &mut remote);
    assert!(
        app.swarm_plan_items.is_empty(),
        "session-change history must clear swarm_plan_items"
    );
    assert_eq!(app.swarm_plan_version, None);
    assert_eq!(app.swarm_plan_swarm_id, None);
    assert!(
        plan_graph_titles(&app).is_empty(),
        "plan graph message must not reappear after history restore: {:?}",
        plan_graph_titles(&app)
    );
}

/// Path 3: local session recovery (`recover_session_without_tools`,
/// conversation_state.rs ~809). It rebuilds the session into a fresh one but
/// KEEPS every text block, so the registry deliberately survives (the
/// retained messages' diagrams stay backed); the plan state stays stale the
/// same way.
#[test]
fn test_recover_session_without_tools_leaves_stale_active_diagram_and_swarm_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    app.recover_session_without_tools();

    assert_transcript_clear_leaks_diagram_and_plan_state(
        &mut app,
        stale_hash,
        "local Ctrl+R recovery (recover_session_without_tools)",
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Path 4: remote `/clear` (remote/key_handling.rs). A full transcript
/// discard like path 1: the server session is cleared, so the registry is
/// re-scoped too. The swarm plan snapshot fields remain stale (unlike the
/// session-changing History event, which resets them).
#[test]
fn test_remote_clear_command_clears_active_diagrams_but_keeps_swarm_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    app.is_remote = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let _stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    app.input = "/clear".to_string();
    app.cursor_pos = app.input.len();
    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("remote /clear should succeed");
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::status_notice(&app).as_deref(),
        Some("Session cleared"),
        "remote /clear path executed"
    );

    assert_full_discard_clears_diagrams_but_keeps_plan_state(&mut app, "remote /clear");

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Margin-mode counterpart of the transcript-clear leak: after a session
/// switch removes the plan-graph transcript message, the Margin info widget
/// STILL lists (and therefore renders) the orphaned diagram, because nothing
/// re-scopes ACTIVE_DIAGRAMS (mermaid_active.rs) on session change.
#[test]
fn test_margin_mode_session_switch_keeps_orphaned_diagram_in_info_widget() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::margin();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Margin;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    app.remote_session_id = Some("session_old".to_string());
    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    app.handle_server_event(history_event_for_session("session_new"), &mut remote);
    assert!(
        plan_graph_titles(&app).is_empty(),
        "session switch removes the plan-graph transcript message"
    );

    let diagrams = crate::alphacode_tui::tui::TuiState::info_widget_data(&app).diagrams;
    assert_eq!(
        diagrams.len(),
        1,
        "LEAK CONFIRMED in Margin mode: the info widget still lists the \
         previous session's diagram"
    );
    assert_eq!(
        diagrams[0].hash, stale_hash,
        "the margin widget would render exactly the orphaned session-A plan graph"
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

// ---------------------------------------------------------------------------
// wiring-audit.compaction-rewind-clear-verify: transcript-REPLACEMENT paths
// that bypass `clear_display_messages` entirely.
//
//   A. `apply_compacted_history_window` (state_ui_messages.rs:404) assigns
//      `self.display_messages = messages` wholesale. The window is built from
//      server-side session storage, which never contains the client-only
//      "Plan graph · vN" message, so the coalesced diagram message is DROPPED
//      from the transcript while ACTIVE_DIAGRAMS and the swarm_plan_* snapshot
//      leak (the function touches neither).
//   B. Server-driven remote `/rewind N` / `/rewind undo`: `remote.rewind()`
//      (backend.rs:608) flips `has_loaded_history=false` and the server
//      responds with a fresh History payload for the SAME session id, so
//      `session_changed` (server_events.rs:1585) is FALSE and the plan-state
//      clearing block (server_events.rs:1637-1639) never runs. The transcript
//      is replaced via `replace_display_messages` (dropping the plan graph),
//      while ACTIVE_DIAGRAMS and swarm_plan_* leak.
//   C. Local (non-remote) session picker `/resume` current-terminal switch:
//      `handle_session_picker_current_terminal_selection`
//      (inline_interactive.rs:2128) only queues the target on
//      `workspace_client.queue_resume_session`; the queued resume is consumed
//      exclusively by remote::handle_tick (app/remote.rs:136). local::handle_tick
//      (app/local.rs:63-118) never takes it, so in local mode the switch is a
//      silent no-op: no transcript clear ever happens and the plan graph,
//      plan snapshot, and registered diagram all persist trivially.
// ---------------------------------------------------------------------------

/// Path A: a CompactedHistory window replaces the transcript wholesale
/// (`apply_compacted_history_window` bypasses `clear_display_messages`). The
/// server-built window cannot contain the client-only plan-graph message, so
/// the coalesced "Plan graph · vN" message is dropped, while the process-global
/// ACTIVE_DIAGRAMS entry and the swarm plan snapshot fields survive untouched.
#[test]
fn test_compacted_history_window_drops_plan_graph_but_leaks_diagram_and_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    // CompactedHistory is dropped for inactive sessions, so the app must be
    // attached to the same session the event names (server_events.rs ~1968).
    app.remote_session_id = Some("session_same".to_string());
    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    app.handle_server_event(
        crate::protocol::ServerEvent::CompactedHistory {
            id: 42,
            session_id: "session_same".to_string(),
            messages: vec![
                user_history_message("older prompt 1"),
                user_history_message("older prompt 2"),
            ],
            images: vec![],
            compacted_total: 2,
            compacted_visible: 2,
            compacted_remaining: 0,
            compacted_hidden_prompts: 0,
        },
        &mut remote,
    );

    // The window landed: transcript is exactly the server-built message list.
    assert_eq!(
        app.display_messages().len(),
        2,
        "compacted window replaces the transcript wholesale"
    );
    assert_eq!(
        crate::alphacode_tui::tui::TuiState::status_notice(&app).as_deref(),
        Some("Loaded all 2 compacted messages"),
        "apply_compacted_history_window ran"
    );
    // The coalesced plan-graph message did NOT survive the replacement: the
    // window comes from server session storage, which never holds the
    // client-side "Plan graph · vN" display message.
    assert_transcript_clear_leaks_diagram_and_plan_state(
        &mut app,
        stale_hash,
        "CompactedHistory window (apply_compacted_history_window)",
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Path B: server-driven remote `/rewind N` and `/rewind undo`. Both flip
/// `has_loaded_history=false` (backend.rs:608/622) and the server answers
/// with a History payload for the SAME session, so `session_changed` is false
/// and the swarm-plan clearing block (server_events.rs:1637-1639) is skipped.
/// The truncated payload replaces the transcript (dropping the plan graph),
/// while ACTIVE_DIAGRAMS and swarm_plan_* leak.
#[test]
fn test_remote_rewind_history_response_is_not_session_changed_and_leaks_plan_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    app.is_remote = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();
    remote.set_session_id("session_same".to_string());
    app.remote_session_id = Some("session_same".to_string());

    // `/rewind N` requires at least one rewindable (user/assistant) display
    // message.
    app.push_display_message(DisplayMessage::user("hello"));
    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    // --- /rewind 1 ---------------------------------------------------------
    app.input = "/rewind 1".to_string();
    app.cursor_pos = app.input.len();
    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("remote /rewind should succeed");
    assert!(
        !remote.has_loaded_history(),
        "remote.rewind() must re-open the history gate so the server's \
         truncated History payload can replace the display state"
    );

    // The server responds with a History payload for the SAME session id
    // carrying the truncated message list.
    app.handle_server_event(
        history_event_for_session_with_messages(
            "session_same",
            vec![user_history_message("hello")],
        ),
        &mut remote,
    );
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.content.starts_with("✓ Rewound to message 1")),
        "rewind notice confirms the rewind History path executed"
    );
    // session_changed was false, so the plan-clearing block was skipped.
    assert_transcript_clear_leaks_diagram_and_plan_state(
        &mut app,
        stale_hash,
        "remote /rewind N (same-session History response)",
    );

    // --- /rewind undo ------------------------------------------------------
    app.input = "/rewind undo".to_string();
    app.cursor_pos = app.input.len();
    rt.block_on(app.handle_remote_key(KeyCode::Enter, KeyModifiers::empty(), &mut remote))
        .expect("remote /rewind undo should succeed");
    assert!(
        !remote.has_loaded_history(),
        "remote.rewind_undo() also re-opens the history gate"
    );
    app.handle_server_event(
        history_event_for_session_with_messages(
            "session_same",
            vec![
                user_history_message("hello"),
                user_history_message("restored"),
            ],
        ),
        &mut remote,
    );
    assert!(
        app.display_messages()
            .iter()
            .any(|m| m.content.starts_with("✓ Undid rewind")),
        "undo notice confirms the rewind-undo History path executed"
    );
    assert_transcript_clear_leaks_diagram_and_plan_state(
        &mut app,
        stale_hash,
        "remote /rewind undo (same-session History response)",
    );

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Path C: local (non-remote) session picker current-terminal switch. Enter on
/// a session queues the target via `workspace_client.queue_resume_session`
/// (inline_interactive.rs:2128), but only remote::handle_tick (app/remote.rs:136)
/// ever consumes that queue; local::handle_tick (app/local.rs:63-118) does not.
/// So in local mode the "switch" never happens: no transcript clear, no
/// History event, and the plan graph message, swarm plan snapshot, and
/// registered diagram all persist. The stale state here is not a clear-path
/// leak but the queued switch silently never executing.
#[test]
fn test_local_session_picker_switch_is_never_consumed_and_keeps_plan_graph_state() {
    let _render_lock = scroll_render_test_lock();
    let _mode_guard = DiagramModeOverrideGuard::pinned();
    let mut app = create_plan_graph_app();
    app.diagram_mode = crate::config::DiagramDisplayMode::Pinned;
    app.diagram_pane_enabled = true;
    assert!(!app.is_remote, "this pins the local (non-remote) mode path");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();

    let stale_hash = seed_rendered_plan_graph(&mut app, &mut remote);

    // Open a picker with one target and select it in the current terminal.
    app.session_picker_mode = SessionPickerMode::Resume;
    app.session_picker_overlay = Some(RefCell::new(
        crate::alphacode_tui::tui::session_picker::SessionPicker::new(vec![
            crate::alphacode_tui::tui::session_picker::SessionInfo {
                id: "session_target_456".to_string(),
                parent_id: None,
                short_name: "target".to_string(),
                icon: "t".to_string(),
                title: "Target".to_string(),
                message_count: 1,
                user_message_count: 1,
                assistant_message_count: 0,
                created_at: chrono::Utc::now(),
                last_message_time: chrono::Utc::now(),
                last_active_at: None,
                working_dir: None,
                model: None,
                provider_key: None,
                is_canary: false,
                is_debug: false,
                saved: false,
                save_label: None,
                status: crate::session::SessionStatus::Closed,
                needs_catchup: false,
                estimated_tokens: 0,
                first_user_prompt: None,
                messages_preview: Vec::new(),
                search_index: "target".to_string(),
                server_name: None,
                server_icon: None,
                source: crate::alphacode_tui::tui::session_picker::SessionSource::Alphacode,
                resume_target: crate::alphacode_tui::tui::session_picker::ResumeTarget::AlphacodeSession {
                    session_id: "session_target_456".to_string(),
                },
                external_path: None,
            },
        ]),
    ));
    app.handle_session_picker_key(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::empty(),
    )
    .expect("session picker enter should succeed");
    assert!(
        app.session_picker_overlay.is_none(),
        "picker closes and reports 'Switching → …'"
    );

    // The local tick loop never consumes the queued resume (only
    // remote::handle_tick at app/remote.rs:136 does), so nothing switches.
    let _ = crate::alphacode_tui::tui::app::local::handle_tick(&mut app);
    let _ = crate::alphacode_tui::tui::app::local::handle_tick(&mut app);
    assert_eq!(
        app.workspace_client
            .take_pending_resume_session()
            .as_deref(),
        Some("session_target_456"),
        "CONFIRMED: local ticks leave the queued switch unconsumed \
         (session switching is remote-only)"
    );

    // Because no switch (and therefore no transcript clear or History event)
    // ever happens locally, the plan graph message, plan snapshot, and
    // registered diagram all remain in place.
    assert_eq!(
        plan_graph_titles(&app),
        vec!["Plan graph · v1".to_string()],
        "no transcript clear happened, the plan graph message persists"
    );
    assert!(!app.swarm_plan_items.is_empty());
    assert_eq!(app.swarm_plan_version, Some(1));
    let diagrams = crate::alphacode_tui::tui::mermaid::get_active_diagrams();
    assert_eq!(diagrams.len(), 1);
    assert_eq!(diagrams[0].hash, stale_hash);

    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

/// Ctrl+R recovery (recover_session_without_tools, conversation_state.rs) is
/// reachable mid-stream from the turn.rs key loops with a live preview and no
/// prior commit, so it must clear the preview slot itself.
#[test]
fn test_recover_session_without_tools_clears_streaming_preview_diagram() {
    let _render_lock = scroll_render_test_lock();
    let mut app = create_plan_graph_app();
    let hash: u64 = 0x0005_17EA_11ED_0003;
    seed_streaming_preview(&mut app, hash);

    app.recover_session_without_tools();

    assert_streaming_preview_cleared(hash, "local Ctrl+R recovery");
    assert!(
        app.streaming.streaming_text.is_empty(),
        "recovery: in-flight streaming text is dropped with the transcript"
    );
    let _diagram_lock = crate::alphacode_tui::tui::mermaid::active_diagram_test_lock();
    crate::alphacode_tui::tui::mermaid::clear_active_diagrams();
}

#[test]
fn fresh_remote_session_rejects_another_sessions_workspace_plan() {
    let mut app = create_test_app();
    app.is_remote = true;
    app.remote_session_id = Some("fresh-session".into());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let mut remote = crate::alphacode_tui::tui::backend::RemoteConnection::dummy();
    remote.mark_history_loaded();
    let event = |participant: &str| crate::protocol::ServerEvent::SwarmPlan {
        swarm_id: "shared-workspace".into(),
        version: 4,
        items: vec![swarm_plan_graph_item("old-task", "Old session work")],
        participants: vec![participant.into()],
        reason: Some("reconnect".into()),
        summary: None,
    };
    app.handle_server_event(event("old-session"), &mut remote);
    assert!(app.swarm_plan_items.is_empty());
    assert!(app.swarm_plan_version.is_none());
    app.handle_server_event(event("fresh-session"), &mut remote);
    assert_eq!(app.swarm_plan_items.len(), 1);
    assert_eq!(app.swarm_plan_version, Some(4));
}
