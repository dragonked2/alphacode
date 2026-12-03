//! Onboarding and auth regression scenarios.
use super::*;

#[test]
fn onboarding_strongest_model_only_runs_without_explicit_defaults() {
    with_temp_alphacode_home(|| {
        let previous_explicit = std::env::var_os("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");
        crate::alphacode_core::env::remove_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");

        // `ProviderConfig::default` ships a default model and provider, and
        // `#[serde(default)]` restores them for any key the file omits, so
        // "no explicit defaults" has to be established explicitly. That this
        // has to be done at all is the bug: `save` drops a `None` field, so
        // the cleared default cannot survive a load, and the check under test
        // could only ever see the shipped default. It now reads the raw file
        // (`Config::has_explicit_provider_defaults`), where "absent" is still
        // distinct from "set".
        let mut baseline = crate::config::Config::load();
        baseline.provider.default_model = None;
        baseline.provider.default_provider = None;
        baseline.save().expect("clear default model/provider defaults");

        let mut app = onboarding_test_app();
        assert!(app.onboarding_should_prefer_strongest_model());

        let mut config = crate::config::Config::load();
        config.provider.default_model = Some("claude-fable-5".to_string());
        config.save().expect("save explicit model default");
        assert!(!app.onboarding_should_prefer_strongest_model());

        config.provider.default_model = None;
        config.provider.default_provider = Some("openai".to_string());
        config.save().expect("save explicit provider default");
        assert!(!app.onboarding_should_prefer_strongest_model());

        config.provider.default_provider = None;
        config.save().expect("clear explicit defaults");
        crate::alphacode_core::env::set_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT", "1");
        assert!(!app.onboarding_should_prefer_strongest_model());

        app.onboarding_auto_model_selection_active
            .store(true, std::sync::atomic::Ordering::Release);
        app.onboarding_finish();
        assert!(
            !app.onboarding_auto_model_selection_active
                .load(std::sync::atomic::Ordering::Acquire),
            "finishing onboarding must cancel a delayed catalog selection"
        );

        if let Some(value) = previous_explicit {
            crate::alphacode_core::env::set_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT", value);
        } else {
            crate::alphacode_core::env::remove_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");
        }
    });
}

#[test]
fn onboarding_begins_and_advances_past_model_select() {
    let mut app = create_test_app();
    app.onboarding_flow = None;
    app.begin_onboarding_flow();
    // `begin_onboarding_flow` immediately advances past the legacy ModelSelect
    // phase into the action-only start choice.
    assert!(matches!(
        app.onboarding_phase(),
        Some(OnboardingPhase::StartChoice { .. })
    ));
    // begin is idempotent: a second call does not reset the phase.
    app.begin_onboarding_flow();
    assert!(matches!(
        app.onboarding_phase(),
        Some(OnboardingPhase::StartChoice { .. })
    ));
}

#[test]
fn onboarding_can_begin_at_login_phase() {
    let mut app = create_test_app();
    app.onboarding_flow = None;
    app.begin_onboarding_flow_at_login();
    assert!(matches!(
        app.onboarding_phase(),
        Some(OnboardingPhase::Login { .. }) | Some(OnboardingPhase::LoginOpenAi { .. })
    ));
    // begin_at_login is idempotent: a second call does not reset the phase.
    if let Some(flow) = app.onboarding_flow.as_mut() {
        flow.phase = OnboardingPhase::Suggestions;
    }
    app.begin_onboarding_flow_at_login();
    assert!(matches!(
        app.onboarding_phase(),
        Some(OnboardingPhase::Suggestions)
    ));
}

#[test]
fn login_welcome_kind_shows_import_checkbox_list() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::OnboardingWelcomeKind;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    let mut app = create_test_app();
    app.onboarding_flow = None;
    app.begin_onboarding_flow_at_login();
    // Inject a multi-select import list as if external logins were detected at
    // startup.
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
    match app.onboarding_welcome_kind() {
        OnboardingWelcomeKind::Login { import: Some(prompt), .. } => {
            assert_eq!(prompt.rows.len(), 2);
            assert_eq!(prompt.rows[0].provider_summary, "OpenAI/Codex");
            assert_eq!(prompt.rows[0].source_name, "Codex auth.json");
            // Every login is pre-checked by default.
            assert!(prompt.rows.iter().all(|r| r.checked));
            assert_eq!(prompt.checked_count, 2);
            assert_eq!(prompt.cursor, 0);
        }
        other => panic!("expected Login welcome with import prompt, got {other:?}"),
    }
}

#[test]
fn import_review_collects_checked_logins() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    let mut review = ImportReview::new(vec![
        ExternalAuthReviewCandidate::fixture("OpenAI/Codex", "Codex auth.json"),
        ExternalAuthReviewCandidate::fixture("Claude", "Claude Code"),
        ExternalAuthReviewCandidate::fixture("Gemini", "Gemini CLI"),
    ])
    .unwrap();
    // The default is the summary screen with Continue preselected.
    assert!(!review.choosing);
    assert!(review.continue_focused);
    assert_eq!(review.total(), 3);
    // All pre-checked: the default action imports everything.
    assert_eq!(review.approved_indices(), vec![0, 1, 2]);
    assert_eq!(review.checked_count(), 3);

    // Switch to the checkbox list and uncheck the middle login (cursor on row 1).
    review.enter_choose_mode();
    assert!(review.choosing);
    assert_eq!(review.position(), 1);
    review.cursor_down();
    review.toggle_current();
    assert_eq!(review.approved_indices(), vec![0, 2]);
    assert_eq!(review.checked_count(), 2);
}

#[test]
fn login_phase_advances_to_model_select_without_telemetry_prompt() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        // Force the bare Login phase (the recovery/import path) so we exercise
        // onboarding_after_login directly regardless of host logins.
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { .. })
        ));
        // After login we no longer ask a telemetry-consent question; we advance
        // straight through model selection into the first-run start choice and
        // leave content sharing off.
        app.onboarding_after_login();
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::ModelSelect)
                | Some(OnboardingPhase::Suggestions)
                | Some(OnboardingPhase::StartChoice { .. })
        ));
        assert!(!crate::telemetry::content_sharing_enabled());
    });
}

#[test]
fn login_openai_phase_is_default_when_no_imports() {
    use crate::alphacode_tui::tui::OnboardingWelcomeKind;
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        // Fresh temp home has no importable logins, so begin_at_login lands on
        // the "Log in to OpenAI?" Yes/No prompt (not the bare provider picker).
        app.begin_onboarding_flow_at_login();
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::LoginOpenAi {
                yes_highlighted: true
            })
        ));
        assert!(matches!(
            app.onboarding_welcome_kind(),
            OnboardingWelcomeKind::LoginOpenAi {
                yes_highlighted: true
            }
        ));
    });
}

#[test]
fn login_openai_no_finishes_onboarding_with_login_hint() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::LoginOpenAi {
                yes_highlighted: true,
            };
        }
        assert!(app.inline_interactive_state.is_none());
        let before = app.display_messages().len();
        // 'n' exits onboarding straight to the normal screen (no flaky inline
        // provider picker) and tells the user to run /login when ready.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('n')));
        // No inline picker is opened.
        assert!(app.inline_interactive_state.is_none());
        // Onboarding is finished (Done phase is inactive, so the accessor
        // reports no active phase).
        assert!(app.onboarding_phase().is_none());
        assert!(!app.onboarding_flow_active());
        // A system message guides the user to /login.
        let messages = app.display_messages();
        assert_eq!(messages.len(), before + 1, "exactly one guidance message");
        assert!(
            messages.last().unwrap().content.contains("/login"),
            "guidance message should mention /login: {:?}",
            messages.last().unwrap().content
        );
    });
}

#[test]
fn login_openai_arrows_toggle_highlight() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::LoginOpenAi {
                yes_highlighted: true,
            };
        }
        // Right highlights No, Left highlights Yes; nothing commits yet.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Right));
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::LoginOpenAi {
                yes_highlighted: false
            })
        ));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Left));
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::LoginOpenAi {
                yes_highlighted: true
            })
        ));
        assert!(app.inline_interactive_state.is_none());
    });
}

#[test]
fn import_review_timeout_skips_every_checked_credential() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::{DECISION_TIMEOUT, ImportReview};

    let mut app = create_test_app();
    app.onboarding_flow = None;
    app.begin_onboarding_flow_at_login();
    app.onboarding_startup_checked = true;
    let mut review =
        ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("Cursor", "Cursor")]).unwrap();
    assert_eq!(review.checked_count(), 1);
    review.shown_at -= DECISION_TIMEOUT + std::time::Duration::from_secs(1);
    app.onboarding_flow.as_mut().unwrap().phase = OnboardingPhase::Login {
        import: Some(review),
    };

    assert!(app.onboarding_tick());
    assert!(matches!(app.onboarding_phase(), Some(OnboardingPhase::Login { import: None })));
    assert!(app.onboarding_import_in_progress.is_none());
    assert!(app.onboarding_import_failed_provider.is_none());
}

#[test]
fn login_phase_enter_opens_login_picker() {
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        // Force the no-detected-imports case so this test exercises the manual
        // login fallback regardless of any external logins on the host. (The
        // import walkthrough has its own dedicated tests.)
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        assert!(app.inline_interactive_state.is_none());
        // Enter from the welcome screen opens the interactive login picker.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(app.inline_interactive_state.is_some());
        // With a picker already open, Enter is no longer consumed by onboarding
        // so the picker can commit the selection.
        assert!(!app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
    });
}

#[test]
fn pending_login_entry_is_not_intercepted_by_onboarding_login_phase() {
    // Regression for the OpenRouter (and any API-key provider) login loop:
    // after selecting a provider during onboarding, the Login phase stays
    // active while the user types their API key. Pressing Enter to submit the
    // key must NOT be intercepted by the onboarding welcome-screen handler
    // (which would re-open the provider picker), and key characters must not be
    // swallowed as Yes/No navigation.
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        // Simulate having chosen OpenRouter: the picker closed and a pending
        // API-key login prompt is now active.
        app.inline_interactive_state = None;
        app.start_login_provider(crate::provider_catalog::resolve_login_provider("openrouter").unwrap());
        assert!(app.pending_login.is_some());
        assert!(app.inline_interactive_state.is_none());

        // Enter must fall through to the normal input/pending-login handler
        // instead of re-opening the provider picker.
        assert!(!app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(app.inline_interactive_state.is_none());
        // Letters that double as Yes/No navigation must also fall through.
        assert!(!app.handle_onboarding_continue_prompt_key(KeyCode::Char('y')));
        assert!(!app.handle_onboarding_continue_prompt_key(KeyCode::Char('n')));
    });
}

#[test]
fn import_failure_resets_login_to_manual_prompt() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        // Simulate the walkthrough having approved a candidate and kicked off an
        // import (the per-candidate sub-state is cleared once the import spawns).
        let review =
            ImportReview::new(vec![ExternalAuthReviewCandidate::fixture("Cursor", "Cursor")])
                .unwrap();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }
        // The async import later fails -> handle_login_failed must reset the
        // Login phase to the clean manual-login prompt so the welcome card stops
        // fighting the error message / donut.
        app.onboarding_handle_login_failed(Some("Auto import failed: token expired".to_string()));
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: None })
        ));
        // Still in Login: Enter opens the manual login picker so the user can
        // recover.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(app.inline_interactive_state.is_some());
    });
}

#[test]
fn import_review_decline_all_falls_back_to_manual_login() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        let mut review = ImportReview::new(vec![ExternalAuthReviewCandidate::fixture(
            "OpenAI/Codex",
            "Codex auth.json",
        )])
        .unwrap();
        // Start in choose mode: this test exercises the per-login decline path.
        review.enter_choose_mode();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login {
                import: Some(review),
            };
        }
        // Uncheck the only login ("n"), then commit with Enter. With nothing
        // checked we don't spawn an import, the list clears, and the card falls
        // back to the manual-login prompt.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Char('n')));
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(matches!(
            app.onboarding_phase(),
            Some(OnboardingPhase::Login { import: None })
        ));
        // Still in Login: Enter now opens the manual login picker.
        assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));
        assert!(app.inline_interactive_state.is_some());
    });
}

#[test]
fn onboarding_start_choice_is_action_only_and_defaults_to_review() {
    let mut app = onboarding_test_app();
    if let Some(flow) = app.onboarding_flow.as_mut() {
        flow.phase = OnboardingPhase::ModelSelect;
    }

    app.onboarding_after_model_select();

    assert!(matches!(
        app.onboarding_phase(),
        Some(OnboardingPhase::StartChoice { .. })
    ));
    assert_eq!(app.session_picker_mode, SessionPickerMode::Onboarding);
    let picker = app
        .session_picker_overlay
        .as_ref()
        .expect("start choice picker")
        .borrow();
    assert_eq!(picker.visible_session_count(), 0);
    assert!(picker.onboarding_review_recent_project_highlighted());
    assert!(!picker.onboarding_start_new_highlighted());
}

#[test]
fn model_validation_auth_failure_offers_login_fix() {
    let mut app = create_test_app();
    let session_id = app.session.id.clone();

    let consumed = app.handle_onboarding_model_validated(crate::bus::OnboardingModelValidated {
        session_id,
        model_label: "Claude Opus 4.8".to_string(),
        provider_key: Some("anthropic".to_string()),
        ok: false,
        detail: Some(
            "Anthropic API error (401 Unauthorized): Invalid authentication credentials"
                .to_string(),
        ),
    });

    assert!(consumed);
    let messages = app.display_messages();
    let line = &messages.last().unwrap().content;
    // Auth failures should point the user at /login to re-authenticate, while
    // still offering /model as an alternative.
    assert!(line.contains("/login"), "auth failure offers /login: {line:?}");
    assert!(line.contains("/model"), "still offers /model: {line:?}");
}

#[test]
fn remote_post_login_validation_waits_for_catalog_refresh() {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPendingValidation;
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = true;
        // Simulate the state right after a remote login: a pending validation
        // armed to wait for the catalog generation to advance past 3.
        app.remote_model_catalog_generation = 3;
        app.onboarding_pending_model_validation = Some(
            OnboardingPendingValidation::awaiting_catalog_refresh(app.session.id.clone(), 3),
        );

        // Catalog hasn't refreshed yet (generation unchanged): not ready to fire.
        assert!(!app.onboarding_pending_validation_ready_to_fire());

        // The server pushes the post-login catalog (generation advances): now
        // the validation is ready to fire with the freshly-selected model.
        app.remote_model_catalog_generation = 4;
        assert!(app.onboarding_pending_validation_ready_to_fire());
    });
}

#[test]
fn liveness_every_login_phase_has_a_single_keypress_exit() {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPhase;
    with_temp_alphacode_home(|| {
        // Each interactive Login-family phase must leave itself after exactly one
        // decisive key, with no dependence on an async event. We use the "skip /
        // decline" key, which is always synchronous (it never spawns an import).
        let cases: Vec<(&str, OnboardingPhase, KeyCode)> = vec![
            // OpenAI prompt: "n" declines and finishes onboarding immediately.
            (
                "LoginOpenAi",
                OnboardingPhase::LoginOpenAi {
                    yes_highlighted: true,
                },
                KeyCode::Char('n'),
            ),
            // Recovery fallback: Enter opens the provider picker overlay.
            (
                "Login{import:None}",
                OnboardingPhase::Login { import: None },
                KeyCode::Enter,
            ),
        ];
        for (label, phase, key) in cases {
            let mut app = create_test_app();
            app.onboarding_flow = None;
            app.begin_onboarding_flow_at_login();
            if let Some(flow) = app.onboarding_flow.as_mut() {
                flow.phase = phase;
            }
            assert!(
                !onboarding_state_is_escapable(&app),
                "{label}: precondition - should start trapped in the flow"
            );
            let consumed = app.handle_onboarding_continue_prompt_key(key);
            assert!(consumed, "{label}: the exit key must be consumed");
            assert!(
                onboarding_state_is_escapable(&app),
                "{label}: one key press must reach an escapable state"
            );
        }
    });
}

#[test]
fn liveness_esc_always_exits_onboarding_from_every_guided_phase() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::{ImportReview, OnboardingPhase};
    with_temp_alphacode_home(|| {
        // The universal escape hatch: from ANY guided pre-ready phase, a single
        // Esc must leave onboarding to the normal screen. This is the strongest
        // liveness guarantee - it doesn't matter how the flow got wedged, Esc
        // always works. We cover every interactive/transient phase, including the
        // async "importing" wait (where Esc must abandon the in-flight import).
        let make_import = || {
            ImportReview::new(vec![ExternalAuthReviewCandidate::fixture(
                "OpenAI/Codex",
                "Codex auth.json",
            )])
            .unwrap()
        };
        let phases: Vec<(&str, OnboardingPhase, bool)> = vec![
            (
                "LoginOpenAi",
                OnboardingPhase::LoginOpenAi {
                    yes_highlighted: true,
                },
                false,
            ),
            (
                "Login{import:Some}",
                OnboardingPhase::Login {
                    import: Some(make_import()),
                },
                false,
            ),
            (
                "Login{import:None} recovery",
                OnboardingPhase::Login { import: None },
                false,
            ),
            // The async "importing" wait: import committed, LoginCompleted not yet
            // arrived. Esc must still bail out cleanly.
            (
                "Login importing wait",
                OnboardingPhase::Login { import: None },
                true,
            ),
            ("ModelSelect", OnboardingPhase::ModelSelect, false),
            (
                "ContinuePrompt",
                OnboardingPhase::ContinuePrompt {
                    cli: ExternalCli::Codex,
                    yes_highlighted: true,
                    shown_at: std::time::Instant::now(),
                },
                false,
            ),
        ];
        for (label, phase, importing) in phases {
            let mut app = create_test_app();
            app.onboarding_flow = None;
            app.begin_onboarding_flow_at_login();
            if let Some(flow) = app.onboarding_flow.as_mut() {
                flow.phase = phase;
            }
            if importing {
                app.onboarding_import_in_progress = Some(std::time::Instant::now());
            }
            assert!(
                !onboarding_state_is_escapable(&app),
                "{label}: precondition - should start trapped in the flow"
            );
            let consumed = app.handle_onboarding_continue_prompt_key(KeyCode::Esc);
            assert!(consumed, "{label}: Esc must be consumed");
            assert!(
                onboarding_state_is_escapable(&app),
                "{label}: Esc must reach an escapable state"
            );
            // Esc must not leave a stale import-progress flag spinning.
            assert!(
                app.onboarding_import_in_progress.is_none(),
                "{label}: Esc must clear any in-flight import progress"
            );
        }
    });
}

#[test]
fn preparing_recent_project_review_finishes_onboarding_and_seeds_the_first_turn() {
    let mut app = onboarding_test_app();
    let _repo = with_git_repo_working_dir(&mut app);
    let repository = app
        .onboarding_recent_project_path()
        .expect("test session should start in a Git repository");
    let expected = App::onboarding_recent_project_review_prompt(&repository);

    assert!(app.onboarding_prepare_recent_project_review());

    assert!(!app.onboarding_flow_active());
    assert_eq!(app.input, expected);
    assert_eq!(app.cursor_pos, app.input.len());
}
