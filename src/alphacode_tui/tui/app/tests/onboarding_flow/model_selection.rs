//! Model selection regression scenarios.
use super::*;

#[test]
fn openrouter_key_typed_through_full_key_path_does_not_reopen_picker() {
    // End-to-end regression for the OpenRouter login loop, driven through the
    // real production key dispatch (`handle_key`) instead of calling the
    // onboarding helper directly. This reproduces exactly what the user does:
    // they are mid-onboarding (Login phase still active), a pending API-key
    // login prompt is showing, and they type a key like "sk-or-..." then press
    // Enter. Before the fix, the onboarding welcome handler intercepted the
    // typed characters (y/n/h/l/j/k as Yes/No nav) and Enter (re-opening the
    // provider picker), creating the infinite loop. Now every keystroke must
    // flow to the input buffer and Enter must submit the key.
    use crossterm::event::{KeyCode, KeyModifiers};

    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.onboarding_flow = None;
        app.begin_onboarding_flow_at_login();
        if let Some(flow) = app.onboarding_flow.as_mut() {
            flow.phase = OnboardingPhase::Login { import: None };
        }
        // Simulate having chosen OpenRouter from the picker: the picker is closed
        // and a pending API-key login prompt is active.
        app.inline_interactive_state = None;
        app.start_login_provider(
            crate::provider_catalog::resolve_login_provider("openrouter").unwrap(),
        );
        assert!(app.pending_login.is_some());
        assert!(app.inline_interactive_state.is_none());

        // Type a fake key. It deliberately contains characters that doubled as
        // Yes/No navigation in the buggy code path (k, n, l, y) to prove they
        // are no longer swallowed.
        let key = "sk-or-key-no-loop";
        for ch in key.chars() {
            app.handle_key(KeyCode::Char(ch), KeyModifiers::NONE).unwrap();
            // The picker must never re-open while typing.
            assert!(
                app.inline_interactive_state.is_none(),
                "picker re-opened while typing '{ch}'"
            );
        }
        assert_eq!(app.input, key, "every typed character must reach the input buffer");

        // Pressing Enter submits the key to the pending-login handler instead of
        // re-opening the provider picker (the old loop).
        app.handle_key(KeyCode::Enter, KeyModifiers::NONE).unwrap();
        assert!(
            app.pending_login.is_none(),
            "Enter must consume the pending login, not bounce back to the picker"
        );
        assert!(
            app.inline_interactive_state.is_none(),
            "Enter must not re-open the provider picker"
        );
        assert!(app.input.is_empty(), "input buffer should clear after submit");

        // Crucially: the key must actually be *persisted*, not just "not loop".
        // It is written to $ALPHACODE_HOME/config/alphacode/openrouter.env and exported
        // to OPENROUTER_API_KEY so the provider can authenticate.
        let env_file = crate::storage::app_config_dir().unwrap().join("openrouter.env");
        let contents = std::fs::read_to_string(&env_file)
            .unwrap_or_else(|e| panic!("openrouter.env should exist at {env_file:?}: {e}"));
        assert!(
            contents.contains(&format!("OPENROUTER_API_KEY={key}")),
            "saved env file must contain the typed key, got:\n{contents}"
        );
        assert_eq!(
            std::env::var("OPENROUTER_API_KEY").ok().as_deref(),
            Some(key),
            "key must be exported to the process env for immediate use"
        );
    });
}

#[test]
fn model_validation_success_appends_single_ready_line() {
    let mut app = create_test_app();
    let session_id = app.session.id.clone();
    let before = app.display_messages().len();

    let consumed = app.handle_onboarding_model_validated(crate::bus::OnboardingModelValidated {
        session_id,
        model_label: "GPT-5.5 (low)".to_string(),
        provider_key: Some("openai".to_string()),
        ok: true,
        detail: None,
    });

    assert!(consumed);
    let messages = app.display_messages();
    assert_eq!(messages.len(), before + 1, "exactly one summary block");
    let line = &messages.last().unwrap().content;
    assert!(line.contains("Ready to use"), "has a ready section: {line:?}");
    assert!(
        line.contains("GPT-5.5 (low) (default)"),
        "names the default model: {line:?}"
    );
    assert!(
        line.contains('\u{2713}'),
        "marks ready rows with a check: {line:?}"
    );
}

#[test]
fn model_validation_failure_appends_single_warning_line_with_detail() {
    let mut app = create_test_app();
    let session_id = app.session.id.clone();
    let before = app.display_messages().len();

    let consumed = app.handle_onboarding_model_validated(crate::bus::OnboardingModelValidated {
        session_id,
        model_label: "Claude Opus 4.8".to_string(),
        provider_key: Some("anthropic".to_string()),
        ok: false,
        detail: Some("timed out after 30s".to_string()),
    });

    assert!(consumed);
    let messages = app.display_messages();
    assert_eq!(messages.len(), before + 1, "exactly one summary block");
    let line = &messages.last().unwrap().content;
    assert!(
        line.contains("Needs attention"),
        "has an attention section: {line:?}"
    );
    assert!(
        line.contains("Claude Opus 4.8 (default)"),
        "names the default model: {line:?}"
    );
    assert!(line.contains("timed out after 30s"), "includes detail: {line:?}");
    assert!(line.contains("/model"), "offers a way out: {line:?}");
    assert!(
        line.contains('\u{2715}'),
        "marks attention rows with a cross: {line:?}"
    );
}

#[test]
fn model_validation_ignores_stale_session_result() {
    let mut app = create_test_app();
    let before = app.display_messages().len();

    let consumed = app.handle_onboarding_model_validated(crate::bus::OnboardingModelValidated {
        session_id: "some-other-session".to_string(),
        model_label: "GPT-5.5".to_string(),
        provider_key: Some("openai".to_string()),
        ok: true,
        detail: None,
    });

    assert!(!consumed, "stale result is not consumed");
    assert_eq!(
        app.display_messages().len(),
        before,
        "stale result appends nothing"
    );
}

#[test]
fn local_post_import_validation_waits_for_model_activation() {
    use crate::alphacode_tui::tui::app::onboarding_flow::OnboardingPendingValidation;
    with_temp_alphacode_home(|| {
        let mut app = create_test_app();
        app.is_remote = false;
        app.auth_catalog_refresh_pending = true;
        app.onboarding_pending_model_validation = Some(
            OnboardingPendingValidation::awaiting_catalog_refresh(app.session.id.clone(), 0),
        );

        assert!(
            !app.onboarding_pending_validation_ready_to_fire(),
            "Continue must not validate the stale pre-import model"
        );

        app.auth_catalog_refresh_pending = false;
        assert!(
            app.onboarding_pending_validation_ready_to_fire(),
            "validation should start once local provider/model activation finishes"
        );
    });
}

#[test]
fn import_continue_reaches_ready_quality_first_openai_model() {
    use crate::alphacode_tui::external_auth::ExternalAuthReviewCandidate;
    use crate::alphacode_tui::tui::app::onboarding_flow::ImportReview;

    with_temp_alphacode_home(|| {
        // This test reads the process-global bus, so it has to be serialized
        // against the tests that publish to it.
        let _bus_guard = crate::bus::Bus::test_bus_lock();
        let legacy_auth = crate::alphacode_base::auth::codex::legacy_auth_file_path().expect("legacy auth path");
        std::fs::create_dir_all(legacy_auth.parent().expect("legacy auth parent"))
            .expect("create legacy auth dir");
        std::fs::write(
            legacy_auth,
            r#"{"OPENAI_API_KEY":"sk-onboarding-test"}"#,
        )
        .expect("seed importable Codex key");
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        // App construction performs synchronous runtime-backed setup, so build
        // it before entering the async test runtime to avoid nested `block_on`.
        let mut app = quality_first_openai_test_app();

        // Constructing the app activates a provider, which stamps
        // ALPHACODE_INITIAL_PROVIDER_EXPLICIT — i.e. "the initial provider was
        // chosen explicitly". That is the exact opposite of the state this test
        // asserts about: it is the first-run path where the user has chosen
        // nothing and onboarding should pick the globally strongest model. Clear
        // it *after* construction (construction re-stamps it) and restore it
        // afterwards so the next test does not inherit it.
        let previous_explicit = std::env::var_os("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");
        crate::alphacode_core::env::remove_var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT");
        let _restore_explicit = ExplicitEnvVarRestore::new(previous_explicit);

        // The other half of the same precondition, and the half that actually
        // broke. A fresh `ALPHACODE_HOME` has no `config.toml`, so
        // `Config::load()` falls back to `ProviderConfig::default` — which
        // *ships* `default_model`/`default_provider` — and any `save()` in the
        // flow writes that fallback out in full. The file then literally
        // contains
        //
        //     [provider]
        //     default_model = "<shipped default>"
        //     default_provider = "alphax-free"
        //
        // and `Config::has_explicit_provider_defaults`, which reads the raw
        // document precisely so that "absent" stays distinct from "set", says
        // the user chose them. They did not: nobody has picked a default yet,
        // which is the whole point of the first-run path under test.
        //
        // This was ordering-dependent, so it only showed up under parallel
        // execution, where the config-save path runs at a different point in
        // the flow than it does when the test runs alone.
        //
        // Clearing them explicitly is the same thing the sibling test
        // `onboarding_strongest_model_only_runs_without_explicit_defaults` does
        // to establish its baseline. `save` drops a `None` field (TOML has no
        // null), so afterwards the keys are genuinely absent from the file.
        let mut first_run_config = crate::config::Config::load();
        first_run_config.provider.default_model = None;
        first_run_config.provider.default_provider = None;
        first_run_config
            .save()
            .expect("clear default model/provider defaults for the first-run path");
        assert!(
            !crate::config::Config::has_explicit_provider_defaults(),
            "the first-run config must not name a default the user never chose"
        );

        let runtime = tokio::runtime::Runtime::new().expect("test runtime");
        runtime.block_on(async {
            app.onboarding_flow = None;
            app.begin_onboarding_flow_at_login();
            let review = ImportReview::new(vec![ExternalAuthReviewCandidate::fixture(
                "OpenAI/Codex",
                "Codex auth.json",
            )])
            .unwrap();
            if let Some(flow) = app.onboarding_flow.as_mut() {
                flow.phase = OnboardingPhase::Login {
                    import: Some(review),
                };
            }

            let mut bus_rx = crate::bus::Bus::global().subscribe();
            assert!(app.handle_onboarding_continue_prompt_key(KeyCode::Enter));

            let login = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                loop {
                    if let Ok(crate::bus::BusEvent::LoginCompleted(login)) = bus_rx.recv().await {
                        break login;
                    }
                }
            })
            .await
            .expect("import completion event");
            assert!(
                login.success,
                "Continue should complete the approved import: {}",
                login.message
            );
            assert_eq!(
                login.provider, "openai",
                "the login event reports the coarse auth-channel label; the \
                 concrete route is asserted on ProviderModelActivated below"
            );
            // Every input this decision reads is process-global, and provider activation
            // writes two of them from *production* code
            // (`alphacode_base::provider::activation`), which no test lock
            // covers. `with_temp_alphacode_home` serializes `ALPHACODE_HOME`
            // but not these, so a concurrent test that activates a provider can
            // move one of them mid-assertion. Name all of them so a failure says
            // which moved instead of leaving it to be bisected.
            let explicit_defaults_on_disk =
                crate::config::Config::has_explicit_provider_defaults();
            let explicit_defaults_raw = std::fs::read_to_string(
                crate::config::Config::path().unwrap_or_default(),
            )
            .unwrap_or_default();
            let runtime_flag = std::env::var("ALPHACODE_INITIAL_PROVIDER_EXPLICIT").ok();
            let model_env = std::env::var("ALPHACODE_MODEL").ok();
            let provider_env = std::env::var("ALPHACODE_PROVIDER").ok();
            assert!(
                app.onboarding_should_prefer_strongest_model(),
                "first-run import without explicit defaults should use global ranking \
                 (config_has_explicit_defaults={explicit_defaults_on_disk}, \
                 ALPHACODE_INITIAL_PROVIDER_EXPLICIT={runtime_flag:?}, \
                 ALPHACODE_MODEL={model_env:?}, ALPHACODE_PROVIDER={provider_env:?}, \
                 config_on_disk={explicit_defaults_raw:?})"
            );

            app.handle_login_completed(login);
            assert!(matches!(
                app.onboarding_phase(),
                Some(OnboardingPhase::StartChoice { .. })
            ));
            let (model, provider_key) = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                async {
                    loop {
                        match bus_rx.recv().await {
                            Ok(crate::bus::BusEvent::ProviderModelActivated {
                                model,
                                provider_key,
                                ..
                            }) => break (model, provider_key),
                            Ok(crate::bus::BusEvent::AuthCatalogRefreshReady) => {
                                app.finish_auth_catalog_refresh();
                            }
                            _ => {}
                        }
                    }
                },
            )
            .await
            .expect("strongest model activation event");

            assert_eq!(model, crate::alphacode_provider_core::DEFAULT_OPENAI_MODEL);
            assert_eq!(provider_key.as_deref(), Some("openai-api"));
        });
    });
}
