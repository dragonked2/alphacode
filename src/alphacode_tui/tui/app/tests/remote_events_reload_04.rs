

fn openai_oauth_route(model: &str) -> crate::provider::ModelRoute {
    crate::provider::ModelRoute {
        model: model.to_string(),
        provider: "OpenAI".to_string(),
        api_method: "openai-oauth".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    }
}

fn claude_oauth_route(model: &str) -> crate::provider::ModelRoute {
    crate::provider::ModelRoute {
        model: model.to_string(),
        provider: "Anthropic".to_string(),
        api_method: "claude-oauth".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
    }
}

/// Run `f` with the shared env lock held and `ALPHACODE_MODEL`/`ALPHACODE_PROVIDER`
/// neutralized. Remote header tests assert on startup-phase labels, which are
/// only shown when no model hint is known; a sibling test that persisted a
/// config `default_model` (shared test home) or exported `ALPHACODE_MODEL` would
/// otherwise leak a concrete model into the header.
fn with_neutral_remote_model_hints<T>(f: impl FnOnce() -> T) -> T {
    let _guard = crate::storage::lock_test_env();
    let prev_model = std::env::var_os("ALPHACODE_MODEL");
    let prev_provider = std::env::var_os("ALPHACODE_PROVIDER");
    // "unknown" is sanitized to no-hint and, unlike removing the var, also
    // suppresses the config default_model fallback.
    crate::alphacode_core::env::set_var("ALPHACODE_MODEL", "unknown");
    crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");

    let result = f();

    if let Some(prev_model) = prev_model {
        crate::alphacode_core::env::set_var("ALPHACODE_MODEL", prev_model);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_MODEL");
    }
    if let Some(prev_provider) = prev_provider {
        crate::alphacode_core::env::set_var("ALPHACODE_PROVIDER", prev_provider);
    } else {
        crate::alphacode_core::env::remove_var("ALPHACODE_PROVIDER");
    }
    result
}

// ====================================================================

/// Mirror the part of the remote tick loop that reveals paced stream text and
/// replays a deferred `Done` (see `remote.rs`), so tests can settle a turn
/// without spinning the real event loop.
fn drain_paced_stream_and_replay_deferred_done(
    app: &mut crate::alphacode_tui::tui::app::App,
    remote: &mut crate::alphacode_tui::tui::backend::RemoteConnection,
) {
    for _ in 0..2000 {
        // The pacer reveals against wall-clock time, so a tight loop would spin
        // without ever releasing a frame.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let backlog_was_empty = app.stream_buffer.is_empty();
        let ops = app.stream_buffer.flush_smooth_frame();
        app.apply_stream_ops(ops);
        if backlog_was_empty
            && app.stream_buffer.is_empty()
            && let Some(id) = app.deferred_stream_done_id.take()
        {
            app.handle_server_event(crate::protocol::ServerEvent::Done { id }, remote);
            return;
        }
        if app.stream_buffer.is_empty() && app.deferred_stream_done_id.is_none() {
            return;
        }
    }
    panic!("paced stream backlog never drained");
}

#[path = "remote_events_reload_04/session_lifecycle.rs"]
mod remote_events_reload_04_session_lifecycle;

#[path = "remote_events_reload_04/model_selection.rs"]
mod remote_events_reload_04_model_selection;

#[path = "remote_events_reload_04/rendering_and_navigation.rs"]
mod remote_events_reload_04_rendering_and_navigation;

#[path = "remote_events_reload_04/onboarding_and_auth.rs"]
mod remote_events_reload_04_onboarding_and_auth;

#[path = "remote_events_reload_04/input_and_commands.rs"]
mod remote_events_reload_04_input_and_commands;
