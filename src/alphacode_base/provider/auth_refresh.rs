//! Auth refresh.
use super::*;

impl MultiProvider {
    pub(super) fn should_replace_openrouter_after_auth_change(
        existing: &dyn Provider,
        candidate: &dyn Provider,
    ) -> bool {
        if existing.supports_provider_routing_features()
            != candidate.supports_provider_routing_features()
        {
            return false;
        }

        let existing_direct = existing
            .direct_openai_compatible_route_parts()
            .map(|(_provider, api_method, _detail)| api_method);
        let candidate_direct = candidate
            .direct_openai_compatible_route_parts()
            .map(|(_provider, api_method, _detail)| api_method);

        existing_direct == candidate_direct
    }
}

impl MultiProvider {
    pub(super) fn handle_auth_changed(&self, preserve_existing_openrouter_profile: bool) {
        crate::logging::auth_event("auth_changed_received", "multi-provider", &[]);
        // Credentials feed route availability/pricing, so every memoized
        // catalog in the process is stale the moment auth changes.
        self.invalidate_routes_memo_globally();
        // Auth just changed, so discard any stale full/fast snapshots before
        // using cheap local probes to hot-initialize newly configured providers.
        crate::alphacode_base::auth::AuthStatus::invalidate_cache();

        if self.use_claude_cli {
            if self.claude_provider().is_none()
                && crate::alphacode_base::auth::claude::load_credentials().is_ok()
                && let Some(claude) =
                    external::instantiate_expected_external_provider(external::CLAUDE_CLI_RUNTIME)
            {
                crate::logging::info("Hot-initialized Claude CLI provider after auth change");
                *self
                    .claude
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(claude);
            }
        } else if self.anthropic_provider().is_none()
            && (crate::alphacode_base::auth::claude::load_credentials().is_ok()
                || !crate::alphacode_provider_env::load_api_keys_from_env_or_config(
                    "ANTHROPIC_API_KEY",
                    "anthropic.env",
                )
                .is_empty())
        {
            crate::logging::info("Hot-initialized Anthropic provider after auth change");
            *self
                .anthropic
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                external::instantiate_expected_external_provider(external::ANTHROPIC_RUNTIME);
        }

        if let Some(openai) = self.openai_provider() {
            openai.reload_credentials();
        } else if crate::alphacode_base::auth::codex::load_credentials().is_ok()
            && let Some(openai) =
                external::instantiate_expected_external_provider(external::OPENAI_RUNTIME)
        {
            crate::logging::info("Hot-initialized OpenAI provider after auth change");
            *self
                .openai
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(openai);
        }

        if openrouter::has_credentials() {
            match external::instantiate_openrouter_runtime(external::OpenRouterRuntimeSpec::Default)
            {
                Ok(provider) => {
                    let should_install = if preserve_existing_openrouter_profile {
                        self.openrouter_provider()
                            .as_deref()
                            .map(|existing| {
                                Self::should_replace_openrouter_after_auth_change(
                                    existing,
                                    provider.as_ref(),
                                )
                            })
                            .unwrap_or(true)
                    } else {
                        true
                    };
                    if should_install {
                        crate::logging::info(
                            "Hot-initialized OpenRouter/OpenAI-compatible provider after auth change",
                        );
                        *self
                            .openrouter
                            .write()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(provider);
                    } else {
                        crate::logging::info(
                            "Preserved existing OpenRouter/OpenAI-compatible provider after unrelated auth change",
                        );
                    }
                }
                Err(e) => {
                    crate::logging::info(&format!(
                        "Failed to hot-initialize OpenRouter/OpenAI-compatible provider after auth change: {}",
                        e
                    ));
                }
            }
        }

        let already_has = self.copilot_provider().is_some();
        if !already_has {
            let status = crate::alphacode_base::auth::AuthStatus::check_fast();
            // The composition-root factory schedules tier detection itself.
            if status.copilot_has_api_token
                && let Some(provider) =
                    external::instantiate_expected_external_provider(external::COPILOT_RUNTIME)
            {
                crate::logging::info("Hot-initialized Copilot API provider after login");
                *self
                    .copilot_api
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(provider);
            }
        }

        let mut newly_initialized: Vec<(ActiveProvider, Arc<dyn Provider>, &'static str)> =
            Vec::new();

        let already_has_antigravity = self.antigravity_provider().is_some();
        if !already_has_antigravity
            && crate::alphacode_base::auth::antigravity::load_tokens().is_ok()
            && let Some(antigravity) =
                external::instantiate_expected_external_provider(external::ANTIGRAVITY_RUNTIME)
        {
            crate::logging::info("Hot-initialized Antigravity provider after login");
            newly_initialized.push((
                ActiveProvider::Antigravity,
                Arc::clone(&antigravity),
                "Antigravity",
            ));
            *self
                .antigravity
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(antigravity);
        }

        let already_has_gemini = self.gemini_provider().is_some();
        if !already_has_gemini
            && crate::alphacode_base::auth::gemini::load_tokens().is_ok()
            && let Some(gemini) =
                external::instantiate_expected_external_provider(external::GEMINI_RUNTIME)
        {
            crate::logging::info("Hot-initialized Gemini provider after login");
            newly_initialized.push((ActiveProvider::Gemini, Arc::clone(&gemini), "Gemini"));
            *self
                .gemini
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(gemini);
        }

        let already_has_cursor = self.cursor_provider().is_some();
        if !already_has_cursor
            && crate::alphacode_base::auth::AuthStatus::check_fast()
                .assessment_for_provider(crate::provider_catalog::CURSOR_LOGIN_PROVIDER)
                .is_available()
            && let Some(cursor) =
                external::instantiate_expected_external_provider(external::CURSOR_RUNTIME)
        {
            crate::logging::info("Hot-initialized Cursor provider after login");
            newly_initialized.push((ActiveProvider::Cursor, Arc::clone(&cursor), "Cursor"));
            *self
                .cursor
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cursor);
        }

        let already_has_bedrock = self.bedrock_provider().is_some();
        if !already_has_bedrock && bedrock::BedrockProvider::has_credentials() {
            crate::logging::info("Hot-initialized AWS Bedrock provider after login");
            let bedrock = Arc::new(bedrock::BedrockProvider::new());
            newly_initialized.push((
                ActiveProvider::Bedrock,
                Arc::clone(&bedrock) as Arc<dyn Provider>,
                "AWS Bedrock",
            ));
            *self
                .bedrock
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(bedrock);
        }

        {
            let mut muse = self
                .muse
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if crate::alphacode_muse::login::has_stored_session() {
                if muse.is_none() {
                    let provider: Arc<dyn Provider> =
                        Arc::new(crate::alphacode_provider_muse::MuseProvider::new());
                    newly_initialized.push((
                        ActiveProvider::Muse,
                        Arc::clone(&provider),
                        "Muse.ai",
                    ));
                    *muse = Some(provider);
                }
            } else {
                *muse = None;
            }
        }

        // Login must populate newly configured, non-active profiles now, rather
        // than waiting for the scheduler's initial delay or ten-minute sweep.
        catalog_scheduler::refresh_configured_profile_catalogs("auth changed");

        let active_provider = self.active_provider();
        let provider_to_refresh: Option<(Arc<dyn Provider>, &'static str)> = match active_provider {
            ActiveProvider::Claude => self
                .anthropic_provider()
                .or_else(|| self.claude_provider())
                .map(|p| (p, "Anthropic/Claude")),
            ActiveProvider::OpenAI => self.openai_provider().map(|p| (p, "OpenAI")),
            ActiveProvider::OpenRouter => self.openrouter_provider().map(|p| (p, "OpenRouter")),
            ActiveProvider::Copilot => self
                .copilot_api
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
                .map(|p| (p, "Copilot")),
            ActiveProvider::Antigravity => self.antigravity_provider().map(|p| (p, "Antigravity")),
            ActiveProvider::Gemini => self.gemini_provider().map(|p| (p, "Gemini")),
            ActiveProvider::Cursor => self.cursor_provider().map(|p| (p, "Cursor")),
            ActiveProvider::Bedrock => self
                .bedrock_provider()
                .map(|p| (p as Arc<dyn Provider>, "AWS Bedrock")),
            ActiveProvider::Muse => self.muse_provider().map(|p| (p, "Muse.ai")),
        };
        if let Some((provider, label)) = provider_to_refresh {
            self.spawn_post_auth_model_refresh(provider, label);
        }
        for (kind, provider, label) in newly_initialized {
            if kind != active_provider {
                self.spawn_post_auth_model_refresh(provider, label);
            }
        }
        crate::logging::auth_event("auth_changed_completed", "multi-provider", &[]);
    }
}

impl MultiProvider {
    pub(in crate::alphacode_base) fn set_config_default_model(
        &self,
        model: &str,
        default_provider: Option<&str>,
    ) -> Result<()> {
        let model = model.trim();
        if model.is_empty() {
            anyhow::bail!("Model cannot be empty");
        }

        // The model picker persists default_model as a full model spec that
        // may carry an explicit provider/credential prefix (e.g.
        // `claude-api:claude-fable-5`). Provider-local `set_model`
        // implementations validate bare model ids, so a prefixed spec must go
        // through the canonical prefix-aware path. Handing the raw spec to a
        // single provider would make it reject the id and silently keep its
        // fallback default model.
        if explicit_model_provider_prefix(model).is_some()
            || Self::openai_compatible_model_prefix(model).is_some()
        {
            return self.set_model(model);
        }

        // A configured default_provider is a routing decision, not just a
        // startup hint. Treat default_model as provider-local when the config
        // names a concrete provider/profile so global model-name heuristics
        // cannot undo that decision. This is especially important for
        // OpenAI-compatible gateways whose model IDs often look like built-in
        // OpenAI, Anthropic, or OpenRouter models.
        if let Some(pref) = default_provider.and_then(|pref| {
            let trimmed = pref.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }) && let Some(selection) =
            Self::resolve_config_provider_selection(pref, crate::config::config())
        {
            // A known OpenAI-compatible catalog profile (deepseek, zai, ...)
            // must be handled profile-locally. Its `active_provider()` maps to
            // the shared OpenRouter slot, but routing through the generic
            // OpenRouter path would trigger the OpenRouter rebind logic, which
            // replaces the profile runtime with a plain OpenRouter API-key
            // runtime and fails when OPENROUTER_API_KEY is not configured --
            // silently dropping the configured default (issue #448).
            if let selection::ConfigProviderSelection::OpenAiCompatibleProfile(profile_id) =
                &selection
                && let Some(profile) =
                    crate::provider_catalog::openai_compatible_profile_by_id(profile_id)
            {
                return self.set_model_on_openai_compatible_profile(profile, model);
            }

            // Same reasoning for user-defined named provider profiles from
            // config: bind the named profile runtime directly instead of the
            // generic OpenRouter slot path.
            if let selection::ConfigProviderSelection::NamedProfile(profile_name) = &selection {
                return self.set_model_on_named_provider_profile(profile_name, model);
            }

            // A dual-auth config provider key (`anthropic-api`, `claude-oauth`,
            // `openai-api`, ...) also pins the OAuth-vs-API credential. Carry
            // that through so the active credential -- and every surface that
            // reads it (header auth tag, model picker) -- matches the route the
            // user configured, instead of leaving the provider in Auto mode
            // (which prefers OAuth) and silently mislabeling an API default.
            //
            // Bare provider keys (`claude`, `anthropic`, `openai`) intentionally
            // do NOT pin a credential: they keep Auto mode (so an API-only user
            // with `default_provider = "claude"` still resolves their key
            // instead of failing to load absent OAuth credentials).
            let pinned =
                crate::alphacode_provider_core::AuthRoute::parse_explicit_credential_prefix(pref);
            let anthropic_credential_mode = pinned.and_then(|route| {
                matches!(
                    route.provider,
                    crate::alphacode_provider_core::DualAuthProvider::Anthropic
                )
                .then(|| match route.mode {
                    crate::alphacode_provider_core::AuthMode::ApiKey => {
                        anthropic::AnthropicCredentialMode::ApiKey
                    }
                    crate::alphacode_provider_core::AuthMode::Oauth => {
                        anthropic::AnthropicCredentialMode::OAuth
                    }
                })
            });
            let openai_credential_mode = pinned.and_then(|route| {
                matches!(
                    route.provider,
                    crate::alphacode_provider_core::DualAuthProvider::OpenAI
                )
                .then(|| match route.mode {
                    crate::alphacode_provider_core::AuthMode::ApiKey => {
                        openai::OpenAICredentialMode::ApiKey
                    }
                    crate::alphacode_provider_core::AuthMode::Oauth => {
                        openai::OpenAICredentialMode::OAuth
                    }
                })
            });
            return self.set_model_on_provider_with_credential_modes(
                selection.active_provider(),
                model,
                openai_credential_mode,
                anthropic_credential_mode,
            );
        }

        self.set_model(model)
    }
}
