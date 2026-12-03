//! Input and commands regression scenarios.
use super::*;

#[test]
fn import_review_cursor_navigation_wraps() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    let mut review = ImportReview::new(vec![
        ExternalAuthReviewCandidate::fixture("Cursor", "Cursor"),
        ExternalAuthReviewCandidate::fixture("Gemini", "Gemini CLI"),
    ])
    .unwrap();
    review.enter_choose_mode();
    assert_eq!(review.position(), 1);
    assert!(!review.continue_focused);
    review.cursor_down();
    assert_eq!(review.position(), 2);
    assert!(!review.continue_focused);
    // Down past the last row lands on the navigable Continue pill.
    review.cursor_down();
    assert!(review.continue_focused);
    // Down again wraps from Continue to the first row.
    review.cursor_down();
    assert!(!review.continue_focused);
    assert_eq!(review.position(), 1);
    // Up from the first row lands on the Continue pill.
    review.cursor_up();
    assert!(review.continue_focused);
    // Up from Continue lands on the last row.
    review.cursor_up();
    assert!(!review.continue_focused);
    assert_eq!(review.position(), 2);
    // Toggling the current row flips just that row.
    assert!(review.current_checked());
    review.toggle_current();
    assert!(!review.current_checked());
    // Toggling while Continue is focused is a no-op (no row changes).
    review.cursor_down(); // back onto Continue
    assert!(review.continue_focused);
    let before = review.approved_indices();
    review.toggle_current();
    assert_eq!(review.approved_indices(), before);
}

#[test]
fn import_review_decision_timer_counts_down_and_times_out() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::{DECISION_TIMEOUT, ImportReview};

    let mut review =
        ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("Cursor", "Cursor")]).unwrap();
    // Fresh review: a full timeout's worth of seconds remain and it hasn't
    // timed out yet.
    assert!(review.seconds_remaining() <= DECISION_TIMEOUT.as_secs());
    assert!(!review.timed_out());
    // Force the clock past the timeout.
    review.shown_at = std::time::Instant::now() - (DECISION_TIMEOUT + std::time::Duration::from_secs(1));
    assert_eq!(review.seconds_remaining(), 0);
    assert!(review.timed_out());
}

#[test]
fn continue_prompt_key_y_consumes_and_advances() {
    with_temp_alphacode_home(|| {
        let mut app = onboarding_test_app();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::ContinuePrompt {
                cli: ExternalCli::ClaudeCode,
                yes_highlighted: true,
                shown_at: std::time::Instant::now(),
            };
        }
        // 'Y' is consumed by the onboarding handler.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('Y')));
        // It either opened the picker (StartChoice) or fell back depending on
        // whether transcripts exist in the temp home; either way it leaves
        // ContinuePrompt.
        assert!(!matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::ContinuePrompt { .. })
        ));
    });
}

#[test]
fn continue_prompt_key_ignored_when_not_in_phase() {
    let mut app = create_test_app();
    app.onboarding_flow = None;
    assert!(!app.handle_onboarding_continue_prompt_key(KeyCode::Char('y')));
}

#[test]
fn liveness_import_review_decline_all_then_enter_escapes() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::{ImportReview, OnboardingPhase};
    with_temp_alphacode_home(|| {
        // The import list is the richest interactive phase. Declining every login
        // ("n") then committing (Enter) must never spawn an async import (so it
        // can't hang) and must land on the recovery screen, from which a final
        // Enter opens the provider picker. Whole path is synchronous.
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let mut review = ImportReview::new(vec![
            ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
            ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
        ])
        .unwrap();
        // Start in choose mode: this liveness path declines each login row.
        review.enter_choose_mode();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('n')));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Down));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('n')));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        // No async import was spawned (declined all), so we are not stuck on the
        // progress screen; we are on the recovery screen.
        assert!(app.onboarding_import_in_progress.is_none());
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: None })
        ));
        // Final Enter opens the provider picker -> escapable.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(
            onboarding_state_is_escapable(&app),
            "recovery screen + Enter must open the provider picker"
        );
    });
}

#[test]
fn liveness_stuck_import_is_recovered_by_the_tick_watchdog() {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase;
    with_temp_alphacode_home(|| {
        // Simulate the dangerous state: the import was committed (progress screen
        // showing) but its `LoginCompleted` event never arrived. The flow sits in
        // Login{import:None} with `onboarding_import_in_progress` set. Without the
        // watchdog the user is stranded forever. We backdate the start time past
        // the watchdog window and assert a single tick recovers the flow into the
        // failure-aware recovery screen (which has a guaranteed keypress exit).
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        // Enter the "importing" wait, backdated so the watchdog fires immediately.
        app.onboarding_import_in_progress =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(120));
        app.onboarding_import_error = None;

        // Precondition: with the import flag set and no error yet, the screen
        // shows progress and offers no keypress exit.
        assert!(app.onboarding_import_in_progress.is_some());

        let changed = app.onboarding_tick();
        assert!(changed, "watchdog tick should change state");
        // Recovered: no longer "importing", and an error is set so the recovery
        // screen explains what happened.
        assert!(
            app.onboarding_import_in_progress.is_none(),
            "watchdog must clear the stuck import progress flag"
        );
        assert!(
            app.onboarding_import_error.is_some(),
            "watchdog recovery must surface a failure reason to the user"
        );
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: None })
        ));
        // And from there a single Enter still reaches the provider picker.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(onboarding_state_is_escapable(&app));
    });
}

#[test]
fn import_failure_reason_is_cleaned_and_capitalized() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::{ImportReview, OnboardingPhase};
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        // Must be in the Login phase for the failure handler to apply.
        let review =
            ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("Cursor", "Cursor")])
                .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }
        // A multi-line markdown failure message with marker noise and a
        // lowercase first word, mimicking the importer's render_markdown output.
        let raw = "**Logins imported**\n\nthe token has expired\n- \u{2715} Cursor (from Cursor): bad";
        app.onboarding_handle_login_failed(Some(raw.to_string()));
        let shown = app
            .onboarding_import_error
            .as_deref()
            .expect("failure reason should be recorded");
        // Markdown bold headers and the "Logins imported" line are stripped; the
        // first meaningful line is kept, marker trimmed, first letter uppercased.
        assert!(!shown.contains("**"), "markdown bold stripped: {shown}");
        assert!(!shown.contains('\u{2715}'), "marker glyph stripped: {shown}");
        assert!(
            shown.starts_with("The token has expired"),
            "first meaningful line kept + capitalized: {shown}"
        );
    });
}

#[test]
fn import_failure_h_key_prepares_agent_repair_brief() {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase;
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        // Simulate a failed import that recorded a reason.
        app.onboarding_import_error = Some("the saved credential was rejected".to_string());
        app.onboarding_import_failed_provider = Some("openai".to_string());
        let before = app.display_messages.len();

        // H on the failure screen prepares the agent repair brief.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('H')));

        // A brief was pushed into the transcript with the agent-runnable
        // commands and the failure reason, so it works even without a clipboard.
        assert!(app.display_messages.len() > before, "brief message pushed");
        let brief = app
            .display_messages
            .iter()
            .rev()
            .find(|m| m.content.contains("Agent repair brief"))
            .map(|m| m.content.clone())
            .expect("repair brief message");
        assert!(brief.contains("alphacode auth-test --provider openai --json"), "{brief}");
        assert!(brief.contains("--api-key-stdin"), "{brief}");
        assert!(brief.contains("the saved credential was rejected"), "{brief}");
        // The brief was also persisted to a stable path a helper agent can read.
        let brief_path = crate::alphacode_tui::tui::app::onboarding_repair::repair_brief_path()
            .expect("repair brief path");
        assert!(brief_path.exists(), "brief file should be written: {brief_path:?}");
        let on_disk = std::fs::read_to_string(&brief_path).expect("read brief file");
        assert!(on_disk.contains("alphacode auth-test --provider openai --json"), "{on_disk}");
        assert!(brief.contains(&brief_path.display().to_string()), "brief cites its own path");
        // Staying on the recovery screen, Enter still opens the provider picker.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(app.inline_interactive_state.is_some());
    });
}

#[test]
fn import_failure_h_key_is_inert_without_a_recorded_error() {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase;
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        // Recovery screen reached by declining all (no error reason recorded):
        // H must NOT be intercepted, so normal input handling can use it.
        app.onboarding_import_error = None;
        assert!(!app.handle_onboarding_continue_prompt_key(KeyCode::Char('H')));
    });
}

#[test]
fn import_summary_defaults_to_continue_and_enter_imports_all() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let review = ImportReview::new(vec![
            ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
            ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
        ])
        .unwrap();
        // The summary screen is the default and lands on Continue.
        assert!(!review.choosing);
        assert!(review.continue_focused);
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }
        // Enter on the preselected Continue commits the whole import: the list
        // clears. On a live runtime the async import is marked in-flight; the
        // test harness has no tokio runtime, so the graceful fallback lands on
        // the recovery screen instead (never a panic, never a stuck screen).
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: None })
        ));
        assert!(
            app.onboarding_import_in_progress.is_some() || app.onboarding_import_error.is_some(),
            "Continue must either start the import or fail it gracefully"
        );
    });
}

#[test]
fn import_summary_choose_pill_opens_checkbox_list() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let review = ImportReview::new(vec![
            ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
            ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
        ])
        .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }
        // Arrow to the "Import less" pill, then commit it.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Right));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        // Now in choose mode: the checkbox list with the cursor on row 1 and
        // nothing imported yet.
        match app.onboarding_phase() {
            Some(OnboardingPhase::Login {
                import: Some(review),
            }) => {
                assert!(review.choosing);
                assert!(!review.continue_focused);
                assert_eq!(review.cursor, 0);
                assert_eq!(review.checked_count(), 2);
            }
            other => panic!("expected choose-mode import review, got {other:?}"),
        }
        assert!(app.onboarding_import_in_progress.is_none());

        // The welcome snapshot reports choose mode so the renderer switches.
        match app.onboarding_welcome_kind() {
            crate::alphacode_tui::tui::OnboardingWelcomeKind::Login {
                import: Some(prompt),
                ..
            } => assert!(prompt.choosing),
            other => panic!("expected Login welcome with import prompt, got {other:?}"),
        }
    });
}

#[test]
fn recent_project_review_prompt_is_bounded_read_only_and_requires_approval() {
    let repository = std::path::Path::new("/home/example/projects/demo");
    let prompt = App::onboarding_recent_project_review_prompt(repository);

    assert_eq!(
        prompt,
        "Find the most critical architecture problems in the repository at \"/home/example/projects/demo\". Do not fix them yet, and ask me whether I want them fixed once you find them."
    );
}

#[test]
fn starting_recent_project_review_runs_as_a_visible_local_turn() {
    let mut app = onboarding_test_app();
    let _repo = with_git_repo_working_dir(&mut app);
    let repository = app
        .onboarding_recent_project_path()
        .expect("test session should start in a Git repository");
    let expected = App::onboarding_recent_project_review_prompt(&repository);

    app.onboarding_start_recent_project_review();

    assert!(!app.onboarding_flow_active());
    assert!(app.pending_turn, "local review should start a local turn");
    assert!(app.is_processing, "local review should enter Sending");
    assert!(app.queued_messages.is_empty());
    assert_eq!(
        app.session.messages.last().and_then(|message| {
            message.content.iter().find_map(|block| match block {
                crate::message::ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
        }),
        Some(expected.as_str())
    );
}

#[test]
fn recent_project_review_falls_back_cleanly_when_no_repo_is_known() {
    // Isolate credentials: with a real login available, `suggestion_prompts`
    // returns nothing and the fallback lands on `Done` instead of the
    // suggestions screen, so the phase assertion below is environment-dependent
    // without the temp-home isolation. The temp home only isolates
    // file-based credentials; provider API keys exported in the process
    // environment survive it, so clear those too and restore them afterwards.
    struct CredentialEnvGuard {
        saved: Vec<(&'static str, Option<String>)>,
    }

    impl CredentialEnvGuard {
        fn new() -> Self {
            const CREDENTIAL_KEYS: [&str; 8] = [
                "ANTHROPIC_API_KEY",
                "OPENAI_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "AGENTROUTER_API_KEY",
                "GEMINI_API_KEY",
                "AZURE_OPENAI_API_KEY",
                "OPENROUTER_API_KEY",
                "OPENAI_COMPAT_API_KEY",
            ];
            let saved = CREDENTIAL_KEYS
                .iter()
                .map(|key| (*key, std::env::var(key).ok()))
                .collect();
            for key in CREDENTIAL_KEYS {
                crate::alphacode_core::env::remove_var(key);
            }
            // The default OpenAI-compatible profile advertises
            // `requires_api_key: false`, which makes openrouter look
            // "Available" even with no credentials configured, which in turn
            // empties `suggestion_prompts()` and lands the fallback on `None`
            // instead of the suggestions screen. Pin the no-auth gate off so
            // this test stays deterministic regardless of ambient config.
            crate::alphacode_core::env::set_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH", "0");
            crate::alphacode_base::auth::AuthStatus::invalidate_cache();
            Self { saved }
        }
    }

    impl Drop for CredentialEnvGuard {
        fn drop(&mut self) {
            crate::alphacode_core::env::remove_var("ALPHACODE_OPENROUTER_ALLOW_NO_AUTH");
            for (key, value) in self.saved.drain(..) {
                match value {
                    Some(value) => crate::alphacode_core::env::set_var(key, value),
                    None => crate::alphacode_core::env::remove_var(key),
                }
            }
            crate::alphacode_base::auth::AuthStatus::invalidate_cache();
        }
    }

    with_temp_alphacode_home(|| {
        // Construct the guard inside the temp-home closure so the env
        // mutations below happen under `lock_test_env()` rather than racing
        // with parallel tests that may be probing auth status concurrently.
        let _credential_guard = CredentialEnvGuard::new();
        let mut app = onboarding_test_app();
        app.is_remote = true;
        app.session.working_dir = dirs::home_dir().map(|path| path.to_string_lossy().into_owned());

        app.onboarding_start_recent_project_review();

        assert!(!app.pending_turn);
        assert!(app.queued_messages.is_empty());
        // With no repo to review there is nothing to suggest, so the flow
        // completes rather than parking on a screen with no content.
        assert_eq!(
            app.onboarding_phase(),
            None,
            "the no-repo fallback finishes onboarding"
        );
        assert!(app.status_notice.as_ref().is_some_and(|(notice, _)| {
            notice.contains("No recent Git repository found")
        }));
    });
}

#[test]
fn telemetry_pill_opens_settings_page_and_commits_choice() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::{ImportReview, TelemetryLevel};

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let review =
            ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json")])
                .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }

        // Right twice: Continue -> Import less -> Telemetry settings.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Right));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Right));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));

        // The page opens defaulted to "Send everything".
        match app.onboarding_phase() {
            Some(OnboardingPhase::Login {
                import: Some(review),
            }) => assert_eq!(review.telemetry, Some(TelemetryLevel::Everything)),
            other => panic!("expected telemetry page open, got {other:?}"),
        }
        // The import countdown is paused while the page is open, so the screen
        // cannot commit the import out from under the user.
        assert!(!app.onboarding_flow.as_ref().unwrap().decision_timed_out());

        // Enter commits "Send everything": usage on, content sharing on.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(crate::telemetry::is_enabled());
        assert!(crate::telemetry::content_sharing_enabled());
        // We are back on the summary screen with the import still pending.
        match app.onboarding_phase() {
            Some(OnboardingPhase::Login {
                import: Some(review),
            }) => {
                assert!(review.telemetry.is_none());
                assert!(!review.choosing);
            }
            other => panic!("expected import summary, got {other:?}"),
        }
        assert!(app.onboarding_import_in_progress.is_none());
    });
}

#[test]
fn telemetry_page_send_nothing_disables_telemetry_and_esc_turns_telemetry_off() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let review =
            ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json")])
                .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }

        // t is the direct shortcut onto the telemetry page. Review-28: Esc
        // on a consent page means OFF — it commits "Send nothing" (usage and
        // content sharing both disabled) and returns to the summary with
        // onboarding still active, instead of silently keeping the default.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('t')));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Esc));
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: Some(_) })
        ));
        assert!(!crate::telemetry::is_enabled());
        assert!(!crate::telemetry::content_sharing_enabled());
        assert!(app.onboarding_telemetry_choice_made);

        // Reopen, walk down to "Send nothing", commit.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('t')));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Down));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Down));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(!crate::telemetry::is_enabled());
        assert!(!crate::telemetry::content_sharing_enabled());
    });
}

#[test]
fn start_choice_prefetches_recent_project_so_enter_does_not_block() {
    let mut app = onboarding_test_app();
    assert!(
        app.onboarding_recent_project_prefetch.is_none(),
        "no prefetch before the start choice is shown"
    );

    app.onboarding_open_start_choice();

    let slot = app
        .onboarding_recent_project_prefetch
        .clone()
        .expect("opening the start choice should warm the recent-project lookup");

    // Wait briefly for the background scan; the action must not depend on it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if slot.lock().expect("prefetch slot").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        slot.lock().expect("prefetch slot").is_some(),
        "prefetch should resolve in the background"
    );

    // Opening the choice twice must not spawn a second scan.
    app.onboarding_open_start_choice();
    assert!(
        std::sync::Arc::ptr_eq(
            &slot,
            app.onboarding_recent_project_prefetch
                .as_ref()
                .expect("prefetch retained")
        ),
        "the warm prefetch should be reused"
    );

    // The resolved path is still the repository the session runs in.
    assert_eq!(
        app.onboarding_recent_project_path(),
        crate::import::repo_ranking::resolve_git_root(std::path::Path::new(
            app.session
                .working_dir
                .as_deref()
                .expect("test session working dir")
        ))
    );
}
