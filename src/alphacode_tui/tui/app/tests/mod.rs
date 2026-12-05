#[cfg(test)]
#[allow(clippy::module_inception)]
pub mod tests {

    use crate::alphacode_provider_core::Provider;
    use crate::alphacode_tui::tui::DisplayMessage;
    use crate::alphacode_tui::tui::app::App;
    use crate::alphacode_tui::tui::app::ContentBlock;
    use crate::alphacode_tui::tui::app::CopyBadgeUiState;
    use crate::alphacode_tui::tui::app::FailedTurnResume;
    use crate::alphacode_tui::tui::app::ImproveMode;
    use crate::alphacode_tui::tui::app::MouseScrollTarget;
    use crate::alphacode_tui::tui::app::PendingCatchupResume;
    use crate::alphacode_tui::tui::app::PendingLogin;
    use crate::alphacode_tui::tui::app::PendingReloadReconnectStatus;
    use crate::alphacode_tui::tui::app::PendingRemoteMessage;
    use crate::alphacode_tui::tui::app::ProcessingStatus;
    use crate::alphacode_tui::tui::app::Role;
    use crate::alphacode_tui::tui::app::SendAction;
    use crate::alphacode_tui::tui::app::Session;
    use crate::alphacode_tui::tui::app::SessionPickerMode;
    use crate::alphacode_tui::tui::app::auth;
    use crate::alphacode_tui::tui::app::commands;
    use crate::alphacode_tui::tui::app::handterm_native_scroll;
    use crate::alphacode_tui::tui::app::helpers;
    use crate::alphacode_tui::tui::app::helpers::is_context_limit_error;
    use crate::alphacode_tui::tui::app::helpers::is_request_payload_too_large_error;
    use crate::alphacode_tui::tui::app::helpers::mask_email;
    use crate::alphacode_tui::tui::app::input;
    use crate::alphacode_tui::tui::app::local;
    use crate::alphacode_tui::tui::app::model_context;
    use crate::alphacode_tui::tui::app::remote;
    use crate::alphacode_tui::tui::app::run_shell;

    // MouseEvent is available via super::* from app.rs (crossterm::event::MouseEvent)

    use anyhow::Result;
    use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    // Stub implementations for test helpers that no longer exist but are still
    // referenced by legacy `include!`-ed test files.

    /// A stub that models the one provider capability the fast-mode tests
    /// exercise.
    ///
    /// A provider that inherits the trait's default `set_service_tier` gets
    /// `Err("This provider does not support service tier switching")`.
    /// `save_openai_fast_setting_local` discards that error with `let _ =`, so
    /// the config was written correctly while the in-memory provider kept
    /// reporting `None` — and the test failed on the session half of the
    /// behaviour with no indication of why. A stub that supports the feature is
    /// the only honest way to test that it is applied.
    struct FastProvider {
        service_tier: Arc<std::sync::Mutex<Option<String>>>,
    }

    #[async_trait::async_trait]
    impl crate::alphacode_provider_core::Provider for FastProvider {
        async fn complete(
            &self,
            _messages: &[crate::alphacode_message_types::Message],
            _tools: &[crate::alphacode_message_types::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> Result<crate::alphacode_provider_core::EventStream> {
            unimplemented!("FastProvider")
        }
        fn name(&self) -> &str {
            "fast-stub"
        }
        fn model(&self) -> String {
            "stub-model".to_string()
        }
        fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
            Arc::new(Self {
                service_tier: Arc::clone(&self.service_tier),
            })
        }
        fn service_tier(&self) -> Option<String> {
            self.service_tier.lock().unwrap().clone()
        }
        fn set_service_tier(&self, service_tier: &str) -> Result<()> {
            *self.service_tier.lock().unwrap() = Some(service_tier.to_string());
            Ok(())
        }
    }

    fn create_fast_test_app() -> App {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
        let provider = Arc::new(FastProvider {
            service_tier: Arc::new(std::sync::Mutex::new(None)),
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        app
    }

    struct SwitchableProvider {
        active: Arc<std::sync::Mutex<String>>,
    }

    #[async_trait::async_trait]
    impl crate::alphacode_provider_core::Provider for SwitchableProvider {
        async fn complete(
            &self,
            _messages: &[crate::alphacode_message_types::Message],
            _tools: &[crate::alphacode_message_types::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> Result<crate::alphacode_provider_core::EventStream> {
            unimplemented!("SwitchableProvider")
        }
        fn name(&self) -> &str {
            "switchable"
        }
        fn model(&self) -> String {
            match self.active.lock().unwrap().as_str() {
                "claude" => "claude-test".to_string(),
                _ => "gpt-test".to_string(),
            }
        }
        fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
            Arc::new(Self {
                active: Arc::clone(&self.active),
            })
        }
        fn switch_active_provider_to(&self, provider: &str) -> Result<()> {
            *self.active.lock().unwrap() = provider.to_string();
            Ok(())
        }
    }

    fn create_switchable_test_app(
        provider: &str,
    ) -> (App, std::sync::Arc<std::sync::Mutex<String>>) {
        let active = std::sync::Arc::new(std::sync::Mutex::new(provider.to_string()));
        let provider = Arc::new(SwitchableProvider {
            active: Arc::clone(&active),
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        (app, active)
    }
    /// A stub that reports the identity the *real* Gemini runtime reports.
    ///
    /// The info widget derives provider identity from the live provider
    /// (`name()` plus `model()`), so a generic stub makes `widget_route_info` fall
    /// through to `Unknown` and the widget cannot exercise the Gemini branch at
    /// all. Mirroring `GeminiProvider`'s identity is what makes the test meaningful.
    struct GeminiIdentityProvider;
    #[async_trait::async_trait]
    impl crate::alphacode_provider_core::Provider for GeminiIdentityProvider {
        async fn complete(
            &self,
            _messages: &[crate::alphacode_message_types::Message],
            _tools: &[crate::alphacode_message_types::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> Result<crate::alphacode_provider_core::EventStream> {
            unimplemented!("GeminiIdentityProvider")
        }
        fn name(&self) -> &str {
            "gemini"
        }
        fn model(&self) -> String {
            "gemini-2.5-pro".to_string()
        }
        fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
            Arc::new(Self)
        }
    }

    fn create_gemini_test_app() -> App {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();
        let provider = Arc::new(GeminiIdentityProvider);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        app
    }

    fn write_test_config(contents: &str) {
        let path = crate::config::Config::path().expect("test config path");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create test config directory");
        }
        std::fs::write(path, contents).expect("write test config");
        crate::config::invalidate_config_cache();
    }
    fn failover_error_message(prompt: &crate::provider::ProviderFailoverPrompt) -> String {
        prompt.to_error_message()
    }
    fn reload_persisted_background_tasks_note(session_id: &str) -> String {
        // Delegate to the real implementation instead of the previous empty
        // stub: `test_reload_persisted_background_tasks_note_mentions_running_task`
        // asserts the note mentions the registered task.
        crate::alphacode_app_core::tool::selfdev::persisted_background_tasks_note(session_id)
    }

    pub(crate) fn create_failing_model_switch_test_app() -> App {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        struct FailingSwitchProvider;
        #[async_trait::async_trait]
        impl crate::alphacode_provider_core::Provider for FailingSwitchProvider {
            async fn complete(
                &self,
                _messages: &[crate::alphacode_message_types::Message],
                _tools: &[crate::alphacode_message_types::ToolDefinition],
                _system: &str,
                _resume_session_id: Option<&str>,
            ) -> Result<crate::alphacode_provider_core::EventStream> {
                unimplemented!("FailingSwitchProvider")
            }
            fn name(&self) -> &str {
                "failing-switch"
            }
            fn model(&self) -> String {
                "failing-model".to_string()
            }
            fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
                Arc::new(Self)
            }
            fn set_model(&self, _model: &str) -> Result<()> {
                Err(anyhow::anyhow!("credentials expired"))
            }
            fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
                vec![crate::alphacode_provider_core::ModelRoute {
                    model: "failing-model".to_string(),
                    provider: "FailingProvider".to_string(),
                    api_method: "api".to_string(),
                    // Simulate credentials expiring after catalog discovery.
                    // Already-unavailable routes are correctly hidden.
                    available: true,
                    detail: "credentials expired".to_string(),
                    cheapness: None,
                }]
            }
        }

        let provider = Arc::new(FailingSwitchProvider);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        app
    }

    pub(crate) fn create_auth_refresh_test_app() -> App {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        struct AuthRefreshProvider;
        #[async_trait::async_trait]
        impl crate::alphacode_provider_core::Provider for AuthRefreshProvider {
            async fn complete(
                &self,
                _messages: &[crate::alphacode_message_types::Message],
                _tools: &[crate::alphacode_message_types::ToolDefinition],
                _system: &str,
                _resume_session_id: Option<&str>,
            ) -> Result<crate::alphacode_provider_core::EventStream> {
                unimplemented!("AuthRefreshProvider")
            }
            fn name(&self) -> &str {
                "auth-refresh"
            }
            fn model(&self) -> String {
                "auth-refresh-model".to_string()
            }
            fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
                Arc::new(Self)
            }
            fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
                [
                    ("claude-opus-4.6", "Copilot", "copilot", "recently added"),
                    ("grok-code-fast-1", "Copilot", "copilot", ""),
                ]
                .into_iter()
                .map(|(model, provider, api_method, detail)| {
                    crate::alphacode_provider_core::ModelRoute {
                        model: model.to_string(),
                        provider: provider.to_string(),
                        api_method: api_method.to_string(),
                        available: true,
                        detail: detail.to_string(),
                        cheapness: None,
                    }
                })
                .collect()
            }
        }

        let provider = Arc::new(AuthRefreshProvider);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        app
    }

    pub(crate) fn create_antigravity_picker_test_app() -> App {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        struct AntigravityProvider {
            model: Arc<std::sync::Mutex<String>>,
        }
        #[async_trait::async_trait]
        impl crate::alphacode_provider_core::Provider for AntigravityProvider {
            async fn complete(
                &self,
                _messages: &[crate::alphacode_message_types::Message],
                _tools: &[crate::alphacode_message_types::ToolDefinition],
                _system: &str,
                _resume_session_id: Option<&str>,
            ) -> Result<crate::alphacode_provider_core::EventStream> {
                unimplemented!("AntigravityProvider")
            }
            // Matches the display name `MultiProvider` reports for its
            // Antigravity slot, which is what the production composition root
            // hands the App. The picker asserts the provider label is preserved
            // across a model selection, so a lowercase key here would test the
            // stub rather than the behaviour.
            fn name(&self) -> &str {
                "Antigravity"
            }
            fn model(&self) -> String {
                self.model.lock().unwrap().clone()
            }
            fn set_model(&self, model: &str) -> Result<()> {
                *self.model.lock().unwrap() = model.trim().to_string();
                Ok(())
            }
            fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
                Arc::new(AntigravityProvider {
                    model: Arc::clone(&self.model),
                })
            }
            fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
                [
                    ("antigravity-model", "Antigravity", "antigravity", ""),
                    ("claude-sonnet-4-6", "Antigravity", "cli", ""),
                    ("gpt-oss-120b-medium", "Antigravity", "cli", ""),
                ]
                .into_iter()
                .map(|(model, provider, api_method, detail)| {
                    crate::alphacode_provider_core::ModelRoute {
                        model: model.to_string(),
                        provider: provider.to_string(),
                        api_method: api_method.to_string(),
                        available: true,
                        detail: detail.to_string(),
                        cheapness: None,
                    }
                })
                .collect()
            }
        }

        let provider = Arc::new(AntigravityProvider {
            model: Arc::new(std::sync::Mutex::new("antigravity-model".to_string())),
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        app
    }

    pub(crate) fn create_login_smoke_model_app() -> App {
        ensure_test_alphacode_home_if_unset();
        clear_persisted_test_ui_state();
        crate::alphacode_tui::tui::ui::clear_test_render_state_for_tests();

        struct LoginSmokeProvider;
        #[async_trait::async_trait]
        impl crate::alphacode_provider_core::Provider for LoginSmokeProvider {
            async fn complete(
                &self,
                _messages: &[crate::alphacode_message_types::Message],
                _tools: &[crate::alphacode_message_types::ToolDefinition],
                _system: &str,
                _resume_session_id: Option<&str>,
            ) -> Result<crate::alphacode_provider_core::EventStream> {
                unimplemented!("LoginSmokeProvider")
            }
            fn name(&self) -> &str {
                "login-smoke"
            }
            fn model(&self) -> String {
                "login-smoke-model".to_string()
            }
            fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
                Arc::new(Self)
            }
            fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
                [
                    ("login-smoke-model", "LoginSmoke", "api", ""),
                    ("gpt-5.4", "OpenAI", "oauth", ""),
                    ("gpt-5.4", "OpenAI", "api key", ""),
                    (
                        "glm-51-nvfp4",
                        "Comtegra GPU Cloud",
                        "openai-compatible:comtegra",
                        "https://llm.comtegra.cloud/v1",
                    ),
                    ("claude-opus-4.6", "Copilot", "oauth", ""),
                    (
                        "deepseek/deepseek-v4-pro",
                        "OpenRouter",
                        "openai-compatible:openrouter",
                        "auto",
                    ),
                    (
                        "deepseek/deepseek-v4-pro",
                        "DeepSeek",
                        "openai-compatible:deepseek",
                        "provider",
                    ),
                    ("moonshotai/kimi-k2.5", "Kimi", "openai-compatible:kimi", ""),
                    (
                        "openai/gpt-5.5",
                        "OpenRouter",
                        "openai-compatible:openrouter",
                        "",
                    ),
                ]
                .into_iter()
                .map(|(model, provider, api_method, detail)| {
                    crate::alphacode_provider_core::ModelRoute {
                        model: model.to_string(),
                        provider: provider.to_string(),
                        api_method: api_method.to_string(),
                        available: true,
                        detail: detail.to_string(),
                        cheapness: None,
                    }
                })
                .collect()
            }
        }

        let provider = Arc::new(LoginSmokeProvider);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let registry = rt.block_on(crate::tool::Registry::new(provider.clone()));
        let mut app = App::new_for_test_harness(provider, registry);
        app.diff_mode = crate::config::DiffDisplayMode::Inline;
        app
    }

    // Mock providers for auth-refresh tests in state_model_poke_03.rs
    struct AuthRefreshingMockProvider {
        logged_in: Arc<std::sync::Mutex<bool>>,
    }
    #[async_trait::async_trait]
    impl crate::alphacode_provider_core::Provider for AuthRefreshingMockProvider {
        async fn complete(
            &self,
            _messages: &[crate::alphacode_message_types::Message],
            _tools: &[crate::alphacode_message_types::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> Result<crate::alphacode_provider_core::EventStream> {
            unimplemented!("AuthRefreshingMockProvider")
        }
        fn name(&self) -> &str {
            "auto-import"
        }
        fn model(&self) -> String {
            "test-model".to_string()
        }
        fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
            Arc::new(Self {
                logged_in: Arc::clone(&self.logged_in),
            })
        }
        // The hot provider-init path calls `on_auth_changed` (not
        // `refresh_model_catalog`) for non-OpenAI-compatible providers, so this
        // is the hook that marks the credentials as live.
        fn on_auth_changed(&self) {
            *self.logged_in.lock().unwrap() = true;
        }
        fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
            vec![crate::alphacode_provider_core::ModelRoute {
                model: "test-model".to_string(),
                provider: "auto-import".to_string(),
                api_method: "oauth".to_string(),
                available: true,
                detail: "updating model list".to_string(),
                cheapness: None,
            }]
        }
        async fn refresh_model_catalog(
            &self,
        ) -> Result<crate::alphacode_provider_core::ModelCatalogRefreshSummary> {
            Ok(crate::alphacode_provider_core::ModelCatalogRefreshSummary::default())
        }
    }

    struct AsyncAuthRefreshingMockProvider {
        started: Arc<AtomicBool>,
        completed: Arc<AtomicBool>,
        delay: Duration,
    }
    #[async_trait::async_trait]
    impl crate::alphacode_provider_core::Provider for AsyncAuthRefreshingMockProvider {
        async fn complete(
            &self,
            _messages: &[crate::alphacode_message_types::Message],
            _tools: &[crate::alphacode_message_types::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> Result<crate::alphacode_provider_core::EventStream> {
            unimplemented!("AsyncAuthRefreshingMockProvider")
        }
        fn name(&self) -> &str {
            "auto-import"
        }
        fn model(&self) -> String {
            "test-model".to_string()
        }
        fn fork(&self) -> Arc<dyn crate::alphacode_provider_core::Provider> {
            Arc::new(Self {
                started: Arc::clone(&self.started),
                completed: Arc::clone(&self.completed),
                delay: self.delay,
            })
        }
        fn model_routes(&self) -> Vec<crate::alphacode_provider_core::ModelRoute> {
            vec![crate::alphacode_provider_core::ModelRoute {
                model: "test-model".to_string(),
                provider: "auto-import".to_string(),
                api_method: "oauth".to_string(),
                available: true,
                detail: "updating model list".to_string(),
                cheapness: None,
            }]
        }
        async fn refresh_model_catalog(
            &self,
        ) -> Result<crate::alphacode_provider_core::ModelCatalogRefreshSummary> {
            self.started.store(true, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            self.completed.store(true, Ordering::SeqCst);
            Ok(crate::alphacode_provider_core::ModelCatalogRefreshSummary::default())
        }
    }

    include!("support_failover/part_01.rs");
    include!("support_failover/part_02.rs");

    include!("commands_accounts_01/part_01.rs");
    include!("commands_accounts_01/part_02.rs");
    include!("commands_accounts_02/part_01.rs");
    include!("commands_accounts_02/part_02.rs");

    include!("remote_events_reload_01/part_01.rs");
    include!("remote_events_reload_01/part_02.rs");
    include!("remote_events_reload_02/part_01.rs");
    include!("remote_events_reload_02/part_02.rs");
    include!("remote_events_reload_03/part_01.rs");
    include!("remote_events_reload_03/part_02.rs");

    include!("remote_startup_input_01/part_01.rs");
    include!("remote_startup_input_01/part_02.rs");
    include!("remote_startup_input_02/part_01.rs");
    include!("remote_startup_input_02/part_02.rs");
    include!("remote_startup_input_03/part_01.rs");
    include!("remote_startup_input_03/part_02.rs");

    include!("scroll_copy_01/part_01.rs");
    include!("scroll_copy_01/part_02.rs");
    include!("scroll_copy_02/part_01.rs");
    include!("scroll_copy_02/part_02.rs");

    include!("state_model_poke_01/part_01.rs");
    include!("state_model_poke_01/part_02.rs");
    include!("state_model_poke_02/part_01.rs");
    include!("state_model_poke_02/part_02.rs");

    include!("command_suggestions_cache.rs");
    include!("command_usage_rank.rs");
    include!("composer_mentions.rs");
    include!("composer_selection.rs");
    include!("help_topics.rs");
    include!("hotkey_feedback_e2e.rs");
    include!("image_placeholder_commands.rs");
    include!("input_copy_selection.rs");
    include!("interleave_images_guard.rs");
    include!("issue_496_input_routing.rs");
    include!("issue_497_copy_ctrl_c.rs");
    include!("issue_544_paste_enter.rs");
    include!("issue_605_clear_side_panel.rs");
    include!("model_switch_command.rs");
    include!("onboarding_eval.rs");
    include!("onboarding_flow.rs");
    include!("onboarding_golden.rs");
    include!("onboarding_sim.rs");
    include!("prompt_history_cross_session.rs");
    include!("quick_start_input.rs");
    include!("reasoning_region.rs");
    include!("remote_events_reload_04.rs");
    include!("remote_events_reload_05.rs");
    include!("remote_model_picker_hotkeys.rs");
    include!("remote_startup_input_04.rs");
    include!("scroll_copy_03.rs");
    include!("skill_invocation_multi_word.rs");
    include!("add_command.rs");
    include!("smoothness_benchmark.rs");
    include!("spinner_slash_commands.rs");
    include!("state_model_poke_03.rs");
    // Every test in this file asserts on the mermaid ACTIVE_DIAGRAMS registry:
    // they need a plan-graph message to actually *render* a diagram, and
    // diagram rendering is compiled out unless `mermaid-renderer` is enabled
    // (`mermaid-renderer` is deliberately not in `default`). Without the gate
    // they fail on a default build with "expected 1 active diagram, got 0",
    // which is a property of the feature set rather than of the code under
    // test.
    //
    // CI runs `cargo test --lib` with default features, so before this gate the
    // whole file was a guaranteed-red block on every build. The cost of the
    // gate is that `test_swarm_plan_pushes_no_plan_graph_message_when_mermaid_
    // disabled` now only runs with the feature on; the "no diagram registered"
    // path is still covered on a default build by
    // `swarm_plan_no_inline_graph::swarm_plan_with_no_items_does_not_add_an_
    // inline_diagram`.
    //
    // Run the full mermaid suite with:
    //   cargo test --lib --features mermaid-renderer swarm_plan_graph
    #[cfg(feature = "mermaid-renderer")]
    include!("swarm_plan_graph_inline.rs");
    include!("swarm_plan_no_inline_graph.rs");
    include!("terminal_setup_command.rs");
    include!("todo_card.rs");
    include!("transcript_search.rs");
    include!("turn_recovery.rs");
}
