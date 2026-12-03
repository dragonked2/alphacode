//! Session lifecycle regression scenarios.
use super::*;

#[test]
fn answering_no_on_continue_prompt_finishes_into_the_new_session_screen() {
    // `suggestion_prompts()` is deliberately empty (a canned prompt list went
    // stale faster than the product), so the suggestions phase immediately
    // resolves into the "start a new session" screen. The "No" path must still
    // never open the session picker.
    struct AllowNoAuthGuard(Option<String>);
    impl Drop for AllowNoAuthGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", value),
                None => crate::alphacode_core::env::remove_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH"),
            }
            crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        }
    }
    with_temp_alphacode_home(|| {
        // Construct the guard inside the temp-home closure so the env
        // mutation below happens under `lock_test_env()` and cannot race with
        // parallel tests probing auth status.
        let _guard = AllowNoAuthGuard(std::env::var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH").ok());
        crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "0");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        let mut app = onboarding_test_app();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::Codex,
                yes_highlighted: true,
                shown_at: std::time::Instant::now(),
            };
        }
        app.onboarding_answer_continue(false);
        // No suggestion list, so the flow completes and the user lands on the
        // idle composer with a ready notice.
        assert_eq!(
            app.onboarding_phase(),
            None,
            "an empty suggestion set must finish onboarding"
        );
        assert_eq!(
            app.status_notice(),
            Some("You're all set, type anything to start".to_string())
        );
        // No session picker overlay opened on the "No" path.
        assert!(app.session_picker_overlay.is_none());
    });
}

#[test]
fn startup_check_skips_when_session_already_has_activity() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = false;
        // Simulate a resumed session with a real user message.
        app.push_display_message(DisplayMessage::user("what does this repo do?".to_string()));

        app.maybe_begin_onboarding_flow_on_startup();

        // Settled, non-empty state: guard is committed and no flow starts.
        assert!(app.onboarding_startup_checked);
        assert!(app.onboarding_flow.is_none());
    });
}

#[test]
fn startup_check_ignores_synthetic_scaffolding_messages() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = false;
        // Fresh sessions still carry a synthetic system-reminder (role=user) and
        // assorted system scaffolding. These must not count as real activity.
        app.push_display_message(DisplayMessage::user(
            "<system-reminder>\n# Session Context\nDate: 2026-05-30".to_string(),
        ));
        app.push_display_message(DisplayMessage::system("Switched to model: x".to_string()));

        app.maybe_begin_onboarding_flow_on_startup();

        // Scaffolding must not be mistaken for real activity, and first-run
        // onboarding is intentionally *not* auto-started: the TUI opens a
        // normal new-session screen. The one-shot guard still commits so later
        // ticks stay a no-op.
        assert!(
            !app.display_messages.is_empty(),
            "precondition: scaffolding messages present"
        );
        assert!(app.onboarding_startup_checked);
        assert!(
            !app.onboarding_flow_active(),
            "startup must not auto-start the suppressed first-run flow"
        );
    });
}

#[test]
fn startup_check_skips_when_input_is_present() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = false;
        app.input = "restored draft".to_string();

        app.maybe_begin_onboarding_flow_on_startup();

        assert!(app.onboarding_startup_checked);
        assert!(app.onboarding_flow.is_none());
    });
}

#[test]
fn startup_check_is_noop_once_committed() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = true;

        app.maybe_begin_onboarding_flow_on_startup();

        // Already committed: never touches the flow.
        assert!(app.onboarding_flow.is_none());
    });
}

#[test]
fn startup_check_skips_selfdev_canary_session() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = false;
        // Self-dev / canary sessions (e.g. the niri `alphacode self-dev` hotkey) take
        // a launch path that never bumps `launch_count`, so without this guard the
        // new-user heuristic would re-onboard on every spawn.
        app.session.is_canary = true;

        app.maybe_begin_onboarding_flow_on_startup();

        assert!(app.onboarding_startup_checked);
        assert!(
            app.onboarding_flow.is_none(),
            "self-dev/canary sessions must never auto-start onboarding"
        );
    });
}

#[test]
fn startup_check_skips_user_with_established_session_history() {
    with_temp_alphacode_home(|| {
        // A low/missing launch_count alone must NOT classify someone as a new
        // user when their alphacode home has a substantial native session history
        // (e.g. setup_hints.json was reset or lost). Seed >=10 native session
        // files in the temp home.
        let sessions_dir = crate::storage::alphacode_dir()
            .expect("alphacode dir")
            .join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");
        for i in 0..10 {
            std::fs::write(
                sessions_dir.join(format!("session_test_{i:02}.json")),
                "{}",
            )
            .expect("write session file");
        }

        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = false;

        app.maybe_begin_onboarding_flow_on_startup();

        assert!(app.onboarding_startup_checked);
        assert!(
            app.onboarding_flow.is_none(),
            "established users (many native sessions) must never re-onboard"
        );
    });
}

#[test]
fn startup_check_commits_its_guard_even_with_imported_transcripts() {
    with_temp_alphacode_home(|| {
        // Imported Codex/Claude transcripts exist on genuinely fresh installs
        // that chose to import history. First-run onboarding is suppressed, so
        // the startup check must simply commit its one-shot guard.
        let sessions_dir = crate::storage::alphacode_dir()
            .expect("alphacode dir")
            .join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");
        for i in 0..20 {
            std::fs::write(
                sessions_dir.join(format!("imported_codex_{i:02}.json")),
                "{}",
            )
            .expect("write imported file");
        }

        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.onboarding_startup_checked = false;

        app.maybe_begin_onboarding_flow_on_startup();

        assert!(app.onboarding_startup_checked);
        assert!(
            app.onboarding_flow.is_none(),
            "imported transcripts do not auto-start the suppressed flow"
        );
    });
}

#[test]
fn starting_recent_project_review_queues_remote_turn_without_stuck_sending() {
    let mut app = onboarding_test_app();
    app.is_remote = true;
    let repository = app
        .onboarding_recent_project_path()
        .expect("remote session should provide its working directory");
    let expected = App::onboarding_recent_project_review_prompt(&repository);

    app.onboarding_start_recent_project_review();

    assert!(!app.onboarding_flow_active());
    assert!(
        !app.pending_turn,
        "remote review must not set the local pending-turn flag"
    );
    assert!(
        !app.is_processing,
        "remote review must stay idle until the remote queue dispatches"
    );
    assert!(app.input.is_empty());
    assert_eq!(
        app.queued_messages,
        vec![expected]
    );
}
